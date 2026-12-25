use super::*;
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path as Param, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use fs2::FileExt;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use store::schedules;
use tokio::sync::{Notify, mpsc, oneshot};

#[derive(Clone)]
pub struct Worker {
    tx: mpsc::Sender<(Job, oneshot::Sender<Reply>)>,
    pub device: String,
    pub edits: bool,
    pub file_create: bool,
    receipts: bool,
    pub git: bool,
    pub check: bool,
    pub check_catalog: bool,
    pub checkpoints: bool,
    pub project_instructions: bool,
    pub search: bool,
    pub preview: bool,
    pub preview_click: bool,
    pub public_browser: bool,
    pub browser_sessions: bool,
    pub browser_links: bool,
    pub browser_frames: bool,
    pub browser_scroll: bool,
    pub browser_row_click: bool,
    pub browser_search_fill: bool,
    pub worktrees: bool,
    pub worktree_merge: bool,
    pub branch_integration: bool,
    pub delegation_parent: bool,
    pub delegation_discovery: bool,
    workspace: Option<String>,
    linked_checkout: Option<String>,
}
impl Worker {
    pub fn registered_workspace(&self) -> Option<&str> {
        self.workspace
            .as_deref()
            .filter(|scope| scope.len() == 64 && scope.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    pub fn linked_checkout(&self) -> Option<&str> {
        self.linked_checkout
            .as_deref()
            .filter(|scope| scope.len() == 64 && scope.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    pub fn same_connection(&self, other: &Self) -> bool {
        self.tx.same_channel(&other.tx)
    }

    pub async fn call(&self, op: Op) -> Result<String> {
        self.call_named(uuid(), op).await
    }

    pub async fn call_named(&self, id: String, op: Op) -> Result<String> {
        let limit = if matches!(
            op,
            Op::WorktreeList
                | Op::WorktreePreview { .. }
                | Op::WorktreeCreate { .. }
                | Op::WorktreeResolve { .. }
                | Op::WorktreeCandidates { .. }
                | Op::WorktreeMerge { .. }
                | Op::WorktreeBranchPreview { .. }
                | Op::WorktreeBranchApply { .. }
        ) {
            Duration::from_secs(25)
        } else {
            Duration::from_secs(15)
        };
        let (tx, rx) = oneshot::channel();
        self.tx
            .try_send((Job { id: id.clone(), op }, tx))
            .map_err(|_| anyhow::anyhow!("worker offline or busy"))?;
        let reply = tokio::time::timeout(limit, rx)
            .await
            .context("worker timed out, outcome unknown")?
            .context("worker disconnected, outcome unknown")?;
        ensure!(reply.id == id, "mismatched receipt");
        reply.result.map_err(anyhow::Error::msg)
    }
}
#[derive(Clone)]
pub struct Server {
    pub home: PathBuf,
    pub db: Db,
    workers: Arc<Mutex<HashMap<String, Worker>>>,
    pub provider: Option<Arc<agent::Provider>>,
    pub(super) models: Arc<model_routes::Registry>,
    schedules_wake: Option<Arc<Notify>>,
    notify_wake: Option<Arc<Notify>>,
    pub profile: Arc<String>,
    pub skills: Arc<agent::Skills>,
    pub mcp: Option<Arc<mcp::Registry>>,
    pub web: Arc<web_fetch::Web>,
    pub search: Option<Arc<web_search::Search>>,
    pub(super) github_ci: Option<Arc<github_ci::GitHub>>,
    pub(super) notifier: Option<Arc<notifications::Notifier>>,
    pub(super) sensors: Option<Arc<sensors::Broker>>,
}
impl Server {
    pub(super) fn schedules_enabled(&self) -> bool {
        self.schedules_wake.is_some()
    }

    pub(super) fn wake_schedules(&self) {
        if let Some(wake) = &self.schedules_wake {
            wake.notify_one();
        }
    }

    pub(super) fn wake_notifications(&self) {
        if let Some(wake) = &self.notify_wake {
            wake.notify_one();
        }
    }

    pub(super) fn find_worker(&self, name: &str) -> Option<Worker> {
        self.workers.lock().unwrap().get(name).cloned()
    }

    pub(super) fn linked_workers(&self) -> Vec<Worker> {
        self.workers
            .lock()
            .unwrap()
            .values()
            .filter(|worker| worker.linked_checkout().is_some())
            .cloned()
            .collect()
    }

    fn worker_for(&self, turn: &Turn) -> Option<Worker> {
        self.find_worker(turn.worker.as_deref()?).filter(|worker| {
            turn.worker_scope
                .as_ref()
                .is_none_or(|scope| worker.workspace.as_ref() == Some(scope))
        })
    }

    pub fn usage(&self) -> Result<Value> {
        self.db.usage(
            self.models.daily_output_tokens,
            self.models.daily_spend_microusd,
        )
    }

    fn on_route(&self, route: &model_routes::Route) -> Self {
        let mut state = self.clone();
        state.provider = route.provider.clone();
        state
    }
}
type Api<T> = std::result::Result<T, (StatusCode, String)>;
fn bad(e: anyhow::Error) -> (StatusCode, String) {
    (StatusCode::CONFLICT, e.to_string())
}
struct Auth {
    id: String,
    digest: String,
}
fn auth(db: &Db, headers: &HeaderMap, roles: &[&str]) -> Api<Auth> {
    let denied = || {
        (
            StatusCode::UNAUTHORIZED,
            "missing or revoked device credential".into(),
        )
    };
    let bearer = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(denied)?;
    let digest = hash(bearer);
    let (id, role) = db.auth(&digest).map_err(|_| denied())?;
    if !roles.contains(&role.as_str()) {
        return Err((StatusCode::FORBIDDEN, "role denied".into()));
    }
    Ok(Auth { id, digest })
}
const READ: &[&str] = &["operator", "viewer"];
#[derive(clap::Args)]
pub struct ServeOptions {
    #[arg(long, default_value_t = 7887)]
    port: u16,
    #[arg(long)]
    profile: Option<PathBuf>,
    /// Trusted directory containing NAME/SKILL.md instructions.
    #[arg(long)]
    skills: Option<PathBuf>,
    /// Trusted MCP server configuration. Repeat for multiple namespaces.
    #[arg(long)]
    mcp: Vec<PathBuf>,
    /// Allow approved page reads from this HTTPS origin. Repeat to add origins.
    #[arg(long = "web-origin")]
    web_origins: Vec<String>,
    /// Review due goal checkpoints locally, without making model calls.
    #[arg(long)]
    heartbeat_goals: bool,
    /// Run reviewed check schedules and explicitly enrolled goal reviews.
    #[arg(long)]
    run_schedules: bool,
    /// Enroll a named model profile for selection in the CLI and TUI. Repeat to add more.
    #[arg(long = "enable-inference-profile")]
    enabled_profiles: Vec<String>,
    #[command(flatten)]
    inference: providers::Options,
    #[command(flatten)]
    search: web_search::SearchOptions,
    /// Trusted JSON configuration for read-only gateway sensors.
    #[arg(long)]
    sensor_config: Option<PathBuf>,
    #[command(flatten)]
    github_ci: github_ci::GitHubOptions,
    #[command(flatten)]
    notifications: notifications::NotifyOptions,
}

pub async fn serve(home: PathBuf, config: ServeOptions) -> Result<()> {
    let ServeOptions {
        port,
        profile,
        skills,
        mcp,
        web_origins,
        heartbeat_goals,
        run_schedules,
        enabled_profiles,
        inference,
        search,
        sensor_config,
        github_ci,
        notifications,
    } = config;
    let db = Db::open(&home)?;
    let lock = std::fs::File::create(home.join("serve.lock"))?;
    lock.try_lock_exclusive()
        .context("gateway already running")?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let models = Arc::new(model_routes::Registry::load(inference, enabled_profiles)?);
    let provider = models.default().provider.clone();
    let profile = Arc::new(agent::profile(profile)?);
    let skills = Arc::new(agent::load_skills(skills)?);
    let mcp = if mcp.is_empty() {
        None
    } else {
        Some(Arc::new(mcp::Registry::load(mcp).await?))
    };
    let web = Arc::new(web_fetch::Web::from_origins(web_origins)?);
    let search = search.open()?.map(Arc::new);
    let sensors = sensor_config
        .as_deref()
        .map(sensors::Broker::load)
        .transpose()?;
    let credentials = home.join("operator.token");
    if db.devices()?.as_array().is_some_and(Vec::is_empty) {
        db.pair("operator", &credentials)?;
    }
    db.recover()?;
    if heartbeat_goals {
        let db = db.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                if let Err(error) = db.notice_due_goals(crate::now()) {
                    eprintln!("Goal checkpoint review failed: {error}");
                }
            }
        });
    }
    eprintln!(
        "Meowfik · http://{} · {} · state {}",
        listener.local_addr()?,
        if provider.is_some() {
            "hosted model"
        } else {
            "offline tools"
        },
        home.display()
    );
    let schedules_wake = run_schedules.then(|| Arc::new(Notify::new()));
    let notifier = notifications.open()?.map(Arc::new);
    let notify_wake = notifier.as_ref().map(|_| Arc::new(Notify::new()));
    let server = Server {
        home,
        db,
        provider,
        models,
        schedules_wake,
        notify_wake,
        profile,
        skills,
        mcp,
        web,
        search,
        github_ci: github_ci.open()?.map(Arc::new),
        notifier,
        sensors,
        workers: Default::default(),
    };
    if let Some(wake) = &server.schedules_wake {
        tokio::spawn(run_schedules_loop(server.clone(), wake.clone()));
    }
    if let Some(wake) = &server.notify_wake {
        tokio::spawn(run_notifications_loop(server.clone(), wake.clone()));
    }
    let discovery = server.models.clone();
    tokio::spawn(async move { discovery.discover(false).await });
    tokio::spawn(dispatch_queue(server.clone()));
    let app = Router::new()
        .route("/v1/health", get(|| async { Json(json!({"version":1})) }))
        .route("/v1/session", get(session))
        .route("/v1/models", get(models_catalog).post(select_model))
        .route("/v1/models/refresh", post(refresh_models))
        .route("/v1/usage", get(usage))
        .route("/v1/threads", get(threads))
        .route("/v1/threads/fork", post(fork))
        .route("/v1/workers", get(workers))
        .route("/v1/threads/{thread}/events", get(events))
        .route("/v1/threads/{thread}/goals", get(goals))
        .route("/v1/threads/{thread}/export", get(export_thread))
        .route("/v1/threads/{thread}/attachments", get(list_attachments))
        .route(
            "/v1/attachments/{id}",
            get(read_attachment).delete(delete_attachment),
        )
        .route("/v1/retention/prune", post(prune_history))
        .route("/v1/schedules", get(list_schedules).post(add_schedule))
        .route("/v1/schedules/{name}/state", post(change_schedule))
        .route("/v1/schedules/{name}/reviews", get(schedule_reviews))
        .route("/v1/inbox", get(inbox))
        .route("/v1/inbox/{id}/read", post(read_notice))
        .route("/v1/sensors", get(list_sensors))
        .route("/v1/sensors/{name}", get(read_sensor))
        .route(
            "/v1/notifications/destinations",
            get(notification_destinations),
        )
        .route(
            "/v1/notifications/subscriptions",
            get(notification_subscriptions),
        )
        .route(
            "/v1/notifications/subscriptions/{name}/state",
            post(change_notification_subscription),
        )
        .route("/v1/notifications/deliveries", get(notification_deliveries))
        .route(
            "/v1/notifications/deliveries/{id}/retry",
            post(retry_notification_delivery),
        )
        .route("/v1/turns", post(start))
        .route("/v1/browser/{worker}/control", post(browser_control))
        .route("/v1/browser/{worker}/scroll", post(browser_scroll))
        .route("/v1/decisions/{action}/{id}", post(decision))
        .route("/v1/runs/{run}/reconcile", post(reconcile))
        .route("/v1/acp/sessions", post(acp_new))
        .route("/v1/acp/sessions/{id}/resume", post(acp_resume))
        .route("/v1/acp/list", post(acp_list))
        .route("/v1/control", get(control))
        .route("/v1/worker", get(worker))
        .layer(DefaultBodyLimit::max(65536))
        .with_state(server.clone());
    let uploads = Router::new()
        .route("/v1/threads/{thread}/attachments", post(upload_attachment))
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .with_state(server);
    axum::serve(listener, app.merge(uploads)).await?;
    Ok(())
}

async fn run_schedules_loop(server: Server, wake: Arc<Notify>) {
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = timer.tick() => {},
            _ = wake.notified() => {},
        }
        if let Err(error) = server.db.review_due_schedules(crate::now()) {
            eprintln!("Scheduled goal review failed: {error}");
        } else {
            server.wake_notifications();
        }
        if let Err(error) = scheduled_check::dispatch(&server) {
            eprintln!("Could not dispatch a scheduled check: {error}");
        }
        if let Err(error) = scheduled_ci::dispatch(&server) {
            eprintln!("Could not dispatch a CI watch: {error}");
        }
    }
}

