use super::*;
use feed::{Feed, Update};
use futures_util::{SinkExt, StreamExt};
use std::{io::Write, os::unix::fs::MetadataExt};
use store::schedules;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

#[derive(clap::Subcommand)]
pub enum Action {
    /// Start a private gateway on 127.0.0.1.
    Serve(Box<gateway::ServeOptions>),
    /// List built-in inference providers and their defaults.
    Providers,
    /// Show the model and limits of the connected gateway.
    ModelStatus,
    /// Inspect or select the model profile for a thread and worker.
    Model {
        #[arg(long, global = true, default_value = "main")]
        thread: String,
        #[arg(long, global = true)]
        worker: Option<String>,
        #[command(subcommand)]
        action: Option<ModelAction>,
    },
    /// Show token usage, estimated costs and reservations for the current UTC day.
    Usage,
    /// Mint a device credential locally on the gateway host.
    Pair {
        #[arg(long,value_parser=["worker","viewer","operator"])]
        role: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Create an online snapshot of the local gateway database.
    Backup {
        #[arg(long)]
        out: PathBuf,
    },
    /// Restore a snapshot to an unused gateway state directory.
    Restore {
        #[arg(long)]
        from: PathBuf,
    },
    /// List local device grants.
    Devices,
    /// Revoke a local device grant.
    Revoke {
        device: String,
    },
    /// Manage linked Git checkouts on this machine.
    Worktree {
        #[command(subcommand)]
        action: worktree::Action,
    },
    /// Share one directory until this process exits.
    Worker {
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        allow_edits: bool,
        /// Keep the last 20 pre-edit file snapshots privately on this worker.
        #[arg(long, requires = "allow_edits")]
        checkpoints: bool,
        /// Reconnect after transient gateway departures.
        #[arg(long)]
        reconnect: bool,
        /// Send the root AGENTS.md as project context for model turns.
        #[arg(long)]
        project_instructions: bool,
        /// Enable bounded literal search in this workspace.
        #[arg(long)]
        search: bool,
        /// Trusted configuration for a sandboxed, self-contained HTML preview.
        #[arg(long)]
        browser_preview: Option<PathBuf>,
        /// Enable read-only Git status and diff in Bubblewrap.
        #[arg(long)]
        git_inspect: bool,
        /// Grant read-only Git metadata for a linked checkout using this primary .git directory.
        #[arg(long, requires = "git_inspect")]
        git_common_dir: Option<PathBuf>,
        /// Allow reviewed worktree creation under this existing directory.
        #[arg(long, conflicts_with = "git_common_dir")]
        worktree_parent: Option<PathBuf>,
        /// Trusted JSON check catalog or argument array for the default check.
        #[arg(long)]
        check_config: Option<PathBuf>,
    },
    Workers,
    Threads,
    /// List goals and reviewed checkpoints for a thread.
    Goals {
        #[arg(default_value = "main")]
        thread: String,
        #[arg(long)]
        before: Option<u64>,
    },
    /// Manage this device's local goal review schedules.
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// Read this device's notification inbox.
    Inbox {
        #[command(subcommand)]
        action: Option<InboxAction>,
    },
    /// Manage reviewed outbound webhook delivery for inbox notices.
    Notify {
        #[command(subcommand)]
        action: NotifyAction,
    },
    /// Export an operator-scoped thread bundle to a new private JSON file.
    Export {
        #[arg(long, default_value = "main")]
        thread: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Prune expired terminal background history owned by this device.
    Prune {
        #[arg(long)]
        older_than_days: u32,
        #[arg(long)]
        dry_run: bool,
    },
    /// Inspect or read gateway-hosted read-only sensors.
    Sensors {
        #[command(subcommand)]
        action: SensorAction,
    },
    /// Manage bounded, owner-scoped thread attachments.
    Attachments {
        #[command(subcommand)]
        action: AttachmentAction,
    },
    /// Check the worker journal for edits from an interrupted run.
    Reconcile {
        run: String,
    },
    /// Read the next 128 events as JSON.
    Log {
        #[arg(default_value = "main")]
        thread: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
    },
    /// Follow a thread until interrupted.
    Attach {
        #[arg(default_value = "main")]
        thread: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        /// Emit newline-delimited JSON events on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Fork a thread from a completed exchange into a new thread.
    Fork {
        source: String,
        thread: String,
        #[arg(long)]
        worker: Option<String>,
        /// Use this completed source run as the fork point.
        #[arg(long)]
        at: Option<String>,
    },
    /// Start a turn. Supply --id for safe retries.
    Chat {
        #[arg(long, default_value = "main")]
        thread: String,
        #[arg(long)]
        worker: Option<String>,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        detach: bool,
        /// Emit newline-delimited JSON events on stdout.
        #[arg(long)]
        json: bool,
        /// Replace this active run with the new prompt at a safe boundary.
        #[arg(long)]
        steer: Option<String>,
        /// Start after earlier turns in this thread have finished.
        #[arg(long, conflicts_with = "steer")]
        enqueue: bool,
        text: String,
    },
    Approve {
        approval: String,
    },
    Deny {
        approval: String,
    },
    Cancel {
        run: String,
    },
    /// Inspect, capture, scroll, take control of, return, or close a retained browser page.
    Browser {
        #[arg(value_enum)]
        action: browser::ControlCommand,
        session: String,
        #[arg(long)]
        worker: String,
        #[arg(long, default_value = "main")]
        thread: String,
        /// Save a frame as a new private JPEG file.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Controller epoch from the current viewport.
        #[arg(long, required_if_eq("action", "scroll"))]
        epoch: Option<u32>,
        /// Sequence number from the current viewport.
        #[arg(long, required_if_eq("action", "scroll"))]
        sequence: Option<u32>,
        #[arg(long, value_enum, required_if_eq("action", "scroll"))]
        direction: Option<browser::Direction>,
    },
    /// Run the Agent Client Protocol v1 bridge on stdin and stdout.
    Acp {
        /// The one working directory this bridge may open.
        #[arg(long)]
        root: PathBuf,
        /// Optional live worker for the same registered directory.
        #[arg(long)]
        worker: Option<String>,
    },
    /// Run a strictly read-only MCP stdio server exposing threads, events, goals, and sensor metadata.
    McpServe,
    /// Open the live terminal client.
    Tui {
        #[arg(long, default_value = "main")]
        thread: String,
        #[arg(long)]
        worker: Option<String>,
    },
}

#[derive(clap::Subcommand)]
pub enum ModelAction {
    List,
    Refresh,
    Use { profile: String },
    Reset,
}

#[derive(clap::Subcommand)]
pub enum NotifyAction {
    Destinations,
    Subscriptions,
    Pause {
        name: String,
    },
    Resume {
        name: String,
    },
    Cancel {
        name: String,
    },
    Deliveries {
        #[arg(long)]
        after: Option<u64>,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long)]
        state: Option<String>,
    },
    Retry {
        id: u64,
    },
}

#[derive(clap::Subcommand)]
pub enum AttachmentAction {
    Upload {
        #[arg(long, default_value = "main")]
        thread: String,
        #[arg(long)]
        file: PathBuf,
        #[arg(long, default_value = "application/octet-stream")]
        media_type: String,
    },
    List {
        #[arg(long, default_value = "main")]
        thread: String,
    },
    Get {
        id: String,
        #[arg(long)]
        out: PathBuf,
    },
    Delete {
        id: String,
    },
}

#[derive(clap::Subcommand)]
pub enum SensorAction {
    List,
    Read { name: String },
}

#[derive(clap::Subcommand)]
pub enum ScheduleAction {
    Add {
        name: String,
        #[arg(long, default_value = "main")]
        thread: String,
        #[arg(long)]
        every_minutes: u32,
        /// First review as UTC Unix seconds. Defaults to now.
        #[arg(long)]
        starts_at: Option<u64>,
    },
    List,
    Pause {
        name: String,
    },
    Resume {
        name: String,
    },
    Cancel {
        name: String,
    },
    Reviews {
        name: String,
        #[arg(long)]
        before: Option<u64>,
    },
}

#[derive(clap::Subcommand)]
pub enum InboxAction {
    List {
        #[arg(long, conflicts_with = "before")]
        after: Option<u64>,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long)]
        unread: bool,
    },
    Read {
        id: u64,
    },
}

