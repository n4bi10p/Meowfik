//! Trusted stdio servers are explicitly registered by the operator. Each
//! approved call verifies the selected server's allowlisted schemas again.
use super::*;
use std::{
    collections::{BTreeMap, HashSet},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    namespace: Option<String>,
    command: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    allow: Vec<String>,
}
struct Mcp {
    config: Config,
    tools: BTreeMap<String, Value>,
}
pub struct Registry {
    servers: Vec<Mcp>,
    manual: BTreeMap<String, (usize, String)>,
    model: BTreeMap<String, (usize, String)>,
}

impl Registry {
    pub async fn load(paths: Vec<PathBuf>) -> Result<Self> {
        ensure!(
            (1..=8).contains(&paths.len()),
            "configure one to eight MCP servers"
        );
        let mut servers = Vec::new();
        let mut manual = BTreeMap::new();
        let mut model = BTreeMap::new();
        let mut namespaces = HashSet::new();
        let multiple = paths.len() > 1;
        for path in paths {
            let server = Mcp::load(path).await?;
            if multiple {
                let name = server
                    .config
                    .namespace
                    .as_ref()
                    .context("multiple MCP servers need distinct namespaces")?;
                ensure!(namespaces.insert(name.clone()), "duplicate MCP namespace");
            }
            for name in server.tools.keys() {
                let (cli, wire) = if let Some(namespace) = &server.config.namespace {
                    (
                        format!("{namespace}.{name}"),
                        format!("{namespace}__{name}"),
                    )
                } else {
                    (name.clone(), name.clone())
                };
                ensure!(
                    wire.len() + 4 <= 64
                        && model.insert(wire, (servers.len(), name.clone())).is_none()
                        && manual.insert(cli, (servers.len(), name.clone())).is_none(),
                    "MCP tool name collision or length limit"
                );
                ensure!(model.len() <= 32, "combined MCP catalog exceeds 32 tools");
            }
            servers.push(server);
        }
        let registry = Self {
            servers,
            manual,
            model,
        };
        ensure!(
            serde_json::to_vec(&registry.definitions())?.len() <= 48 * 1024,
            "combined MCP schemas exceed 48 KiB"
        );
        Ok(registry)
    }

    pub fn definitions(&self) -> Vec<Value> {
        self.model
            .iter()
            .map(|(alias, (server, name))| {
                let tool = &self.servers[*server].tools[name];
                json!({"type":"function","function":{"name":format!("mcp_{alias}"),
                "description":tool["description"].as_str().unwrap_or("Requires explicit approval."),
                "parameters":tool["inputSchema"]}})
            })
            .collect()
    }

    pub async fn call_manual(&self, db: &Db, id: &str, name: &str, args: Value) -> Result<String> {
        let (server, tool) = self.manual.get(name).context("MCP tool not allowed")?;
        self.servers[*server].call(db, id, tool, args).await
    }

    pub async fn call_model(&self, db: &Db, id: &str, name: &str, args: Value) -> Result<String> {
        let (server, tool) = self.model.get(name).context("MCP tool not allowed")?;
        self.servers[*server].call(db, id, tool, args).await
    }
}