async fn run_notifications_loop(server: Server, wake: Arc<Notify>) {
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = timer.tick() => {},
            _ = wake.notified() => {},
        }
        if let Err(error) = notifications::dispatch(&server) {
            eprintln!("Could not dispatch notification delivery: {error}");
        }
    }
}

async fn list_schedules(
    State(s): State<Server>,
    h: HeaderMap,
) -> Api<Json<Vec<schedules::Schedule>>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(s.db.schedules(&user.id).map_err(bad)?))
}

async fn add_schedule(
    State(s): State<Server>,
    h: HeaderMap,
    Json(draft): Json<schedules::Draft>,
) -> Api<Json<schedules::Schedule>> {
    let user = auth(&s.db, &h, &["operator"])?;
    let schedule =
        s.db.add_schedule(&user.id, draft, crate::now())
            .map_err(bad)?;
    if let Some(wake) = &s.schedules_wake {
        wake.notify_one();
    }
    Ok(Json(schedule))
}

async fn change_schedule(
    State(s): State<Server>,
    h: HeaderMap,
    Param(name): Param<String>,
    Json(change): Json<schedules::Change>,
) -> Api<Json<schedules::Schedule>> {
    let user = auth(&s.db, &h, &["operator"])?;
    let schedule =
        s.db.change_schedule(&user.id, &name, change, crate::now())
            .map_err(bad)?;
    if let Some(wake) = &s.schedules_wake {
        wake.notify_one();
    }
    Ok(Json(schedule))
}