impl InboxAction {
    pub fn recent() -> Self {
        Self::List {
            after: None,
            before: None,
            unread: false,
        }
    }
}
impl Default for Action {
    fn default() -> Self {
        Self::Tui {
            thread: "main".into(),
            worker: None,
        }
    }
}
pub type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    url: reqwest::Url,
    token: String,
}
impl Client {
    #[cfg(test)]
    pub(super) fn fixture(origin: &str, token_path: &Path) -> Result<Self> {
        Ok(Self {
            http: http()?,
            url: endpoint(origin)?,
            token: std::fs::read_to_string(token_path)?.trim().to_owned(),
        })
    }

    pub async fn schedule(&self, action: ScheduleAction) -> Result<Value> {
        match action {
            ScheduleAction::Add {
                name,
                thread,
                every_minutes,
                starts_at,
            } => {
                self.request(
                    "schedules",
                    Some(serde_json::to_value(schedules::Draft {
                        name,
                        thread,
                        every_minutes,
                        starts_at,
                    })?),
                )
                .await
            }
            ScheduleAction::List => self.request("schedules", None).await,
            ScheduleAction::Pause { name } => {
                self.change_schedule(&name, schedules::Change::Pause).await
            }
            ScheduleAction::Resume { name } => {
                self.change_schedule(&name, schedules::Change::Resume).await
            }
            ScheduleAction::Cancel { name } => {
                self.change_schedule(&name, schedules::Change::Cancel).await
            }
            ScheduleAction::Reviews { name, before } => {
                ensure!(valid(&name), "invalid schedule name");
                let path = format!(
                    "schedules/{name}/reviews{}",
                    before.map_or_else(String::new, |id| format!("?before={id}"))
                );
                self.request(&path, None).await
            }
        }
    }

