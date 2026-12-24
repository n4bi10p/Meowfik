use super::*;
use navigation::{Page, PageObservation};
use std::collections::HashSet;
use tokio::time::Instant;

const IDLE: Duration = Duration::from_secs(300);
const LIFETIME: Duration = Duration::from_secs(900);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ControlCommand {
    Snapshot,
    Frame,
    Scroll,
    Take,
    Handback,
    Close,
}

impl ControlCommand {
    pub fn from_text(verb: &str) -> Option<Self> {
        match verb {
            "snapshot" => Some(Self::Snapshot),
            "frame" => Some(Self::Frame),
            "take" => Some(Self::Take),
            "handback" => Some(Self::Handback),
            "close" => Some(Self::Close),
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub thread: String,
    pub session: String,
    pub action: ControlCommand,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    session: String,
    epoch: u32,
    action: Click,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinkInput {
    session: String,
    epoch: u32,
    action: Link,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    session: String,
    epoch: u32,
    action: SearchFill,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionCommand {
    Control {
        action: ControlCommand,
    },
    AdvisorSnapshot,
    CheckClick {
        epoch: u32,
        action: Click,
        agent: bool,
    },
    Click {
        epoch: u32,
        action: Click,
        agent: bool,
    },
    CheckSearch {
        epoch: u32,
        action: SearchFill,
        agent: bool,
    },
    FillSearch {
        epoch: u32,
        action: SearchFill,
        agent: bool,
    },
    CheckLink {
        epoch: u32,
        action: Link,
        agent: bool,
    },
    FollowLink {
        epoch: u32,
        action: Link,
        agent: bool,
    },
    Scroll {
        epoch: u32,
        sequence: u32,
        direction: Direction,
    },
}

#[derive(Deserialize, Serialize)]
pub struct State {
    session: String,
    source: String,
    epoch: u32,
    controller: String,
    observation: PageObservation,
}

impl State {
    pub fn display(&self) -> String {
        format!(
            "Browser {} · {} control · epoch {}\n{}\nSnapshot {}\n{}",
            self.session,
            self.controller,
            self.epoch,
            self.source,
            self.observation.snapshot,
            clean(&self.observation.text)
        )
    }
}

pub struct LiveSession {
    pub id: String,
    thread: String,
    source: String,
    page: Page,
    owner: Option<String>,
    epoch: u32,
    started: Instant,
    active_at: Instant,
    attempted: HashSet<String>,
    documents: u32,
    frames: u32,
    last_frame: Option<Instant>,
    anchor: Option<FrameAnchor>,
}

struct FrameAnchor {
    sequence: u32,
    epoch: u32,
    captured: Instant,
    y: u32,
}

impl LiveSession {
    pub async fn open(browser: &Browser, url: &str, thread: &str) -> Result<(Self, String)> {
        let (page, observation) = browser.retained_page(url).await?;
        Self::attach(page, observation, url, thread)
    }

    pub(super) fn attach(
        page: Page,
        observation: PageObservation,
        url: &str,
        thread: &str,
    ) -> Result<(Self, String)> {
        let now = Instant::now();
        let session = Self {
            id: uuid(),
            thread: thread.into(),
            source: url.into(),
            page,
            owner: None,
            epoch: 1,
            started: now,
            active_at: now,
            attempted: HashSet::new(),
            documents: 1,
            frames: 0,
            last_frame: None,
            anchor: None,
        };
        let reply = session.state(observation)?;
        Ok((session, reply))
    }

    pub fn expires(&self) -> Instant {
        (self.active_at + IDLE).min(self.started + LIFETIME)
    }

    pub fn expired(&self) -> bool {
        self.page.is_closed() || Instant::now() >= self.expires()
    }

    pub fn in_scope(&self, session: &str, thread: &str) -> bool {
        self.id == session && self.thread == thread && !self.expired()
    }

    fn operator_access(&self, device: &str) -> Result<()> {
        ensure!(
            self.owner.as_deref().is_none_or(|owner| owner == device),
            "browser control is held by another operator"
        );
        Ok(())
    }

    fn check_controller(&self, device: &str, epoch: u32, agent: bool) -> Result<()> {
        ensure!(
            self.epoch == epoch,
            "browser controller changed; review a fresh snapshot"
        );
        if agent {
            ensure!(self.owner.is_none(), "browser is under operator control");
        } else {
            ensure!(
                self.owner.as_deref() == Some(device),
                "take browser control before sending operator input"
            );
        }
        Ok(())
    }

    fn state(&self, observation: PageObservation) -> Result<String> {
        Ok(serde_json::to_string(&State {
            session: self.id.clone(),
            source: self.source.clone(),
            epoch: self.epoch,
            controller: self.controller().into(),
            observation,
        })?)
    }

    fn controller(&self) -> &'static str {
        if self.owner.is_some() {
            "operator"
        } else {
            "agent"
        }
    }

    fn reserve_viewport(&mut self, interval: Duration) -> Result<()> {
        ensure!(
            self.last_frame
                .is_none_or(|time| time.elapsed() >= interval),
            "browser viewport captured recently; refresh in a moment"
        );
        self.last_frame = Some(Instant::now());
        self.anchor = None;
        Ok(())
    }

    fn finish_viewport(&mut self, observation: PageObservation) -> Result<Option<Viewport>> {
        let Some(capture) = observation.frame else {
            return Ok(None);
        };
        let sequence = self
            .frames
            .checked_add(1)
            .context("browser viewport sequence exhausted")?;
        let frame = Viewport::from_capture(
            capture,
            &self.id,
            &self.source,
            self.epoch,
            self.controller(),
            sequence,
        )?;
        self.frames = sequence;
        self.anchor = observation.scroll_y.map(|y| FrameAnchor {
            sequence,
            epoch: self.epoch,
            captured: Instant::now(),
            y,
        });
        Ok(Some(frame))
    }

    async fn viewport(&mut self) -> Result<String> {
        self.reserve_viewport(Duration::from_millis(500))?;
        let observation = self.page.frame().await?;
        let frame = self
            .finish_viewport(observation)?
            .context("Chromium could not capture a bounded browser viewport")?;
        self.active_at = Instant::now();
        Ok(serde_json::to_string(&frame)?)
    }

    async fn scroll(
        &mut self,
        device: &str,
        epoch: u32,
        sequence: u32,
        direction: Direction,
    ) -> Result<String> {
        self.check_controller(device, epoch, false)?;
        let y = self
            .anchor
            .as_ref()
            .filter(|anchor| {
                anchor.epoch == epoch
                    && anchor.sequence == sequence
                    && anchor.captured.elapsed() <= Duration::from_secs(60)
            })
            .context("capture a fresh viewport before scrolling")?
            .y;
        self.reserve_viewport(Duration::from_millis(250))?;
        let mut observation = self.page.scroll(y, direction).await?;
        let movement = observation
            .movement
            .take()
            .context("missing browser scroll evidence")?;
        movement.check(direction)?;
        if movement.changes_epoch() {
            self.epoch = self
                .epoch
                .checked_add(1)
                .context("browser epoch exhausted")?;
        }
        let viewport = self.finish_viewport(observation)?;
        self.active_at = Instant::now();
        Ok(serde_json::to_string(&ScrollReply {
            session: self.id.clone(),
            epoch: self.epoch,
            sequence,
            movement,
            viewport,
        })?)
    }

    fn link_destination(&self, action: &Link) -> Result<reqwest::Url> {
        ensure!(
            self.documents < navigation::DOCUMENT_LIMIT,
            "retained page document limit reached; open a new browser session"
        );
        let destination = action.target()?;
        let source = reqwest::Url::parse(&self.source)?;
        ensure!(
            destination.origin() == source.origin() && destination != source,
            "select a link to a different document on the retained page's origin"
        );
        Ok(destination)
    }

    pub async fn command(
        &mut self,
        device: &str,
        operation: &str,
        command: SessionCommand,
    ) -> Result<String> {
        let observation = match command {
            SessionCommand::Scroll {
                epoch,
                sequence,
                direction,
            } => return self.scroll(device, epoch, sequence, direction).await,
            SessionCommand::Control { action } => {
                self.operator_access(device)?;
                ensure!(
                    !matches!(action, ControlCommand::Scroll),
                    "use a scroll request with a controller epoch and frame sequence"
                );
                if matches!(action, ControlCommand::Frame) {
                    return self.viewport().await;
                }
                let observation = self.page.observe(None).await?;
                match action {
                    ControlCommand::Take if self.owner.is_none() => {
                        self.owner = Some(device.to_owned());
                        self.epoch += 1;
                        self.anchor = None;
                    }
                    ControlCommand::Handback if self.owner.is_some() => {
                        self.owner = None;
                        self.epoch += 1;
                        self.anchor = None;
                    }
                    ControlCommand::Close => bail!("use the browser close operation"),
                    _ => {}
                }
                observation
            }
            SessionCommand::AdvisorSnapshot => {
                ensure!(self.owner.is_none(), "browser is under operator control");
                self.page.observe(None).await?
            }
            SessionCommand::CheckClick {
                epoch,
                action,
                agent,
            } => {
                self.check_controller(device, epoch, agent)?;
                action.validate()?;
                let snapshot = action.snapshot.clone();
                let scoped = action.row.is_some();
                let observation = if scoped {
                    self.page.check_click(action).await?
                } else {
                    self.page.observe(None).await?
                };
                ensure!(
                    observation.snapshot == snapshot && observation.outcome != Outcome::Stale,
                    "browser page changed; review a fresh snapshot"
                );
                if scoped {
                    ensure!(
                        observation.outcome != Outcome::AlreadyVisible,
                        "expected browser heading was already visible before input"
                    );
                    ensure!(
                        observation.outcome == Outcome::Snapshot,
                        "browser row or button is missing, ambiguous or unavailable"
                    );
                }
                observation
            }
            SessionCommand::Click {
                epoch,
                action,
                agent,
            } => {
                self.check_controller(device, epoch, agent)?;
                action.validate()?;
                ensure!(
                    self.attempted.len() < 64 && self.attempted.insert(operation.into()),
                    "browser input already dispatched or page input limit reached"
                );
                self.anchor = None;
                self.page.observe(Some(action)).await?
            }
            SessionCommand::CheckSearch {
                epoch,
                action,
                agent,
            } => {
                self.check_controller(device, epoch, agent)?;
                action.validate()?;
                let snapshot = action.snapshot.clone();
                let observation = self.page.check_search(action).await?;
                ensure!(
                    observation.snapshot == snapshot && observation.outcome != Outcome::Stale,
                    "browser page changed; review a fresh snapshot"
                );
                ensure!(
                    observation.outcome != Outcome::AlreadyVisible,
                    "expected search results were already visible before input"
                );
                ensure!(
                    observation.outcome == Outcome::Snapshot,
                    "use a unique editable public search field and a new value"
                );
                observation
            }
            SessionCommand::FillSearch {
                epoch,
                action,
                agent,
            } => {
                self.check_controller(device, epoch, agent)?;
                action.validate()?;
                ensure!(
                    self.attempted.len() < 64 && self.attempted.insert(operation.into()),
                    "browser input already dispatched or page input limit reached"
                );
                self.anchor = None;
                self.page.fill_search(action).await?
            }
            SessionCommand::CheckLink {
                epoch,
                action,
                agent,
            } => {
                self.check_controller(device, epoch, agent)?;
                self.link_destination(&action)?;
                self.page.check_link(action).await?
            }
            SessionCommand::FollowLink {
                epoch,
                action,
                agent,
            } => {
                self.check_controller(device, epoch, agent)?;
                let destination = self.link_destination(&action)?;
                ensure!(
                    self.attempted.len() < 64 && self.attempted.insert(operation.into()),
                    "browser input already dispatched or page input limit reached"
                );
                self.anchor = None;
                let observation = self.page.follow_link(action).await?;
                if observation.outcome == Outcome::Verified {
                    self.source = destination.to_string();
                    self.epoch += 1;
                    self.documents += 1;
                }
                observation
            }
        };
        self.active_at = Instant::now();
        self.state(observation)
    }
}

fn session_op(thread: &str, device: &str, session: &str, command: SessionCommand) -> Result<Op> {
    ensure!(
        valid(thread) && uuid::Uuid::parse_str(session).is_ok(),
        "invalid browser thread or session ID"
    );
    Ok(Op::BrowserSession {
        thread: thread.into(),
        device: device.into(),
        session: session.into(),
        command,
    })
}

pub async fn control(worker: &gateway::Worker, device: &str, request: Control) -> Result<Value> {
    ensure!(
        worker.browser_sessions,
        "retained browser sessions are unavailable on the selected worker"
    );
    ensure!(
        !matches!(request.action, ControlCommand::Scroll),
        "use the browser scroll endpoint for frame-bound input"
    );
    let frame = matches!(request.action, ControlCommand::Frame);
    ensure!(
        !frame || worker.browser_frames,
        "viewport capture is unavailable on the selected worker"
    );
    let raw = worker
        .call(session_op(
            &request.thread,
            device,
            &request.session,
            SessionCommand::Control {
                action: request.action,
            },
        )?)
        .await?;
    if frame {
        ensure!(
            raw.len() <= frame::MAX_WIRE_BYTES as usize,
            "oversized browser viewport response"
        );
        let viewport: Viewport = serde_json::from_str(&raw)?;
        viewport.check(&request.session)?;
        return Ok(serde_json::to_value(viewport)?);
    }
    Ok(serde_json::from_str(&raw)?)
}

pub async fn scroll(
    worker: &gateway::Worker,
    device: &str,
    request: ScrollRequest,
) -> Result<ScrollReply> {
    request.check()?;
    ensure!(
        worker.browser_scroll,
        "viewport scrolling is unavailable on the selected worker"
    );
    let op = session_op(
        &request.thread,
        device,
        &request.session,
        SessionCommand::Scroll {
            epoch: request.epoch,
            sequence: request.sequence,
            direction: request.direction,
        },
    )?;
    let raw = worker.call(op).await?;
    ensure!(
        raw.len() <= frame::MAX_WIRE_BYTES as usize,
        "oversized browser scroll reply"
    );
    let reply: ScrollReply = serde_json::from_str(&raw)?;
    reply.check(&request)?;
    Ok(reply)
}

pub async fn advisor_snapshot(
    db: &Db,
    run: &str,
    worker: &gateway::Worker,
    session: &str,
) -> Result<String> {
    ensure!(
        worker.browser_sessions,
        "retained browser sessions are unavailable on the selected worker"
    );
    let (device, thread) = db.browser_actor(run)?;
    let raw = worker
        .call(session_op(
            &thread,
            &device,
            session,
            SessionCommand::AdvisorSnapshot,
        )?)
        .await?;
    let state: State = serde_json::from_str(&raw)?;
    Ok(state.display())
}

pub async fn open_session(
    db: &Db,
    run: &str,
    worker: &gateway::Worker,
    request: Open,
) -> Result<String> {
    ensure!(
        worker.browser_sessions,
        "retained browser sessions are unavailable on the selected worker"
    );
    let (_, thread) = db.browser_actor(run)?;
    let url = navigation::review_destination(worker, &request.url).await?;
    db.request(run, json!({"worker":worker.device,"path":url.as_str(),"diff":format!(
        "Keep {} open in isolated Chromium.\nAllow bounded same-origin GET resources, without cookies or credentials.", url
    )}))?;
    let operation = navigation::claim(db, run).await?;
    let raw = worker
        .call_named(
            operation.clone(),
            Op::BrowserOpen {
                url: url.to_string(),
                thread,
            },
        )
        .await?;
    let state: State = serde_json::from_str(&raw).context("invalid retained browser response")?;
    ensure!(
        state.source == url.as_str(),
        "browser opened a different document"
    );
    db.applied(run, json!({"operation":operation,"tool":"browser_session_open","session":state.session,"source":state.source,
        "worker":worker.device,"result_sha256":hash(&raw)}))?;
    Ok(state.display())
}

pub async fn click_page(
    db: &Db,
    run: &str,
    worker: &gateway::Worker,
    input: Input,
    agent: bool,
) -> Result<String> {
    ensure!(
        worker.browser_sessions,
        "retained browser sessions are unavailable on the selected worker"
    );
    input.action.check_worker(worker)?;
    let (device, thread) = db.browser_actor(run)?;
    let check = SessionCommand::CheckClick {
        epoch: input.epoch,
        action: input.action.clone(),
        agent,
    };
    let raw = worker
        .call(session_op(&thread, &device, &input.session, check)?)
        .await?;
    let state: State = serde_json::from_str(&raw)?;
    ensure!(
        state.session == input.session
            && state.epoch == input.epoch
            && state.observation.snapshot == input.action.snapshot
            && state.observation.outcome == Outcome::Snapshot,
        "browser click preflight did not match the proposed action"
    );
    let review = format!(
        "Click {} once on {}.\nVerify a newly visible heading {:?}.\nBrowser {} · epoch {}\nSnapshot {}",
        input.action.target_description(),
        state.source,
        input.action.heading,
        input.session,
        input.epoch,
        input.action.snapshot
    );
    db.request(run, json!({"worker":worker.device,"path":state.source,"diff":review,"browser_session":input.session,"browser_epoch":input.epoch,"browser_agent":agent}))?;
    let operation = navigation::claim(db, run).await?;
    let command = SessionCommand::Click {
        epoch: input.epoch,
        action: input.action,
        agent,
    };
    let raw = worker
        .call_named(
            operation.clone(),
            session_op(&thread, &device, &input.session, command)?,
        )
        .await?;
    let state: State = serde_json::from_str(&raw)?;
    db.applied(run, json!({"operation":operation,"tool":"browser_click","session":input.session,
        "worker":worker.device,"outcome":state.observation.outcome,"source":state.source,"result_sha256":hash(&raw)}))?;
    match state.observation.outcome {
        Outcome::Verified => Ok(format!("Click verified\n{}", state.display())),
        Outcome::Stale => bail!("browser page changed before input; inspect a fresh snapshot"),
        Outcome::AlreadyVisible => {
            bail!("expected browser heading was already visible before input")
        }
        Outcome::NotActionable => bail!("browser button is missing, ambiguous or unavailable"),
        Outcome::Unmet => bail!("click delivered; the expected browser heading was not verified"),
        Outcome::Unknown => bail!("browser click outcome unknown; inspect the retained page"),
        Outcome::Snapshot => bail!("browser returned an observation without an input outcome"),
    }
}

pub async fn fill_search(
    db: &Db,
    run: &str,
    worker: &gateway::Worker,
    input: SearchInput,
    agent: bool,
) -> Result<String> {
    ensure!(
        worker.browser_search_fill,
        "reviewed search entry is unavailable on the selected worker"
    );
    input.action.validate()?;
    let (device, thread) = db.browser_actor(run)?;
    let check = SessionCommand::CheckSearch {
        epoch: input.epoch,
        action: input.action.clone(),
        agent,
    };
    let raw = worker
        .call(session_op(&thread, &device, &input.session, check)?)
        .await?;
    let before: State = serde_json::from_str(&raw)?;
    let controller = if agent { "agent" } else { "operator" };
    ensure!(
        before.session == input.session
            && before.epoch == input.epoch
            && before.controller == controller
            && before.observation.snapshot == input.action.snapshot
            && before.observation.outcome == Outcome::Snapshot,
        "browser search preflight did not match the proposed action"
    );
    let source = web_fetch::parse(&before.source)?;
    let review = format!(
        "Set public search field {:?} on {source} to {:?}.\nDeliver one input event. The page may load same-origin results.\nVerify a newly visible heading {:?}.\nBrowser {} · epoch {}\nSnapshot {}",
        input.action.field,
        input.action.value,
        input.action.heading,
        input.session,
        input.epoch,
        input.action.snapshot,
    );
    db.request(
        run,
        json!({"worker":worker.device,"path":source.as_str(),"diff":review,
        "browser_session":input.session,"browser_epoch":input.epoch,"browser_agent":agent}),
    )?;
    let operation = loop {
        if let Some(operation) = db.claim(run, store::Claim::External)? {
            break operation;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let command = SessionCommand::FillSearch {
        epoch: input.epoch,
        action: input.action,
        agent,
    };
    let raw = worker
        .call_named(
            operation.clone(),
            session_op(&thread, &device, &input.session, command)?,
        )
        .await?;
    let state: State = serde_json::from_str(&raw)?;
    ensure!(
        state.session == input.session
            && state.epoch == input.epoch
            && state.source == before.source
            && state.controller == controller
            && state.observation.outcome != Outcome::Snapshot
            && (state.observation.outcome != Outcome::Verified
                || state.observation.snapshot != before.observation.snapshot),
        "browser search result did not match the reviewed interaction"
    );
    db.applied(run, json!({"operation":operation,"tool":"browser_search_fill","session":input.session,
        "worker":worker.device,"outcome":state.observation.outcome,"source":state.source,"result_sha256":hash(&raw)}))?;
    match state.observation.outcome {
        Outcome::Verified => Ok(format!(
            "Search input and results verified\n{}",
            state.display()
        )),
        Outcome::Stale => bail!("browser page changed before input; inspect a fresh snapshot"),
        Outcome::AlreadyVisible => {
            bail!("expected search results were already visible before input")
        }
        Outcome::NotActionable => {
            bail!("the search field is missing, unchanged, ambiguous or unavailable")
        }
        Outcome::Unmet => bail!(
            "search input was delivered; the field value and result heading could not both be verified"
        ),
        Outcome::Unknown => bail!("search input outcome unknown; inspect the retained page"),
        Outcome::Snapshot => unreachable!("checked above"),
    }
}

pub async fn follow_link(
    db: &Db,
    run: &str,
    worker: &gateway::Worker,
    input: LinkInput,
    agent: bool,
) -> Result<String> {
    ensure!(
        worker.browser_links,
        "reviewed links are unavailable on the selected browser worker"
    );
    let destination = input.action.target()?;
    web_fetch::parse(destination.as_str())?;
    let (device, thread) = db.browser_actor(run)?;
    let check = SessionCommand::CheckLink {
        epoch: input.epoch,
        action: input.action.clone(),
        agent,
    };
    let raw = worker
        .call(session_op(&thread, &device, &input.session, check)?)
        .await?;
    let before: State = serde_json::from_str(&raw)?;
    let source = web_fetch::parse(&before.source)?;
    ensure!(
        before.epoch == input.epoch
            && before.session == input.session
            && source.origin() == destination.origin()
            && source != destination,
        "browser link is outside the current approved page"
    );
    ensure!(
        before.observation.outcome == Outcome::Verified
            && before.observation.snapshot == input.action.snapshot,
        "browser link changed, is ambiguous, or no longer matches the current snapshot"
    );
    let review = format!(
        "Follow link {:?} from {source}.\nLoad {destination} with a public GET.\nBrowser {} · epoch {}\nSnapshot {}",
        input.action.link, input.session, input.epoch, input.action.snapshot,
    );
    db.request(
        run,
        json!({"worker":worker.device,"path":destination.as_str(),"diff":review,
        "browser_session":input.session,"browser_epoch":input.epoch,"browser_agent":agent}),
    )?;
    let operation = loop {
        if let Some(operation) = db.claim(run, store::Claim::External)? {
            break operation;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let command = SessionCommand::FollowLink {
        epoch: input.epoch,
        action: input.action,
        agent,
    };
    let raw = worker
        .call_named(
            operation.clone(),
            session_op(&thread, &device, &input.session, command)?,
        )
        .await?;
    let state: State = serde_json::from_str(&raw)?;
    let verified = state.observation.outcome == Outcome::Verified
        && state.session == input.session
        && input.epoch.checked_add(1) == Some(state.epoch)
        && state.source == destination.as_str()
        && state.observation.snapshot != before.observation.snapshot;
    db.applied(run, json!({"operation":operation,"tool":"browser_follow_link","session":input.session,
        "worker":worker.device,"verified":verified,"source":state.source,"result_sha256":hash(&raw)}))?;
    ensure!(
        verified,
        "browser link navigation was blocked or could not be verified; inspect the current page"
    );
    Ok(format!("Link navigation verified\n{}", state.display()))
}