async fn schedule_reviews(
    State(s): State<Server>,
    h: HeaderMap,
    Param(name): Param<String>,
    Query(cursor): Query<GoalCursor>,
) -> Api<Json<Vec<schedules::Review>>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.review_schedule_runs(&user.id, &name, cursor.before)
            .map_err(bad)?,
    ))
}

#[derive(Deserialize)]
struct InboxCursor {
    after: Option<u64>,
    before: Option<u64>,
    #[serde(default)]
    unread: bool,
}

async fn inbox(
    State(s): State<Server>,
    h: HeaderMap,
    Query(cursor): Query<InboxCursor>,
) -> Api<Json<Vec<schedules::Notice>>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.inbox(&user.id, cursor.after, cursor.before, cursor.unread)
            .map_err(bad)?,
    ))
}

async fn read_notice(
    State(s): State<Server>,
    h: HeaderMap,
    Param(id): Param<u64>,
) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.read_notice(&user.id, id, crate::now()).map_err(bad)?,
    ))
}

async fn export_thread(
    State(s): State<Server>,
    h: HeaderMap,
    Param(thread): Param<String>,
) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.export_thread(&user.id, &thread, crate::now())
            .map_err(bad)?,
    ))
}

async fn prune_history(
    State(s): State<Server>,
    h: HeaderMap,
    Json(request): Json<store::lifecycle::PruneRequest>,
) -> Api<Json<store::lifecycle::PruneReport>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.prune_owner_history(&user.id, &request, crate::now())
            .map_err(bad)?,
    ))
}