    async fn change_schedule(&self, name: &str, change: schedules::Change) -> Result<Value> {
        ensure!(valid(name), "invalid schedule name");
        self.request(
            &format!("schedules/{name}/state"),
            Some(serde_json::to_value(change)?),
        )
        .await
    }

    pub async fn inbox(&self, action: InboxAction) -> Result<Value> {
        match action {
            InboxAction::Read { id } => {
                self.request(&format!("inbox/{id}/read"), Some(json!({})))
                    .await
            }
            InboxAction::List {
                after,
                before,
                unread,
            } => {
                let mut path = format!("inbox?unread={unread}");
                if let Some(id) = after {
                    path.push_str(&format!("&after={id}"));
                }
                if let Some(id) = before {
                    path.push_str(&format!("&before={id}"));
                }
                self.request(&path, None).await
            }
        }
    }

    pub async fn notify(&self, action: NotifyAction) -> Result<Value> {
        match action {
            NotifyAction::Destinations => self.request("notifications/destinations", None).await,
            NotifyAction::Subscriptions => self.request("notifications/subscriptions", None).await,
            NotifyAction::Pause { name } => {
                ensure!(valid(&name), "invalid subscription name");
                self.request(
                    &format!("notifications/subscriptions/{name}/state"),
                    Some(serde_json::to_value(schedules::Change::Pause)?),
                )
                .await
            }
            NotifyAction::Resume { name } => {
                ensure!(valid(&name), "invalid subscription name");
                self.request(
                    &format!("notifications/subscriptions/{name}/state"),
                    Some(serde_json::to_value(schedules::Change::Resume)?),
                )
                .await
            }
            NotifyAction::Cancel { name } => {
                ensure!(valid(&name), "invalid subscription name");
                self.request(
                    &format!("notifications/subscriptions/{name}/state"),
                    Some(serde_json::to_value(schedules::Change::Cancel)?),
                )
                .await
            }
            NotifyAction::Deliveries {
                after,
                before,
                state,
            } => {
                let mut query = Vec::new();
                if let Some(id) = after {
                    query.push(format!("after={id}"));
                }
                if let Some(id) = before {
                    query.push(format!("before={id}"));
                }
                if let Some(state) = state {
                    ensure!(
                        matches!(
                            state.as_str(),
                            "pending" | "sending" | "delivered" | "failed" | "stopped"
                        ),
                        "invalid delivery state"
                    );
                    query.push(format!("state={state}"));
                }
                let path = if query.is_empty() {
                    "notifications/deliveries".to_owned()
                } else {
                    format!("notifications/deliveries?{}", query.join("&"))
                };
                self.request(&path, None).await
            }
            NotifyAction::Retry { id } => {
                self.request(
                    &format!("notifications/deliveries/{id}/retry"),
                    Some(json!({})),
                )
                .await
            }
        }
    }
    fn new(path: &Path) -> Result<Self> {
        let meta = path
            .symlink_metadata()
            .context("missing token. Run meowfik serve first or set MEOWFIK_TOKEN_FILE")?;
        ensure!(
            meta.is_file() && meta.mode() & 0o077 == 0 && meta.len() < 1024,
            "use a private token file (0600)"
        );
        let token = std::fs::read_to_string(path)?.trim().to_owned();
        ensure!(
            token.len() == 72 && token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
            "invalid token file"
        );
        let url = endpoint(
            &std::env::var("MEOWFIK_URL").unwrap_or_else(|_| "http://127.0.0.1:7887".into()),
        )?;
        ensure!(url.path() == "/", "expected gateway origin");
        Ok(Self {
            http: http()?,
            url,
            token,
        })
    }
    pub(super) async fn request(&self, path: &str, data: Option<Value>) -> Result<Value> {
        let url = self.url.join(&format!("/v1/{path}"))?;
        let req = if let Some(data) = data {
            self.http.post(url).json(&data)
        } else {
            self.http.get(url)
        };
        let response = req
            .bearer_auth(&self.token)
            .send()
            .await
            .context("gateway unavailable")?;
        let status = response.status();
        if !status.is_success() {
            bail!("gateway {status} · {}", clean(&response.text().await?))
        }
        Ok(response.json().await?)
    }
    pub(super) async fn delete_request(&self, path: &str) -> Result<Value> {
        let url = self.url.join(&format!("/v1/{path}"))?;
        let response = self
            .http
            .delete(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .context("gateway unavailable")?;
        let status = response.status();
        if !status.is_success() {
            bail!("gateway {status} · {}", clean(&response.text().await?))
        }
        Ok(response.json().await?)
    }
    pub async fn threads(&self) -> Result<Value> {
        self.request("threads", None).await
    }
    pub async fn fork(&self, fork: Fork) -> Result<Value> {
        self.request("threads/fork", Some(serde_json::to_value(fork)?))
            .await
    }
    pub async fn workers(&self) -> Result<Value> {
        self.request("workers", None).await
    }
    pub async fn browser(&self, worker: &str, control: browser::Control) -> Result<Value> {
        ensure!(valid(worker), "invalid browser worker ID");
        self.request(
            &format!("browser/{worker}/control"),
            Some(serde_json::to_value(control)?),
        )
        .await
    }
    pub async fn browser_frame(
        &self,
        worker: &str,
        thread: &str,
        session: &str,
    ) -> Result<browser::Viewport> {
        let response = self
            .browser(
                worker,
                browser::Control {
                    action: browser::ControlCommand::Frame,
                    thread: thread.into(),
                    session: session.into(),
                },
            )
            .await?;
        let viewport: browser::Viewport = serde_json::from_value(response)?;
        viewport.check(session)?;
        Ok(viewport)
    }
    pub async fn browser_scroll(
        &self,
        worker: &str,
        request: browser::ScrollRequest,
    ) -> Result<browser::ScrollReply> {
        ensure!(valid(worker), "invalid browser worker ID");
        request.check()?;
        let response = self
            .request(
                &format!("browser/{worker}/scroll"),
                Some(serde_json::to_value(&request)?),
            )
            .await?;
        let reply: browser::ScrollReply = serde_json::from_value(response)?;
        reply.check(&request)?;
        Ok(reply)
    }
    pub async fn session(&self) -> Result<Value> {
        self.request("session", None).await
    }
    pub async fn models(
        &self,
        action: ModelAction,
        target: model_routes::Target,
    ) -> Result<model_routes::Catalog> {
        ensure!(
            valid(&target.thread) && target.worker.as_deref().is_none_or(valid),
            "invalid thread or worker"
        );
        let result = match action {
            ModelAction::List => {
                let mut route = format!("models?thread={}", target.thread);
                if let Some(worker) = target.worker {
                    route.push_str(&format!("&worker={worker}"));
                }
                self.request(&route, None).await?
            }
            ModelAction::Refresh => {
                self.request("models/refresh", Some(serde_json::to_value(target)?))
                    .await?
            }
            ModelAction::Use { profile } => {
                ensure!(valid(&profile), "invalid inference profile name");
                let change = model_routes::Change {
                    target,
                    profile: Some(profile),
                };
                self.request("models", Some(serde_json::to_value(change)?))
                    .await?
            }
            ModelAction::Reset => {
                let change = model_routes::Change {
                    target,
                    profile: None,
                };
                self.request("models", Some(serde_json::to_value(change)?))
                    .await?
            }
        };
        Ok(serde_json::from_value(result)?)
    }
    pub async fn submit(&self, turn: Turn) -> Result<Value> {
        self.request("turns", Some(json!(turn))).await
    }
    pub async fn decide(&self, verb: &str, id: &str) -> Result<Value> {
        ensure!(
            valid(id) && matches!(verb, "approve" | "deny" | "cancel"),
            "invalid decision or id"
        );
        self.request(&format!("decisions/{verb}/{id}"), Some(json!({})))
            .await
    }
    pub(super) async fn socket(&self, path: &str) -> Result<Socket> {
        let mut url = self.url.join(&format!("/v1/{path}"))?;
        url.set_scheme(if self.url.scheme() == "https" {
            "wss"
        } else {
            "ws"
        })
        .map_err(|_| anyhow::anyhow!("invalid URL"))?;
        let mut req = url.as_str().into_client_request()?;
        let mut header = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&format!(
            "Bearer {}",
            self.token
        ))?;
        header.set_sensitive(true);
        req.headers_mut().insert("authorization", header);
        Ok(
            tokio::time::timeout(Duration::from_secs(10), connect_async(req))
                .await
                .context("gateway handshake timed out")?
                .context("gateway connection failed")?
                .0,
        )
    }
    pub async fn feed(&self, thread: &str, after: u64) -> Result<Socket> {
        ensure!(valid(thread), "invalid thread");
        self.socket(&format!("control?thread={thread}&after={after}"))
            .await
    }
    async fn follow(self, thread: String, after: u64, run: Option<&str>, json: bool) -> Result<()> {
        let mut feed = Feed::open(self, thread, after).await?;
        let mut streaming = false;
        loop {
            let event = match feed.next().await? {
                Update::Event(event) => event,
                Update::Disconnected => {
                    eprintln!("Gateway disconnected. Reconnecting to replay missed events.");
                    continue;
                }
                Update::Connected => continue,
            };
            if run.is_some_and(|r| event.run != r) {
                continue;
            }
            if json {
                crate::json(&event)?;
                if run.is_some() && event.terminal() {
                    ensure!(event.kind == "completed", "turn {}", event.kind);
                    return Ok(());
                }
                continue;
            }
            if event.kind == "tool_loop" {
                continue;
            }
            let mut stdout = std::io::stdout().lock();
            if event.kind == "delta" {
                write!(stdout, "{}", clean(&event.line()))?;
                stdout.flush()?;
                streaming = true;
                continue;
            }
            if streaming && event.kind != "usage" {
                writeln!(stdout)?;
            }
            if event.kind == "usage" && streaming {
                continue;
            }
            if !(streaming && event.kind == "completed") && (run.is_none() || event.kind != "user")
            {
                writeln!(stdout, "{}", clean(&event.line()))?;
            }
            streaming = false;
            if run.is_some() && event.terminal() {
                ensure!(event.kind == "completed", "turn {}", event.kind);
                return Ok(());
            }
        }
    }
}
pub async fn receive<T: serde::de::DeserializeOwned>(socket: &mut Socket) -> Result<T> {
    loop {
        match tokio::time::timeout(Duration::from_secs(45), socket.next())
            .await
            .context("gateway heartbeat timed out")?
            .context("gateway disconnected")??
        {
            Message::Text(text) => return Ok(serde_json::from_str(&text)?),
            Message::Ping(_) => socket.flush().await?,
            Message::Pong(_) => (),
            _ => bail!("gateway closed connection"),
        }
    }
}