struct Session {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Session {
    async fn send(&mut self, msg: Value) -> Result<()> {
        let mut data = serde_json::to_vec(&msg)?;
        data.push(b'\n');
        self.input.write_all(&data).await?;
        self.input.flush().await?;
        Ok(())
    }
    async fn rpc(&mut self, id: u8, method: &str, params: Value) -> Result<Value> {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        for _ in 0..16 {
            let mut line = Vec::new();
            (&mut self.output)
                .take(65537)
                .read_until(b'\n', &mut line)
                .await?;
            ensure!(
                line.len() <= 65536 && line.ends_with(b"\n"),
                "truncated or oversized MCP response"
            );
            let msg: Value = serde_json::from_slice(&line)?;
            ensure!(msg["jsonrpc"] == "2.0", "invalid MCP response");
            if msg.get("id").is_none() && msg["method"] == "notifications/message" {
                continue;
            }
            ensure!(
                msg["id"] == id && msg.get("error").is_none() && msg["result"].is_object(),
                "MCP request {method} failed or unexpected message"
            );
            return Ok(msg["result"].clone());
        }
        bail!("too many MCP notifications")
    }
    async fn open(config: &Config) -> Result<(Self, BTreeMap<String, Value>)> {
        let mut child = Command::new(&config.command)
            .args(&config.args)
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut session = Self {
            input: child.stdin.take().context("MCP stdin")?,
            output: BufReader::new(child.stdout.take().context("MCP stdout")?),
            child,
        };
        let hello=session.rpc(1,"initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"meowfik","version":env!("CARGO_PKG_VERSION")}})).await?;
        ensure!(
            hello["protocolVersion"] == "2025-06-18" && hello["capabilities"]["tools"].is_object(),
            "unsupported MCP server"
        );
        session
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        let mut tools = BTreeMap::new();
        let mut cursor: Option<String> = None;
        let mut visited = HashSet::new();
        for page_id in 2..=5 {
            let params = cursor
                .take()
                .map_or_else(|| json!({}), |value| json!({"cursor":value}));
            let catalog = session.rpc(page_id, "tools/list", params).await?;
            for tool in catalog["tools"].as_array().context("missing MCP tools")? {
                let name = tool["name"]
                    .as_str()
                    .context("missing tool name")?
                    .to_owned();
                if config.allow.contains(&name) {
                    ensure!(
                        tool["inputSchema"]["type"] == "object"
                            && tools.insert(name, tool.clone()).is_none(),
                        "invalid or duplicate MCP definition"
                    );
                }
            }
            if catalog["nextCursor"].is_null() {
                break;
            }
            let next = catalog["nextCursor"]
                .as_str()
                .context("invalid MCP cursor")?;
            ensure!(
                page_id < 5
                    && !next.is_empty()
                    && next.len() <= 512
                    && visited.insert(next.to_owned()),
                "invalid or excessive MCP pagination"
            );
            cursor = Some(next.to_owned());
        }
        ensure!(
            tools.len() == config.allow.len(),
            "missing or duplicate allowlisted tool"
        );
        Ok((session, tools))
    }
    async fn close(mut self) {
        drop(self.input);
        let _ = timeout(Duration::from_millis(500), self.child.wait()).await;
    }
}

impl Mcp {
    pub async fn load(path: PathBuf) -> Result<Self> {
        let file = std::fs::File::open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "MCP config must be a regular file"
        );
        let mut contents = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(file, 16385), &mut contents)?;
        ensure!(contents.len() <= 16384, "MCP config exceeds 16 KiB");
        let config: Config = serde_json::from_slice(&contents)?;
        ensure!(
            config
                .namespace
                .as_deref()
                .is_none_or(|name| valid(name) && name.len() <= 16 && !name.contains('.')),
            "invalid MCP namespace"
        );
        ensure!(
            config.command.is_absolute()
                && !config.allow.is_empty()
                && config.allow.len() <= 16
                && config
                    .allow
                    .iter()
                    .all(|n| valid(n) && n.len() <= 58 && !n.contains('.')),
            "expected absolute command and explicit MCP allowlist"
        );
        let (session, tools) = timeout(Duration::from_secs(10), Session::open(&config)).await??;
        session.close().await;
        Ok(Self { config, tools })
    }
    pub async fn call(&self, db: &Db, id: &str, name: &str, args: Value) -> Result<String> {
        let definition = self.tools.get(name).context("MCP tool not allowed")?;
        ensure!(
            args.is_object() && args.to_string().len() <= 16384,
            "invalid MCP arguments"
        );
        let review = serde_json::to_string_pretty(&args)?;
        ensure!(
            review == clean(&review),
            "cannot safely display MCP arguments"
        );
        let qualified = self.config.namespace.as_ref().map_or_else(
            || name.to_owned(),
            |namespace| format!("{namespace}.{name}"),
        );
        db.request(id,json!({"worker":"gateway MCP","path":qualified,"diff":review,"schema":hash(&definition.to_string())}))?;
        while db.claim(id, store::Claim::External)?.is_none() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let response = timeout(Duration::from_secs(20), async {
            let (mut session, tools) = Session::open(&self.config).await?;
            ensure!(
                tools == self.tools,
                "MCP definitions changed, restart and review"
            );
            let result = session
                .rpc(6, "tools/call", json!({"name":name,"arguments":args}))
                .await?;
            session.close().await;
            Ok::<_, anyhow::Error>(result)
        })
        .await
        .context("MCP deadline exceeded")??;
        ensure!(
            response["isError"].as_bool() != Some(true),
            "MCP tool reported an error"
        );
        let content = response["content"]
            .as_array()
            .context("missing MCP content")?;
        let text = content
            .iter()
            .map(|item| {
                ensure!(item["type"] == "text", "only MCP text supported");
                item["text"].as_str().context("malformed text")
            })
            .collect::<Result<Vec<_>>>()?
            .join("\n");
        ensure!(text.len() <= workspace::LIMIT, "oversized MCP result");
        db.applied(id, json!({"tool":qualified,"result_sha256":hash(&text)}))?;
        Ok(text)
    }
}