async fn upload_attachment(
    State(s): State<Server>,
    h: HeaderMap,
    Param(thread): Param<String>,
    Json(request): Json<store::attachments::UploadRequest>,
) -> Api<Json<store::attachments::AttachmentMeta>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.save_attachment(&s.home, &user.id, &thread, &request, crate::now())
            .map_err(bad)?,
    ))
}

async fn list_attachments(
    State(s): State<Server>,
    h: HeaderMap,
    Param(thread): Param<String>,
) -> Api<Json<Vec<store::attachments::AttachmentMeta>>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(s.db.list_attachments(&user.id, &thread).map_err(bad)?))
}

async fn read_attachment(
    State(s): State<Server>,
    h: HeaderMap,
    Param(id): Param<String>,
) -> Api<Json<store::attachments::AttachmentBundle>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.read_attachment(&s.home, &user.id, &id).map_err(bad)?,
    ))
}

async fn delete_attachment(
    State(s): State<Server>,
    h: HeaderMap,
    Param(id): Param<String>,
) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.delete_attachment(&s.home, &user.id, &id)
            .map_err(bad)?,
    ))
}

#[derive(Deserialize)]
struct DeliveryCursor {
    after: Option<u64>,
    before: Option<u64>,
    state: Option<String>,
}

async fn notification_destinations(
    State(s): State<Server>,
    h: HeaderMap,
) -> Api<Json<Vec<notifications::DestinationSummary>>> {
    auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.notifier
            .as_ref()
            .map_or_else(Vec::new, |notifier| notifier.summaries()),
    ))
}

async fn notification_subscriptions(
    State(s): State<Server>,
    h: HeaderMap,
) -> Api<Json<Vec<store::notifications::Subscription>>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.notification_subscriptions(&user.id).map_err(bad)?,
    ))
}

async fn change_notification_subscription(
    State(s): State<Server>,
    h: HeaderMap,
    Param(name): Param<String>,
    Json(change): Json<schedules::Change>,
) -> Api<Json<store::notifications::Subscription>> {
    let user = auth(&s.db, &h, &["operator"])?;
    let subscription =
        s.db.change_notification_subscription(&user.id, &name, change, crate::now())
            .map_err(bad)?;
    s.wake_notifications();
    Ok(Json(subscription))
}

async fn notification_deliveries(
    State(s): State<Server>,
    h: HeaderMap,
    Query(cursor): Query<DeliveryCursor>,
) -> Api<Json<Vec<store::notifications::Delivery>>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.notification_deliveries(
            &user.id,
            cursor.after,
            cursor.before,
            cursor.state.as_deref(),
        )
        .map_err(bad)?,
    ))
}

async fn retry_notification_delivery(
    State(s): State<Server>,
    h: HeaderMap,
    Param(id): Param<u64>,
) -> Api<Json<store::notifications::Delivery>> {
    let user = auth(&s.db, &h, &["operator"])?;
    let delivery =
        s.db.retry_notification_delivery(&user.id, id, crate::now())
            .map_err(bad)?;
    s.wake_notifications();
    Ok(Json(delivery))
}
async fn read_sensor(
    State(s): State<Server>,
    h: HeaderMap,
    Param(name): Param<String>,
) -> Api<Json<sensors::Reading>> {
    auth(&s.db, &h, &["operator"])?;
    let broker = s
        .sensors
        .as_ref()
        .ok_or_else(|| (StatusCode::NOT_FOUND, "sensor broker is not enabled".into()))?;
    Ok(Json(broker.read(&name, crate::now()).map_err(bad)?))
}

async fn list_sensors(
    State(s): State<Server>,
    h: HeaderMap,
) -> Api<Json<Vec<sensors::SensorSummary>>> {
    auth(&s.db, &h, READ)?;
    Ok(Json(
        s.sensors
            .as_ref()
            .map_or_else(Vec::new, |broker| broker.summaries()),
    ))
}

