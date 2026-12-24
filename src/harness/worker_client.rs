use super::*;
use client::{Client, Socket, receive};
use futures_util::SinkExt;
use std::sync::{Arc, Mutex};
use tokio_tungstenite::tungstenite::Message;

pub struct Runtime {
    root: Arc<workspace::Root>,
    journal: Arc<Mutex<receipts::Journal>>,
    sandbox: sandbox::Sandbox,
    browser: Option<browser::Browser>,
    worktrees: Option<worktree::Enrollment>,
    edits: bool,
    checkpoints: bool,
    project_instructions: bool,
    search: bool,
}

impl Runtime {
    pub fn new(
        root: workspace::Root,
        journal: receipts::Journal,
        sandbox: sandbox::Sandbox,
        edits: bool,
        checkpoints: bool,
        project_instructions: bool,
        search: bool,
    ) -> Self {
        Self {
            root: Arc::new(root),
            journal: Arc::new(Mutex::new(journal)),
            sandbox,
            browser: None,
            worktrees: None,
            edits,
            checkpoints,
            project_instructions,
            search,
        }
    }

    pub fn with_browser(mut self, browser: Option<browser::Browser>) -> Self {
        self.browser = browser;
        self
    }

    pub fn with_worktrees(mut self, worktrees: Option<worktree::Enrollment>) -> Self {
        self.worktrees = worktrees;
        self
    }

