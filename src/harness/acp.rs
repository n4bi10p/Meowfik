use super::*;
use client::Client;
use feed::{Feed, Update};
use std::{collections::HashMap, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Stdout},
    sync::{Mutex, watch},
    task::JoinSet,
};

const FRAME_LIMIT: u64 = 65536;

#[derive(Clone)]
struct Output(Arc<Mutex<Stdout>>);

impl Output {
    async fn send(&self, value: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&value)?;
        line.push(b'\n');
        let mut writer = self.0.lock().await;
        writer.write_all(&line).await?;
        writer.flush().await?;
        Ok(())
    }

    async fn result(&self, id: Value, value: Value) -> Result<()> {
        self.send(json!({"jsonrpc":"2.0","id":id,"result":value}))
            .await
    }

    async fn error(&self, id: Value, code: i32, message: impl Into<String>) -> Result<()> {
        self.send(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message.into()}}))
            .await
    }

    async fn update(&self, session: &str, update: Value) -> Result<()> {
        self.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":update}})).await
    }

    async fn chunk(&self, session: &str, text: &str) -> Result<()> {
        self.update(
            session,
            json!({
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}
            }),
        )
        .await
    }

    async fn tool_done(&self, session: &str, tool: Option<String>, status: &str) -> Result<()> {
        if let Some(id) = tool {
            self.update(
                session,
                json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":status}),
            )
            .await?;
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Bridge {
    client: Client,
    root: PathBuf,
    worker: Option<String>,
    output: Output,
}

impl Bridge {
    fn scope(&self) -> AcpScope {
        AcpScope {
            workspace: workspace_scope(&self.root),
            worker: self.worker.clone(),
        }
    }

    async fn restore(&self, id: &str, replay: bool) -> Result<()> {
        ensure!(
            valid(id) && id.starts_with("acp-"),
            "invalid ACP session ID"
        );
        let result = self
            .client
            .request(
                &format!("acp/sessions/{id}/resume"),
                Some(json!(self.scope())),
            )
            .await?;
        if !replay {
            return Ok(());
        }
        let end = result["through"]
            .as_u64()
            .context("missing history cursor")?;
        let mut after = 0;
        while after < end {
            let page = self
                .client
                .request(&format!("threads/{id}/events?after={after}"), None)
                .await?;
            let events: Vec<Event> = serde_json::from_value(page)?;
            ensure!(
                !events.is_empty(),
                "ACP history ended before its saved cursor"
            );
            for event in events {
                ensure!(
                    after.checked_add(1) == Some(event.seq),
                    "ACP history sequence gap"
                );
                after = event.seq;
                if after > end {
                    break;
                }
                match event.kind.as_str(){
                    "user"=>self.output.update(id,json!({
                        "sessionUpdate":"user_message_chunk","content":{"type":"text","text":event.data}
                    })).await?,
                    "completed"=>self.output.chunk(id,event.data.as_str().unwrap_or_default()).await?,
                    "failed"=>self.output.chunk(id,&format!("Gateway run failed: {}",event.data.as_str().unwrap_or_default())).await?,
                    _=>()
                }
            }
        }
        Ok(())
    }

    async fn list(&self, params: &Value) -> Result<Value> {
        if let Some(cwd) = params.get("cwd") {
            let cwd = PathBuf::from(cwd.as_str().context("invalid ACP cwd")?);
            ensure!(
                cwd.is_absolute() && cwd.canonicalize()? == self.root,
                "registered for a different workspace"
            );
        }
        let cursor = params
            .get("cursor")
            .map(|value| value.as_str().context("invalid ACP cursor"))
            .transpose()?;
        let mut result = self
            .client
            .request(
                "acp/list",
                Some(json!({"scope":self.scope(),"cursor":cursor})),
            )
            .await?;
        let sessions = result["sessions"]
            .as_array_mut()
            .context("invalid gateway session catalog")?;
        for session in sessions {
            session["cwd"] = json!(self.root);
        }
        Ok(result)
    }

    async fn validate_workspace(&self, params: &Value) -> Result<()> {
        let cwd = PathBuf::from(
            params["cwd"]
                .as_str()
                .context("session requires an absolute cwd")?,
        );
        ensure!(
            cwd.is_absolute() && cwd.canonicalize()? == self.root,
            "this ACP command is registered for a different workspace"
        );
        for key in ["mcpServers", "additionalDirectories"] {
            ensure!(
                params
                    .get(key)
                    .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty)),
                "{key} must be empty for this ACP bridge"
            );
        }
        if let Some(worker) = &self.worker {
            let scope = workspace_scope(&self.root);
            let workers = self.client.workers().await?;
            ensure!(
                workers.as_array().is_some_and(|items| items
                    .iter()
                    .any(|item| item["device"] == *worker && item["workspace"] == scope)),
                "start the selected worker for this exact workspace before opening an ACP session"
            );
        }
        Ok(())
    }

    async fn prompt(
        &self,
        session: &str,
        text: String,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Value> {
        let worker_scope = self.worker.as_ref().map(|_| workspace_scope(&self.root));
        let request = self
            .client
            .submit(Turn {
                model_revision: None,
                thread: session.to_owned(),
                id: uuid(),
                text,
                worker: self.worker.clone(),
                worker_scope,
                steer: None,
                enqueue: false,
            })
            .await?;
        let run = request["run"].as_str().context("missing run ID")?;
        let cursor = request["after"].as_u64().context("missing event cursor")?;
        let mut feed = Feed::open(self.client.clone(), session.to_owned(), cursor).await?;
        let mut cancelled = false;
        let mut streamed = false;
        let mut tool = None;
        loop {
            let update = tokio::select! {
                result=feed.next()=>result?,
                change=cancel.changed(),if !cancelled=>{
                    cancelled=true;
                    if change.is_ok() && *cancel.borrow()
                        && let Err(error)=self.client.decide("cancel",run).await
                    {
                        self.output.chunk(session,&format!("\nCancel request: {}\n",clean(&error.to_string()))).await?;
                    }
                    continue;
                }
            };
            let Update::Event(event) = update else {
                continue;
            };
            if event.run != run {
                continue;
            }
            let data = &event.data;
            match event.kind.as_str() {
                "model" => {
                    self.output
                        .tool_done(session, tool.take(), "completed")
                        .await?;
                    streamed = false;
                }
                "tool" => {
                    self.output
                        .tool_done(session, tool.take(), "completed")
                        .await?;
                    let id = format!("{run}-{}", event.seq);
                    let title = format!(
                        "{} {}",
                        data["name"].as_str().unwrap_or("Tool"),
                        data["path"].as_str().unwrap_or("")
                    );
                    self.output.update(session,json!({
                        "sessionUpdate":"tool_call","toolCallId":id,"title":clean(title.trim()),"kind":"other","status":"in_progress"
                    })).await?;
                    tool = Some(id);
                }
                "delta" => {
                    self.output
                        .chunk(session, data.as_str().unwrap_or_default())
                        .await?;
                    streamed = true;
                }
                "approval" => {
                    let id = data["id"].as_str().context("missing approval ID")?;
                    self.output.chunk(session,&format!(
                        "\nApproval required on thread `{session}`. Review in the Meowfik TUI, or use `meowfik approve {id}` or `meowfik deny {id}`.\n{}\n",
                        clean(data["diff"].as_str().unwrap_or_default())
                    )).await?;
                }
                "receipt" => {
                    self.output
                        .tool_done(session, tool.take(), "completed")
                        .await?
                }
                "completed" => {
                    self.output
                        .tool_done(session, tool.take(), "completed")
                        .await?;
                    if !streamed {
                        self.output
                            .chunk(session, data.as_str().unwrap_or_default())
                            .await?
                    }
                    return Ok(json!({"stopReason":"end_turn"}));
                }
                "cancelled" | "denied" => {
                    self.output
                        .tool_done(session, tool.take(), "failed")
                        .await?;
                    let reason = if event.kind == "cancelled" {
                        "cancelled"
                    } else {
                        "end_turn"
                    };
                    if event.kind == "denied" {
                        self.output
                            .chunk(session, "\nThe operator denied the action.")
                            .await?
                    }
                    return Ok(json!({"stopReason":reason}));
                }
                "failed" => {
                    self.output
                        .tool_done(session, tool.take(), "failed")
                        .await?;
                    let reason = clean(data.as_str().unwrap_or("gateway run failed"));
                    if reason == "provider declined" {
                        return Ok(json!({"stopReason":"refusal"}));
                    }
                    bail!("{reason}");
                }
                _ => (),
            }
        }
    }
}

fn prompt_text(params: &Value) -> Result<String> {
    let blocks = params["prompt"]
        .as_array()
        .context("prompt blocks are required")?;
    let mut text = String::new();
    for block in blocks {
        ensure!(
            block["type"] == "text",
            "this ACP bridge accepts text prompt blocks"
        );
        let part = block["text"].as_str().context("missing prompt text")?;
        if !text.is_empty() {
            text.push('\n');
        }
        ensure!(text.len() + part.len() <= 16384, "prompt exceeds 16 KiB");
        text.push_str(part);
    }
    ensure!(!text.trim().is_empty(), "empty prompt");
    Ok(text)
}

pub async fn open(client: Client, root: PathBuf, worker: Option<String>) -> Result<()> {
    ensure!(worker.as_deref().is_none_or(valid), "invalid worker ID");
    let root = root.canonicalize().context("invalid ACP workspace")?;
    ensure!(root.is_dir(), "ACP workspace must be a directory");
    let bridge = Bridge {
        client,
        root,
        worker,
        output: Output(Arc::new(Mutex::new(tokio::io::stdout()))),
    };
    let output = &bridge.output;
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut sessions = HashMap::<String, Option<watch::Sender<bool>>>::new();
    let mut tasks = JoinSet::<(String, Value, Result<Value>)>::new();
    let mut initialized = false;
    let mut frame = vec![];
    loop {
        let mut bounded = (&mut reader).take(FRAME_LIMIT + 1 - frame.len() as u64);
        let read = tokio::select! {
            biased;
            Some(done)=tasks.join_next(), if !tasks.is_empty()=>{
                let (session,id,result)=done?;
                if let Some(state)=sessions.get_mut(&session) {*state=None}
                match result {
                    Ok(value)=>output.result(id,value).await?,
                    Err(error)=>output.error(id,-32000,clean(&error.to_string())).await?,
                }
                continue;
            }
            size=bounded.read_until(b'\n',&mut frame)=>size?,
        };
        if read == 0 && frame.is_empty() {
            break;
        }
        ensure!(
            frame.len() as u64 <= FRAME_LIMIT,
            "ACP frame exceeds 64 KiB"
        );
        ensure!(frame.ends_with(b"\n"), "incomplete ACP frame");
        let parsed = serde_json::from_slice(&frame);
        frame.clear();
        let request: Value = match parsed {
            Ok(request) => request,
            Err(_) => {
                output.error(Value::Null, -32700, "invalid JSON").await?;
                continue;
            }
        };
        let id = request.get("id").cloned();
        let params = &request["params"];
        let method = request["method"].as_str();
        if request["jsonrpc"] != "2.0"
            || method.is_none()
            || id
                .as_ref()
                .is_some_and(|v| !v.is_number() && !v.is_string())
        {
            output.error(Value::Null, -32600, "invalid request").await?;
            continue;
        }
        let method = method.unwrap_or_default();
        let session = params["sessionId"].as_str().unwrap_or_default();
        let Some(id) = id else {
            if method == "session/cancel"
                && let Some(Some(cancel)) = sessions.get(session)
            {
                let _ = cancel.send(true);
            }
            continue;
        };
        if !initialized && method != "initialize" {
            output
                .error(id, -32000, "initialize the ACP connection first")
                .await?;
            continue;
        }
        match method {
            "initialize" => {
                if params["protocolVersion"].as_u64().is_none() {
                    output.error(id, -32602, "missing protocolVersion").await?;
                    continue;
                }
                initialized = true;
                output.result(id,json!({
                    "protocolVersion":1,"agentInfo":{"name":"meowfik","title":"Meowfik","version":env!("CARGO_PKG_VERSION")},
                    "agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{},"resume":{}}},"authMethods":[]
                })).await?;
            }
            "session/new" => {
                if sessions.len() >= 64 {
                    output
                        .error(id, -32000, "ACP connection has reached 64 sessions")
                        .await?;
                } else if let Err(error) = bridge.validate_workspace(params).await {
                    output.error(id, -32602, clean(&error.to_string())).await?;
                } else {
                    match bridge
                        .client
                        .request("acp/sessions", Some(json!(bridge.scope())))
                        .await
                    {
                        Ok(result) => {
                            let key = result["sessionId"]
                                .as_str()
                                .context("missing ACP session ID")?;
                            sessions.insert(key.to_owned(), None);
                            output.result(id, result).await?;
                        }
                        Err(error) => output.error(id, -32000, clean(&error.to_string())).await?,
                    }
                }
            }
            "session/load" | "session/resume" => {
                if sessions.get(session).is_some_and(Option::is_some)
                    || sessions.len() >= 64 && !sessions.contains_key(session)
                {
                    output
                        .error(
                            id,
                            -32000,
                            "session is busy or ACP connection has reached 64 sessions",
                        )
                        .await?;
                } else if let Err(error) = bridge.validate_workspace(params).await {
                    output.error(id, -32602, clean(&error.to_string())).await?;
                } else {
                    match bridge.restore(session, method == "session/load").await {
                        Ok(()) => {
                            sessions.insert(session.to_owned(), None);
                            output.result(id, json!({})).await?;
                        }
                        Err(error) => output.error(id, -32002, clean(&error.to_string())).await?,
                    }
                }
            }
            "session/list" => match bridge.list(params).await {
                Ok(result) => output.result(id, result).await?,
                Err(error) => output.error(id, -32602, clean(&error.to_string())).await?,
            },
            "session/prompt" => {
                let Some(slot) = sessions.get_mut(session) else {
                    output.error(id, -32002, "unknown ACP session").await?;
                    continue;
                };
                if slot.is_some() {
                    output
                        .error(id, -32000, "session already has an active turn")
                        .await?;
                    continue;
                }
                let text = match prompt_text(params) {
                    Ok(text) => text,
                    Err(error) => {
                        output.error(id, -32602, error.to_string()).await?;
                        continue;
                    }
                };
                let (tx, rx) = watch::channel(false);
                *slot = Some(tx);
                let api = bridge.clone();
                let session = session.to_owned();
                tasks.spawn(async move {
                    let result = tokio::time::timeout(
                        Duration::from_secs(390),
                        api.prompt(&session, text, rx),
                    )
                    .await
                    .context("gateway prompt deadline exceeded")
                    .and_then(|result| result);
                    (session, id, result)
                });
            }
            _ => output.error(id, -32601, "ACP method unavailable").await?,
        }
    }
    tasks.shutdown().await;
    Ok(())
}