async fn session(State(s): State<Server>, h: HeaderMap) -> Api<Json<Value>> {
    auth(&s.db, &h, READ)?;
    Ok(Json(json!({
        "model": s.provider.as_ref().map(|p| &p.config.model),
        "schedules_enabled": s.schedules_wake.is_some(),
        "github_ci_enabled": s.github_ci.is_some(),
        "notifications_enabled": s.notifier.is_some(),
        "sensors_enabled": s.sensors.is_some(),
        "provider": s.provider.as_ref().map(|p| p.config.kind),
        "inference_profile":s.provider.as_ref().and_then(|p|p.config.profile.as_deref()),
        "model_selection": true,
        "max_steps": s.provider.as_ref().map(|p| p.config.max_steps),
        "context_bytes": s.provider.as_ref().map(|p| p.config.context_bytes),
        "daily_output_tokens": s.models.daily_output_tokens,
        "daily_spend_microusd": s.models.daily_spend_microusd,
        "model_tools": s.provider.as_ref().is_some_and(|p| p.config.tools_enabled),
    })))
}

fn model_workspace(s: &Server, target: &model_routes::Target) -> Result<Option<String>> {
    ensure!(
        valid(&target.thread) && target.worker.as_deref().is_none_or(valid),
        "invalid thread or worker"
    );
    target
        .worker
        .as_deref()
        .map(|id| {
            s.find_worker(id)
                .and_then(|worker| worker.registered_workspace().map(str::to_owned))
                .context("select an online registered workspace for its model profile")
        })
        .transpose()
}

async fn models_catalog(
    State(s): State<Server>,
    h: HeaderMap,
    Query(target): Query<model_routes::Target>,
) -> Api<Json<model_routes::Catalog>> {
    auth(&s.db, &h, READ)?;
    s.models.discover(false).await;
    let workspace = model_workspace(&s, &target).map_err(bad)?;
    let selected =
        s.db.model_selection(&target, workspace.as_deref())
            .map_err(bad)?;
    Ok(Json(s.models.catalog(selected)))
}

async fn refresh_models(
    State(s): State<Server>,
    h: HeaderMap,
    Json(target): Json<model_routes::Target>,
) -> Api<Json<model_routes::Catalog>> {
    auth(&s.db, &h, &["operator"])?;
    let workspace = model_workspace(&s, &target).map_err(bad)?;
    s.models.discover(true).await;
    let selected =
        s.db.model_selection(&target, workspace.as_deref())
            .map_err(bad)?;
    Ok(Json(s.models.catalog(selected)))
}

async fn select_model(
    State(s): State<Server>,
    h: HeaderMap,
    Json(change): Json<model_routes::Change>,
) -> Api<Json<model_routes::Catalog>> {
    let user = auth(&s.db, &h, &["operator"])?;
    s.models.discover(false).await;
    let workspace = model_workspace(&s, &change.target).map_err(bad)?;
    let selected = change
        .profile
        .map(|profile| -> Result<_> {
            let route = s
                .models
                .named(&profile)
                .context("model profile is not enrolled on this gateway")?;
            Ok(store::ModelSelection {
                profile,
                route: route.key.clone(),
            })
        })
        .transpose()
        .map_err(bad)?;
    s.db.set_model_selection(
        &user.id,
        &change.target,
        workspace.as_deref(),
        selected.as_ref(),
    )
    .map_err(bad)?;
    Ok(Json(s.models.catalog(selected)))
}
async fn usage(State(s): State<Server>, h: HeaderMap) -> Api<Json<Value>> {
    auth(&s.db, &h, READ)?;
    Ok(Json(s.usage().map_err(bad)?))
}
async fn threads(State(s): State<Server>, h: HeaderMap) -> Api<Json<Value>> {
    auth(&s.db, &h, READ)?;
    Ok(Json(s.db.threads().map_err(bad)?))
}
#[derive(Deserialize)]
struct GoalCursor {
    before: Option<u64>,
}
async fn goals(
    State(s): State<Server>,
    h: HeaderMap,
    Param(thread): Param<String>,
    Query(cursor): Query<GoalCursor>,
) -> Api<Json<Vec<store::Goal>>> {
    auth(&s.db, &h, READ)?;
    Ok(Json(s.db.goals(&thread, cursor.before).map_err(bad)?))
}
async fn workers(State(s): State<Server>, h: HeaderMap) -> Api<Json<Value>> {
    auth(&s.db, &h, READ)?;
    let workers = s.workers.lock().unwrap();
    Ok(Json(Value::Array(
        workers
            .values()
            .map(|w| json!({"device":w.device,"edits":w.edits,"file_create":w.file_create,"git":w.git,"check":w.check,"check_catalog":w.check_catalog,"checkpoints":w.checkpoints,"project_instructions":w.project_instructions,"search":w.search,"preview":w.preview,"preview_click":w.preview_click,"public_browser":w.public_browser,"browser_sessions":w.browser_sessions,"browser_links":w.browser_links,"browser_frames":w.browser_frames,"browser_scroll":w.browser_scroll,"browser_row_click":w.browser_row_click,"browser_search_fill":w.browser_search_fill,"worktrees":w.worktrees,"linked_worktree":w.linked_checkout().is_some(),"workspace":w.workspace}))
            .collect(),
    )))
}
#[derive(Deserialize)]
struct Cursor {
    #[serde(default)]
    after: u64,
}
async fn events(
    State(s): State<Server>,
    h: HeaderMap,
    Param(t): Param<String>,
    Query(q): Query<Cursor>,
) -> Api<Json<Vec<Event>>> {
    auth(&s.db, &h, READ)?;
    Ok(Json(s.db.events(&t, q.after).map_err(bad)?))
}
async fn start(State(s): State<Server>, h: HeaderMap, Json(cmd): Json<Turn>) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    let worker = s.worker_for(&cmd);
    let workspace = worker.as_ref().and_then(Worker::registered_workspace);
    let (receipt, route) =
        s.db.begin(&user.id, &cmd, workspace, &s.models)
            .map_err(bad)?;
    if let Some(route) = route {
        let id = receipt["run"].as_str().unwrap().to_owned();
        let provider = s
            .models
            .route(&route)
            .context("accepted model route is unavailable")
            .map_err(bad)?;
        spawn_turn(s.on_route(&provider), id, user.id, cmd, worker);
    }
    Ok(Json(receipt))
}