    pub async fn run(&self, client: &Client, reconnect: bool) -> Result<()> {
        let root = self.root.descriptor_path().canonicalize()?;
        let workspace = workspace_scope(&root);
        let checkout = match self.sandbox.linked_checkout(&self.root) {
            Ok(checkout) => checkout.unwrap_or_default(),
            Err(error) => {
                eprintln!("Managed child capability unavailable. {error}");
                String::new()
            }
        };
        let preview = self
            .browser
            .as_ref()
            .is_some_and(browser::Browser::preview_enabled);
        let public = self
            .browser
            .as_ref()
            .is_some_and(browser::Browser::public_enabled);
        let worktrees = self.worktrees.is_some();
        let row_click = preview || public;
        let check = self.sandbox.check();
        let file_create = self.edits;
        let path = format!(
            "worker?edits={}&file_create={file_create}&receipts=true&git={}&check={check}&check_catalog={check}&workspace={workspace}&checkpoints={}&project_instructions={}&search={}&preview={preview}&preview_click={preview}&public_browser={public}&browser_sessions={public}&browser_links={public}&browser_frames={public}&browser_scroll={public}&browser_row_click={row_click}&browser_search_fill={public}&worktrees={worktrees}&worktree_merge={worktrees}&branch_integration={worktrees}&delegation_parent={worktrees}&delegation_discovery={worktrees}&linked_checkout={checkout}",
            self.edits,
            self.sandbox.git(),
            self.checkpoints,
            self.project_instructions,
            self.search,
        );
        let mut delay = Duration::from_millis(250);
        loop {
            ensure!(
                self.root.descriptor_path().canonicalize()? == root,
                "registered workspace moved; restart the worker with its new root"
            );
            let result = match client.socket(&path).await {
                Ok(mut socket) => {
                    eprintln!(
                        "Worker connected · {}",
                        if self.edits {
                            "reviewed edits enabled"
                        } else {
                            "read only"
                        }
                    );
                    let connected = tokio::time::Instant::now();
                    let result = self.serve(&mut socket).await;
                    if connected.elapsed() > Duration::from_secs(10) {
                        delay = Duration::from_millis(250)
                    }
                    result
                }
                Err(error) => Err(error),
            };
            let Err(error) = result else { return Ok(()) };
            if !reconnect || feed::permanent_handshake_error(&error) {
                return Err(error);
            }
            eprintln!(
                "Worker connection interrupted. Reconnecting in {:.2}s.",
                delay.as_secs_f32()
            );
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(8));
        }
    }

    async fn serve(&self, socket: &mut Socket) -> Result<()> {
        let mut retained: Option<browser::LiveSession> = None;
        loop {
            if retained.as_ref().is_some_and(browser::LiveSession::expired) {
                retained = None;
            }
            let next = if let Some(session) = &retained {
                tokio::select! {
                    frame=receive(socket)=>frame?,
                    _=tokio::time::sleep_until(session.expires())=> {
                        retained=None;
                        continue;
                    }
                }
            } else {
                receive(socket).await?
            };
            let WorkerFrame::Job(job) = next else {
                continue;
            };
            let reply = match &job.op {
                Op::CheckRun { .. } => {
                    let task = self.sandbox.handle(&self.root, &job.op);
                    cancellable(socket, &job.id, task, "workspace check cancelled").await?
                }
                Op::Preview | Op::PreviewClick { .. } => {
                    let task = async {
                        let browser = self
                            .browser
                            .as_ref()
                            .context("browser preview is disabled")?;
                        if let Op::PreviewClick { action } = &job.op {
                            let result = browser.render(self.root.clone(), Some(action)).await?;
                            Ok(serde_json::to_string(&result)?)
                        } else {
                            let result = browser.render(self.root.clone(), None).await?;
                            Ok(result.display())
                        }
                    };
                    cancellable(socket, &job.id, task, "browser preview cancelled").await?
                }
                Op::Navigate { url } => {
                    let task = async {
                        self.browser
                            .as_ref()
                            .context("public browser disabled")?
                            .navigate(url)
                            .await
                    };
                    cancellable(socket, &job.id, task, "public navigation cancelled").await?
                }
                Op::NavigateInspect { url } => {
                    let result = self
                        .browser
                        .as_ref()
                        .context("public browser disabled")
                        .and_then(|browser| browser.inspect_navigation(url))
                        .map_err(|error| error.to_string());
                    Reply { id: job.id, result }
                }
                Op::BrowserOpen { url, thread } => {
                    let task = async {
                        ensure!(
                            retained.is_none(),
                            "close the existing retained browser page before opening another"
                        );
                        let browser = self.browser.as_ref().context("public browser disabled")?;
                        let (session, result) =
                            browser::LiveSession::open(browser, url, thread).await?;
                        retained = Some(session);
                        Ok(result)
                    };
                    cancellable(socket, &job.id, task, "browser opening cancelled").await?
                }
                Op::BrowserSession {
                    session,
                    thread,
                    device,
                    command,
                } => {
                    let task = async {
                        let page = retained
                            .as_mut()
                            .filter(|page| page.in_scope(session, thread))
                            .context("browser page is offline, expired or outside this thread")?;
                        if matches!(
                            command,
                            browser::SessionCommand::Control {
                                action: browser::ControlCommand::Close
                            }
                        ) {
                            retained = None;
                            return Ok(json!({"session":session,"closed":true}).to_string());
                        }
                        page.command(device, &job.id, command.clone()).await
                    };
                    cancellable(socket, &job.id, task, "browser command cancelled").await?
                }
                Op::Instructions => {
                    let result = if self.project_instructions {
                        let root = self.root.clone();
                        tokio::task::spawn_blocking(move || root.instructions())
                            .await?
                            .map_err(|error| error.to_string())
                    } else {
                        Err("project instructions are disabled".into())
                    };
                    Reply { id: job.id, result }
                }
                Op::Search { path, query } => {
                    let result = if self.search {
                        let root = self.root.clone();
                        let (path, query) = (path.clone(), query.clone());
                        tokio::task::spawn_blocking(move || root.search(&path, &query))
                            .await?
                            .map_err(|error| error.to_string())
                    } else {
                        Err("workspace search is disabled".into())
                    };
                    Reply { id: job.id, result }
                }
                Op::GitStatus
                | Op::GitDiff { .. }
                | Op::CheckInfo
                | Op::CheckCatalog
                | Op::CheckDescribe { .. } => {
                    let result = self
                        .sandbox
                        .handle(&self.root, &job.op)
                        .await
                        .map_err(|error| error.to_string());
                    Reply { id: job.id, result }
                }
                Op::WorktreeList
                | Op::WorktreePreview { .. }
                | Op::WorktreeCreate { .. }
                | Op::WorktreeResolve { .. }
                | Op::WorktreeCandidates { .. }
                | Op::WorktreeMerge { .. }
                | Op::WorktreeBranchPreview { .. }
                | Op::WorktreeBranchApply { .. } => {
                    let task = async {
                        ensure!(
                            self.edits
                                || !matches!(
                                    job.op,
                                    Op::WorktreeBranchPreview { .. }
                                        | Op::WorktreeBranchApply { .. }
                                ),
                            "branch integration needs an editable primary worker"
                        );
                        let enrollment = self
                            .worktrees
                            .as_ref()
                            .context("worktree provisioning is disabled")?;
                        tokio::time::timeout(
                            Duration::from_secs(20),
                            enrollment.handle(&self.root, &job.op),
                        )
                        .await
                        .context("worktree operation timed out")?
                    };
                    Reply {
                        id: job.id,
                        result: task.await.map_err(|error| error.to_string()),
                    }
                }
                _ => {
                    let root = self.root.clone();
                    let journal = self.journal.clone();
                    tokio::task::spawn_blocking(move || {
                        let id = job.id.clone();
                        let result = journal
                            .lock()
                            .map_err(|_| anyhow::anyhow!("worker journal unavailable"))
                            .and_then(|journal| journal.handle(&root, job))
                            .map_err(|error| error.to_string());
                        Reply { id, result }
                    })
                    .await?
                }
            };
            let frame = Message::Text(serde_json::to_string(&reply)?.into());
            tokio::time::timeout(Duration::from_secs(5), socket.send(frame))
                .await
                .context("sending worker receipt timed out")??;
        }
    }
}

async fn cancellable(
    socket: &mut Socket,
    id: &str,
    task: impl Future<Output = Result<String>>,
    cancelled: &str,
) -> Result<Reply> {
    tokio::pin!(task);
    let result = loop {
        tokio::select! {
            result=&mut task=>break result.map_err(|error|error.to_string()),
            frame=receive(socket)=>{
                match frame? {
                    WorkerFrame::Cancel{cancel} if cancel==id=>break Err(cancelled.into()),
                    WorkerFrame::Cancel{..}=>continue,
                    WorkerFrame::Job(_)=>bail!("unexpected job during running operation"),
                }
            }
        }
    };
    Ok(Reply {
        id: id.into(),
        result,
    })
}