#[tokio::main(worker_threads = 2)]
pub async fn run(action: Action) -> Result<()> {
    let home = std::env::var_os("MEOWFIK_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/meowfik")))
        .context("set MEOWFIK_HOME")?;
    let path = std::env::var_os("MEOWFIK_TOKEN_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("operator.token"));
    let client = || Client::new(&path);
    let result = match action {
        Action::Serve(config) => return gateway::serve(home, *config).await,
        Action::Providers => providers::Kind::catalog(),
        Action::ModelStatus => client()?.session().await?,
        Action::Model {
            thread,
            worker,
            action,
        } => serde_json::to_value(
            client()?
                .models(
                    action.unwrap_or(ModelAction::List),
                    model_routes::Target { thread, worker },
                )
                .await?,
        )?,
        Action::Usage => client()?.request("usage", None).await?,
        Action::Pair { role, out } => Db::open(&home)?.pair(&role, &out)?,
        Action::Devices => Db::open(&home)?.devices()?,
        Action::Backup { out } => backup::create(&home, &out)?,
        Action::Restore { from } => backup::restore(&home, &from)?,
        Action::Revoke { device } => Db::open(&home)?.revoke(&device)?,
        Action::Worktree { action } => worktree::run(action, &home).await?,
        Action::Worker {
            root,
            allow_edits,
            checkpoints,
            reconnect,
            project_instructions,
            search,
            browser_preview,
            git_inspect,
            git_common_dir,
            worktree_parent,
            check_config,
        } => {
            let client = client()?;
            ensure!(
                !path.canonicalize()?.starts_with(root.canonicalize()?),
                "credential inside workspace"
            );
            store::private_state(&home)?;
            let root = workspace::Root::open(&root, allow_edits, &home)?;
            root.lock_worker()?;
            let linked = git_common_dir
                .as_deref()
                .map(|common| {
                    ensure!(
                        !path.canonicalize()?.starts_with(common.canonicalize()?),
                        "credential inside shared Git metadata"
                    );
                    worktree::LinkedGit::open(&root, common, &home)
                })
                .transpose()?;
            let browser = browser_preview
                .as_deref()
                .map(|file| browser::Browser::open(file, &root, &home, &path))
                .transpose()?;
            let journal = receipts::Journal::open(&home, hash(&client.token), checkpoints)?;
            let worktrees = match worktree_parent {
                Some(parent) => Some(worktree::Enrollment::open(&root, &parent, &home).await?),
                None => None,
            };
            let sandbox = sandbox::Sandbox::open(&root, git_inspect, check_config, linked).await?;
            return worker_client::Runtime::new(
                root,
                journal,
                sandbox,
                allow_edits,
                checkpoints,
                project_instructions,
                search,
            )
            .with_browser(browser)
            .with_worktrees(worktrees)
            .run(&client, reconnect)
            .await;
        }
        Action::Workers => client()?.workers().await?,
        Action::Browser {
            action,
            session,
            worker,
            thread,
            out,
            epoch,
            sequence,
            direction,
        } => {
            if matches!(action, browser::ControlCommand::Scroll) {
                ensure!(
                    out.is_none(),
                    "use browser frame --out to export a viewport"
                );
                let request = browser::ScrollRequest {
                    thread,
                    session,
                    epoch: epoch.context("use --epoch from the current viewport")?,
                    sequence: sequence.context("use --sequence from the current viewport")?,
                    direction: direction.context("use --direction up or down")?,
                };
                let result = client()?.browser_scroll(&worker, request).await?;
                json!({"session":result.session,"epoch":result.epoch,"sequence":result.sequence,
                    "movement":result.movement,"next_sequence":result.viewport.as_ref().map(|frame| frame.sequence)})
            } else if matches!(action, browser::ControlCommand::Frame) {
                ensure!(
                    epoch.is_none() && sequence.is_none() && direction.is_none(),
                    "scroll options belong to browser scroll"
                );
                let path =
                    out.context("use --out to name a new JPEG file for the browser frame")?;
                client()?
                    .browser_frame(&worker, &thread, &session)
                    .await?
                    .export(&path)?
            } else {
                ensure!(out.is_none(), "--out is only available for browser frame");
                ensure!(
                    epoch.is_none() && sequence.is_none() && direction.is_none(),
                    "scroll options belong to browser scroll"
                );
                client()?
                    .browser(
                        &worker,
                        browser::Control {
                            action,
                            session,
                            thread,
                        },
                    )
                    .await?
            }
        }
        Action::Threads => client()?.threads().await?,
        Action::Schedule { action } => client()?.schedule(action).await?,
        Action::Inbox { action } => {
            client()?
                .inbox(action.unwrap_or_else(InboxAction::recent))
                .await?
        }
        Action::Notify { action } => client()?.notify(action).await?,
        Action::Export { thread, out } => {
            ensure!(valid(&thread), "invalid thread");
            let data = client()?
                .request(&format!("threads/{thread}/export"), None)
                .await?;
            let directory = out
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let parent = directory.canonicalize()?;
            let name = out
                .file_name()
                .context("export output requires a file name")?;
            let destination = parent.join(name);
            ensure!(!destination.exists(), "export destination already exists");
            let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
            let encoded = serde_json::to_vec_pretty(&data)?;
            std::io::Write::write_all(temp.as_file_mut(), &encoded)?;
            temp.as_file().sync_all()?;
            temp.persist_noclobber(&destination)?;
            std::fs::File::open(&parent)?.sync_all()?;
            json!({"exported": destination, "thread": thread})
        }
        Action::Prune {
            older_than_days,
            dry_run,
        } => {
            client()?
                .request(
                    "retention/prune",
                    Some(serde_json::to_value(store::lifecycle::PruneRequest {
                        older_than_days,
                        dry_run,
                    })?),
                )
                .await?
        }
        Action::Sensors { action } => match action {
            SensorAction::List => client()?.request("sensors", None).await?,
            SensorAction::Read { name } => {
                ensure!(valid(&name), "invalid sensor name");
                client()?.request(&format!("sensors/{name}"), None).await?
            }
        },
        Action::Attachments { action } => match action {
            AttachmentAction::Upload {
                thread,
                file,
                media_type,
            } => {
                use base64::{Engine as _, engine::general_purpose::STANDARD};
                ensure!(valid(&thread), "invalid thread");
                let meta = file.symlink_metadata().context("attachment file missing")?;
                ensure!(
                    meta.is_file()
                        && meta.len() > 0
                        && meta.len() <= store::attachments::MAX_ATTACHMENT_BYTES as u64,
                    "attachment file must be a regular file up to 1 MiB"
                );
                let name = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .context("attachment requires a valid UTF-8 file name")?
                    .to_owned();
                let bytes = std::fs::read(&file)?;
                client()?
                    .request(
                        &format!("threads/{thread}/attachments"),
                        Some(serde_json::to_value(store::attachments::UploadRequest {
                            name,
                            media_type,
                            content_base64: STANDARD.encode(bytes),
                        })?),
                    )
                    .await?
            }
            AttachmentAction::List { thread } => {
                ensure!(valid(&thread), "invalid thread");
                client()?
                    .request(&format!("threads/{thread}/attachments"), None)
                    .await?
            }
            AttachmentAction::Get { id, out } => {
                use base64::{Engine as _, engine::general_purpose::STANDARD};
                ensure!(valid(&id), "invalid attachment id");
                let data = client()?
                    .request(&format!("attachments/{id}"), None)
                    .await?;
                let bundle: store::attachments::AttachmentBundle = serde_json::from_value(data)?;
                let bytes = STANDARD.decode(&bundle.content_base64)?;
                let directory = out
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let parent = directory.canonicalize()?;
                let name = out
                    .file_name()
                    .context("attachment output requires a file name")?;
                let destination = parent.join(name);
                ensure!(
                    !destination.exists(),
                    "attachment destination already exists"
                );
                let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
                std::io::Write::write_all(temp.as_file_mut(), &bytes)?;
                temp.as_file().sync_all()?;
                temp.persist_noclobber(&destination)?;
                std::fs::File::open(&parent)?.sync_all()?;
                json!({"saved": destination, "id": bundle.meta.id, "sha256": bundle.meta.sha256})
            }
            AttachmentAction::Delete { id } => {
                ensure!(valid(&id), "invalid attachment id");
                client()?
                    .delete_request(&format!("attachments/{id}"))
                    .await?
            }
        },
        Action::Fork {
            source,
            thread,
            worker,
            at,
        } => {
            client()?
                .fork(Fork {
                    source,
                    thread,
                    worker,
                    at,
                })
                .await?
        }
        Action::Goals { thread, before } => {
            ensure!(valid(&thread), "invalid thread");
            let mut path = format!("threads/{thread}/goals");
            if let Some(before) = before {
                path.push_str(&format!("?before={before}"));
            }
            client()?.request(&path, None).await?
        }
        Action::Reconcile { run } => {
            ensure!(valid(&run), "invalid run id");
            client()?
                .request(&format!("runs/{run}/reconcile"), Some(json!({})))
                .await?
        }
        Action::Log { thread, after } => {
            ensure!(valid(&thread), "invalid thread");
            client()?
                .request(&format!("threads/{thread}/events?after={after}"), None)
                .await?
        }
        Action::Attach {
            thread,
            after,
            json,
        } => return client()?.follow(thread, after, None, json).await,
        Action::Chat {
            thread,
            worker,
            id,
            detach,
            json,
            steer,
            enqueue,
            text,
        } => {
            let client = client()?;
            let receipt = client
                .submit(Turn {
                    thread: thread.clone(),
                    worker,
                    worker_scope: None,
                    model_revision: None,
                    steer,
                    enqueue,
                    id: id.unwrap_or_else(uuid),
                    text,
                })
                .await?;
            if !detach {
                let run = receipt["run"].as_str().context("missing run")?;
                eprintln!("Run {run}");
                return client
                    .follow(
                        thread,
                        receipt["after"].as_u64().context("missing cursor")?,
                        Some(run),
                        json,
                    )
                    .await;
            }
            receipt
        }
        Action::Approve { approval } => client()?.decide("approve", &approval).await?,
        Action::Deny { approval } => client()?.decide("deny", &approval).await?,
        Action::Cancel { run } => client()?.decide("cancel", &run).await?,
        Action::Acp { root, worker } => return acp::open(client()?, root, worker).await,
        Action::McpServe => return mcp_server::serve_stdio(client()?).await,
        Action::Tui { thread, worker } => return terminal::open(client()?, thread, worker).await,
    };
    crate::json(result)
}