async fn fork(
    State(s): State<Server>,
    h: HeaderMap,
    Json(request): Json<Fork>,
) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    let worker = request
        .worker
        .as_deref()
        .and_then(|name| s.find_worker(name));
    let workspace = worker.as_ref().and_then(Worker::registered_workspace);
    Ok(Json(s.db.fork(&user.id, &request, workspace).map_err(bad)?))
}

async fn dispatch_queue(s: Server) {
    let mut tick = tokio::time::interval(Duration::from_millis(300));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if let Err(e) = schedule_ready_turns(&s) {
            eprintln!("Could not dispatch queued follow-ups: {e}");
        }
    }
}

fn schedule_ready_turns(s: &Server) -> Result<()> {
    for pending in s.db.ready_queue()? {
        let Some(route) = s.models.route(&pending.route) else {
            continue;
        };
        let worker = s.worker_for(&pending.turn);
        if pending.turn.worker.is_some() && worker.is_none() {
            continue;
        }
        if s.db.claim_queued(&pending)? {
            spawn_turn(
                s.on_route(&route),
                pending.run,
                pending.device,
                pending.turn,
                worker,
            );
        }
    }
    Ok(())
}

fn spawn_turn(s: Server, id: String, device: String, cmd: Turn, worker: Option<Worker>) {
    tokio::spawn(async move {
        let stop = async {
            loop {
                if !s.db.operator_active(&device).unwrap_or_default() {
                    break "device revoked";
                }
                if !matches!(
                    s.db.state(&id).as_deref(),
                    Ok("running" | "approved" | "approval" | "executing")
                ) {
                    break "stopped";
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        let result = tokio::select! {
            biased;
            reason = stop => Err(anyhow::anyhow!("{reason}")),
            r = agent::run(&s, &id, &cmd, worker.as_ref()) => r,
            _ = tokio::time::sleep(Duration::from_secs(360)) => Err(anyhow::anyhow!("run deadline exceeded"))
        };
        let ok = result.is_ok();
        let mut text = result.unwrap_or_else(|e| e.to_string());
        if !ok && matches!(s.db.state(&id).as_deref(), Ok("executing")) {
            text.push_str(" · inspect target before retrying, operation outcome uncertain")
        }
        if let Err(e) = s.db.finish(&id, ok, json!(text)) {
            eprintln!("failed to record result for {id}: {e}")
        }
    });
}

pub(super) fn spawn_child(s: Server, child: store::Child, worker: Worker) {
    spawn_turn(s, child.run, child.device, child.turn, Some(worker));
}
async fn decision(
    State(s): State<Server>,
    h: HeaderMap,
    Param((action, id)): Param<(String, String)>,
) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(s.db.decide(&action, &id, &user.id).map_err(bad)?))
}
async fn browser_control(
    State(s): State<Server>,
    h: HeaderMap,
    Param(worker): Param<String>,
    Json(request): Json<browser::Control>,
) -> Api<impl IntoResponse> {
    let user = auth(&s.db, &h, &["operator"])?;
    let worker = s
        .workers
        .lock()
        .unwrap()
        .get(&worker)
        .cloned()
        .ok_or((StatusCode::CONFLICT, "browser worker is offline".into()))?;
    let thread = request.thread.clone();
    let session = request.session.clone();
    let action = request.action;
    let state = browser::control(&worker, &user.id, request)
        .await
        .map_err(bad)?;
    match action {
        browser::ControlCommand::Close => {
            s.db.invalidate_browser_approvals(
                &thread,
                &session,
                None,
                "browser control changed or page closed",
            )
            .map_err(bad)?
        }
        browser::ControlCommand::Take | browser::ControlCommand::Handback => {
            let epoch = state["epoch"]
                .as_u64()
                .ok_or((StatusCode::BAD_GATEWAY, "invalid browser controller".into()))?;
            s.db.invalidate_browser_approvals(
                &thread,
                &session,
                Some(epoch),
                "browser control changed or page closed",
            )
            .map_err(bad)?;
        }
        browser::ControlCommand::Snapshot | browser::ControlCommand::Scroll => {}
        browser::ControlCommand::Frame => {
            auth(&s.db, &h, &["operator"])?;
        }
    }
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(state),
    ))
}
async fn browser_scroll(
    State(s): State<Server>,
    h: HeaderMap,
    Param(worker): Param<String>,
    Json(request): Json<browser::ScrollRequest>,
) -> Api<impl IntoResponse> {
    let user = auth(&s.db, &h, &["operator"])?;
    let worker = s
        .find_worker(&worker)
        .ok_or((StatusCode::CONFLICT, "browser worker is offline".into()))?;
    let thread = request.thread.clone();
    let previous = request.epoch;
    let reply = browser::scroll(&worker, &user.id, request)
        .await
        .map_err(bad)?;
    if reply.epoch != previous {
        s.db.invalidate_browser_approvals(
            &thread,
            &reply.session,
            Some(u64::from(reply.epoch)),
            "browser viewport needs fresh review",
        )
        .map_err(bad)?;
    }
    auth(&s.db, &h, &["operator"])?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(reply),
    ))
}
async fn acp_new(
    State(s): State<Server>,
    h: HeaderMap,
    Json(scope): Json<AcpScope>,
) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        json!({"sessionId":s.db.acp_new(&user.id,&scope).map_err(bad)?}),
    ))
}

async fn acp_resume(
    State(s): State<Server>,
    h: HeaderMap,
    Param(id): Param<String>,
    Json(scope): Json<AcpScope>,
) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        json!({"through":s.db.acp_resume(&user.id,&id,&scope).map_err(bad)?}),
    ))
}

#[derive(Deserialize)]
struct AcpList {
    scope: AcpScope,
    cursor: Option<String>,
}
async fn acp_list(
    State(s): State<Server>,
    h: HeaderMap,
    Json(query): Json<AcpList>,
) -> Api<Json<Value>> {
    let user = auth(&s.db, &h, &["operator"])?;
    Ok(Json(
        s.db.acp_list(&user.id, &query.scope, query.cursor.as_deref())
            .map_err(bad)?,
    ))
}

async fn reconcile(
    State(s): State<Server>,
    h: HeaderMap,
    Param(run): Param<String>,
) -> Api<Json<Value>> {
    auth(&s.db, &h, &["operator"])?;
    let phase = s.db.state(&run).map_err(bad)?;
    if phase != "failed" {
        return Err((
            StatusCode::CONFLICT,
            "reconciliation requires a failed run".into(),
        ));
    }
    let effects = s.db.effects(&run).map_err(bad)?;
    let mut results = Vec::with_capacity(effects.len());
    for effect in effects {
        let mut status = if effect.received {
            "confirmed"
        } else {
            "unknown"
        };
        if !effect.received {
            let worker = s
                .workers
                .lock()
                .unwrap()
                .get(&effect.worker)
                .cloned()
                .filter(|w| w.receipts);
            if let Some(worker) = worker
                && let Ok(result) = worker
                    .call(Op::Receipt {
                        operation: effect.operation.clone(),
                    })
                    .await
                && let Ok(receipts::Lookup::Applied { sha256 }) = serde_json::from_str(&result)
                && sha256 == effect.sha256
            {
                s.db.recover_effect(&run, &effect).map_err(bad)?;
                status = "confirmed";
            }
        }
        results.push(json!({"operation":effect.operation,"worker":effect.worker,
            "path":effect.path,"sha256":effect.sha256,"state":status}));
    }
    Ok(Json(json!({"run":run,"effects":results})))
}

#[derive(Deserialize)]
struct Subscription {
    thread: String,
    after: u64,
}
async fn control(
    State(s): State<Server>,
    h: HeaderMap,
    Query(q): Query<Subscription>,
    ws: WebSocketUpgrade,
) -> Api<Response> {
    let user = auth(&s.db, &h, READ)?;
    Ok(ws
        .max_message_size(4096)
        .on_upgrade(move |socket| stream(socket, s.db, user, q))
        .into_response())
}
async fn stream(mut socket: WebSocket, db: Db, user: Auth, mut q: Subscription) {
    let mut tick = tokio::time::interval(Duration::from_millis(150));
    let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if db.auth(&user.digest).is_err() { break }
                let Ok(events) = db.events(&q.thread, q.after) else { break };
                for event in events {
                    q.after = event.seq;
                    let Ok(text) = serde_json::to_string(&event) else { return };
                    let write = socket.send(Message::Text(text.into()));
                    if !matches!(tokio::time::timeout(Duration::from_secs(5), write).await, Ok(Ok(()))) {
                        return
                    }
                }
            },
            _ = heartbeat.tick() => {
                if socket.send(Message::Ping(Default::default())).await.is_err() { break }
            },
            m = socket.recv() => {
                if !matches!(m, Some(Ok(Message::Pong(_) | Message::Ping(_)))) { break }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}
#[derive(Deserialize)]
struct Grant {
    #[serde(default)]
    file_create: bool,
    edits: bool,
    #[serde(default)]
    receipts: bool,
    #[serde(default)]
    git: bool,
    #[serde(default)]
    check: bool,
    #[serde(default)]
    check_catalog: bool,
    #[serde(default)]
    checkpoints: bool,
    #[serde(default)]
    project_instructions: bool,
    #[serde(default)]
    search: bool,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    preview_click: bool,
    #[serde(default)]
    public_browser: bool,
    #[serde(default)]
    browser_sessions: bool,
    #[serde(default)]
    browser_links: bool,
    #[serde(default)]
    browser_frames: bool,
    #[serde(default)]
    browser_scroll: bool,
    #[serde(default)]
    browser_row_click: bool,
    #[serde(default)]
    browser_search_fill: bool,
    #[serde(default)]
    worktrees: bool,
    #[serde(default)]
    worktree_merge: bool,
    #[serde(default)]
    branch_integration: bool,
    #[serde(default)]
    delegation_parent: bool,
    #[serde(default)]
    delegation_discovery: bool,
    workspace: Option<String>,
    linked_checkout: Option<String>,
}
async fn worker(
    State(s): State<Server>,
    h: HeaderMap,
    Query(q): Query<Grant>,
    ws: WebSocketUpgrade,
) -> Api<Response> {
    let user = auth(&s.db, &h, &["worker"])?;
    Ok(ws
        .max_message_size(256 * 1024)
        .on_upgrade(move |socket| work(socket, s, user, q))
        .into_response())
}
async fn work(mut socket: WebSocket, s: Server, user: Auth, grant: Grant) {
    let (tx, mut rx) = mpsc::channel(4);
    let device = user.id;
    {
        let mut workers = s.workers.lock().unwrap();
        if workers.contains_key(&device) {
            return;
        }
        workers.insert(
            device.clone(),
            Worker {
                device: device.clone(),
                tx,
                edits: grant.edits,
                file_create: grant.edits && grant.file_create,
                receipts: grant.receipts,
                git: grant.git,
                check: grant.check,
                check_catalog: grant.check && grant.check_catalog,
                checkpoints: grant.checkpoints,
                project_instructions: grant.project_instructions,
                search: grant.search,
                preview: grant.preview,
                preview_click: grant.preview && grant.preview_click,
                public_browser: grant.public_browser,
                browser_sessions: grant.public_browser && grant.browser_sessions,
                browser_links: grant.public_browser
                    && grant.browser_sessions
                    && grant.browser_links,
                browser_frames: grant.public_browser
                    && grant.browser_sessions
                    && grant.browser_frames,
                browser_scroll: grant.public_browser
                    && grant.browser_sessions
                    && grant.browser_frames
                    && grant.browser_scroll,
                browser_row_click: grant.browser_row_click
                    && ((grant.preview && grant.preview_click)
                        || (grant.public_browser && grant.browser_sessions)),
                browser_search_fill: grant.public_browser
                    && grant.browser_sessions
                    && grant.browser_search_fill,
                worktrees: grant.worktrees,
                worktree_merge: grant.worktrees && grant.worktree_merge,
                branch_integration: grant.worktrees && grant.edits && grant.branch_integration,
                delegation_parent: grant.worktrees && grant.delegation_parent,
                delegation_discovery: grant.worktrees
                    && grant.delegation_parent
                    && grant.delegation_discovery,
                workspace: grant.workspace,
                linked_checkout: grant.linked_checkout.filter(|_| grant.git),
            },
        );
    }
    struct Pending {
        id: String,
        reply: oneshot::Sender<Reply>,
        cancellable: bool,
    }
    let mut pending: Option<Pending> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut ping = tokio::time::interval(Duration::from_secs(10));
    let mut seen = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if s.db.auth(&user.digest).is_err() || seen.elapsed() > Duration::from_secs(35) {
                    break
                }
                if let Some(job)=&mut pending && job.cancellable && job.reply.is_closed() {
                    job.cancellable=false;
                    let cancel=Message::Text(json!({"cancel":job.id}).to_string().into());
                    if !matches!(tokio::time::timeout(Duration::from_secs(5),socket.send(cancel)).await,Ok(Ok(()))) {
                        break
                    }
                }
            },
            _ = ping.tick() => {
                if socket.send(Message::Ping(Default::default())).await.is_err() { break }
            },
            Some((job, reply)) = rx.recv(), if pending.is_none() => {
                if reply.is_closed() { continue }
                if s.db.auth(&user.digest).is_err() { break }
                let Ok(text) = serde_json::to_string(&job) else { break };
                let write = socket.send(Message::Text(text.into()));
                if !matches!(tokio::time::timeout(Duration::from_secs(5), write).await, Ok(Ok(()))) {
                    break
                }
                pending = Some(Pending {
                    id:job.id,
                    reply,
                    cancellable:matches!(job.op,Op::CheckRun{..}|Op::Preview|Op::PreviewClick{..}|Op::Navigate{..}|Op::BrowserOpen{..}|Op::BrowserSession{..})
                        && !matches!(job.op, Op::BrowserSession {command:browser::SessionCommand::FollowLink{..}|browser::SessionCommand::Scroll{..}|browser::SessionCommand::FillSearch{..},..}),
                });
            },
            msg = socket.recv() => {
                seen = tokio::time::Instant::now();
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        let (Ok(reply), Some(job)) =
                            (serde_json::from_str::<Reply>(&text), pending.take()) else { break };
                        if job.id != reply.id || s.db.auth(&user.digest).is_err() { break }
                        let _ = job.reply.send(reply);
                    },
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => (),
                    _ => break,
                }
            }
        }
    }
    s.workers.lock().unwrap().remove(&device);
    let _ = socket.send(Message::Close(None)).await;
}
