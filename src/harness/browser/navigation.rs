use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use std::collections::BTreeMap;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::{mpsc, oneshot},
};

const SCRIPT: &str = concat!(
    include_str!("../../../browser/evidence.cjs"),
    include_str!("../../../browser/navigate.cjs")
);
const REQUEST_LIMIT: u32 = 48;
pub(super) const DOCUMENT_LIMIT: u32 = 8;
const RESOURCE_LIMIT: usize = 1024 * 1024;
const TOTAL_LIMIT: usize = 4 * RESOURCE_LIMIT;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub url: String,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    url: String,
    rendered_at: u64,
    snapshot: String,
    resources: u32,
}

pub async fn open_page(
    db: &Db,
    run: &str,
    worker: &gateway::Worker,
    request: Open,
) -> Result<String> {
    ensure!(
        worker.public_browser,
        "public navigation is disabled on the selected worker"
    );
    let url = review_destination(worker, &request.url).await?;
    db.request(run, json!({"worker":worker.device,"path":url.as_str(),"diff":format!(
        "Open {} in isolated Chromium.\nAllow bounded same-origin GET resources, without cookies or credentials.", url
    )}))?;
    let operation = claim(db, run).await?;
    let raw = worker
        .call_named(
            operation.clone(),
            Op::Navigate {
                url: url.to_string(),
            },
        )
        .await?;
    let snapshot: Snapshot = serde_json::from_str(&raw).context("invalid browser snapshot")?;
    ensure!(
        snapshot.url == url.as_str()
            && snapshot.snapshot.len() <= 8192
            && snapshot.resources <= REQUEST_LIMIT,
        "browser snapshot does not match approved navigation"
    );
    db.applied(
        run,
        json!({"operation":operation,"tool":"browser_open","source":url.as_str(),
        "worker":worker.device,"resources":snapshot.resources,"result_sha256":hash(&raw)}),
    )?;
    Ok(format!(
        "Rendered {} · accessibility snapshot\n{}",
        snapshot.url,
        clean(&snapshot.snapshot)
    ))
}

pub(super) async fn review_destination(
    worker: &gateway::Worker,
    raw: &str,
) -> Result<reqwest::Url> {
    let url = web_fetch::parse(raw)?;
    let registered = worker
        .call(Op::NavigateInspect {
            url: url.to_string(),
        })
        .await?;
    ensure!(
        registered == url.as_str(),
        "worker navigation destination changed"
    );
    Ok(url)
}

pub(super) async fn claim(db: &Db, run: &str) -> Result<String> {
    loop {
        if let Some(operation) = db.claim(run, store::Claim::Interruptible)? {
            return Ok(operation);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: u32,
    url: String,
    kind: String,
    method: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Message {
    Resource { request: Request },
    Navigation { navigation: String },
    Observation { observation: PageObservation },
}

#[derive(Serialize, Deserialize)]
pub(super) struct PageObservation {
    pub snapshot: String,
    pub text: String,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default)]
    pub resources: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<frame::Capture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_y: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movement: Option<scroll::Movement>,
}

type Reply = oneshot::Sender<Result<PageObservation>>;

#[derive(Serialize)]
#[serde(tag = "method", rename_all = "snake_case")]
enum PageInput {
    Snapshot,
    Frame,
    Scroll { before: u32, direction: Direction },
    Click { action: Click },
    CheckLink { action: Link },
    FollowLink { action: Link },
}

struct Input {
    command: PageInput,
    reply: Reply,
}

pub(super) struct Page {
    input: mpsc::Sender<Input>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Page {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Page {
    pub async fn frame(&self) -> Result<PageObservation> {
        self.command(PageInput::Frame).await
    }

    pub async fn scroll(&self, before: u32, direction: Direction) -> Result<PageObservation> {
        match self.command(PageInput::Scroll { before, direction }).await {
            Ok(observation) => Ok(observation),
            Err(error) => {
                self.task.abort();
                Err(error.context("scroll outcome unknown; reopen the retained page"))
            }
        }
    }

    pub async fn observe(&self, action: Option<Click>) -> Result<PageObservation> {
        self.command(action.map_or(PageInput::Snapshot, |action| PageInput::Click { action }))
            .await
    }

    pub async fn check_link(&self, action: Link) -> Result<PageObservation> {
        self.command(PageInput::CheckLink { action }).await
    }

    pub async fn follow_link(&self, action: Link) -> Result<PageObservation> {
        match self.command(PageInput::FollowLink { action }).await {
            Ok(observation) => Ok(observation),
            Err(error) => {
                self.task.abort();
                Err(error.context("could not confirm link navigation; reopen the retained page"))
            }
        }
    }

    async fn command(&self, command: PageInput) -> Result<PageObservation> {
        let (reply, received) = oneshot::channel();
        self.input
            .try_send(Input { command, reply })
            .map_err(|_| anyhow::anyhow!("browser page is offline or busy"))?;
        tokio::time::timeout(Duration::from_secs(7), received)
            .await
            .context("browser input deadline exceeded")?
            .context("browser page disconnected")?
    }

    pub fn is_closed(&self) -> bool {
        self.input.is_closed()
    }
}

#[derive(Serialize)]
struct Resource {
    headers: BTreeMap<&'static str, String>,
    bytes: String,
}

pub(super) struct Site {
    url: reqwest::Url,
    client: reqwest::Client,
    document: bool,
    document_requested: bool,
    documents: u32,
    requests: u32,
    bytes_left: usize,
    served: u32,
}

impl Site {
    pub(super) fn new(url: reqwest::Url, client: reqwest::Client) -> Self {
        Self {
            url,
            client,
            document: false,
            document_requested: false,
            documents: 1,
            requests: 0,
            bytes_left: TOTAL_LIMIT,
            served: 0,
        }
    }

    fn advance(&mut self, destination: &str) -> Result<()> {
        let url = reqwest::Url::parse(destination)?;
        ensure!(
            self.document
                && self.documents < DOCUMENT_LIMIT
                && url.origin() == self.url.origin()
                && url != self.url
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none(),
            "browser link must lead to a different same-origin document within the session limit"
        );
        self.url = url;
        self.document = false;
        self.document_requested = false;
        self.documents += 1;
        self.requests = 0;
        self.bytes_left = TOTAL_LIMIT;
        self.served = 0;
        Ok(())
    }

    fn validate(&self, request: &Request) -> Option<reqwest::Url> {
        if request.method != "GET"
            || request.url.len() > 2048
            || request
                .url
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        let url = reqwest::Url::parse(&request.url).ok()?;
        if url.scheme() != self.url.scheme()
            || url.origin() != self.url.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        match request.kind.as_str() {
            "document" if !self.document && !self.document_requested && url == self.url => {
                Some(url)
            }
            "script" | "stylesheet" | "image" | "font" | "xhr" | "fetch" if self.document => {
                Some(url)
            }
            _ => None,
        }
    }

    async fn resource(&mut self, request: &Request) -> Option<Resource> {
        if self.requests >= REQUEST_LIMIT {
            return None;
        }
        self.requests += 1;
        let url = self.validate(request)?;
        let max = self.bytes_left.min(RESOURCE_LIMIT);
        if max == 0 {
            return None;
        }
        let is_document = request.kind == "document";
        self.document_requested |= is_document;
        let mut response = self
            .client
            .get(url)
            .header(ACCEPT_ENCODING, "identity")
            .header("User-Agent", concat!("Meowfik/", env!("CARGO_PKG_VERSION")))
            .send()
            .await
            .ok()?;
        if !response.status().is_success()
            || response.content_length().is_some_and(|n| n > max as u64)
            || response
                .headers()
                .get(CONTENT_ENCODING)
                .is_some_and(|v| v != "identity")
        {
            return None;
        }
        let mime = response
            .headers()
            .get(CONTENT_TYPE)?
            .to_str()
            .ok()?
            .to_owned();
        if is_document
            && !mime
                .split(';')
                .next()?
                .trim()
                .eq_ignore_ascii_case("text/html")
        {
            return None;
        }
        let mut headers = BTreeMap::from([("content-type", mime)]);
        let csp = response
            .headers()
            .get_all(CONTENT_SECURITY_POLICY)
            .iter()
            .filter_map(|header| header.to_str().ok())
            .collect::<Vec<_>>()
            .join(", ");
        if !csp.is_empty() {
            headers.insert("content-security-policy", csp);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            self.bytes_left = self.bytes_left.saturating_sub(chunk.len());
            if body.len() + chunk.len() > max {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        self.served += 1;
        self.document |= is_document;
        Some(Resource {
            headers,
            bytes: STANDARD.encode(body),
        })
    }
}

impl Browser {
    pub fn inspect_navigation(&self, raw: &str) -> Result<String> {
        Ok(self.origins.validate(raw)?.to_string())
    }

    pub async fn navigate(&self, raw: &str) -> Result<String> {
        let url = self.origins.validate(raw)?;
        let client = web_fetch::pinned_client(&url, Duration::from_secs(4)).await?;
        let snapshot = self.navigate_site(Site::new(url, client)).await?;
        Ok(serde_json::to_string(&snapshot)?)
    }

    pub(super) async fn retained_page(&self, raw: &str) -> Result<(Page, PageObservation)> {
        let url = self.origins.validate(raw)?;
        let client = web_fetch::pinned_client(&url, Duration::from_secs(4)).await?;
        self.start_page(Site::new(url, client), true).await
    }

    async fn navigate_site(&self, site: Site) -> Result<Snapshot> {
        let url = site.url.to_string();
        let (_page, observation) = self.start_page(site, false).await?;
        Ok(Snapshot {
            url,
            rendered_at: crate::now(),
            snapshot: observation.text,
            resources: observation.resources,
        })
    }

    pub(super) async fn start_page(
        &self,
        mut site: Site,
        retain: bool,
    ) -> Result<(Page, PageObservation)> {
        let mut child = self.spawn(SCRIPT, true)?;
        let mut stdin = child.stdin.take().context("browser request pipe")?;
        let mut stdout = BufReader::new(child.stdout.take().context("browser response pipe")?);
        let (ready, opened) = oneshot::channel();
        let (input, mut commands) = mpsc::channel::<Input>(1);
        let task = tokio::spawn(async move {
            let mut pending = Some(ready);
            let mut approved_link = None;
            let mut expecting_frame = false;
            let mut expecting_movement = false;
            let result: Result<()> = async {
                send_frame(&mut stdin, &json!({"url":site.url.as_str(),"retain":retain})).await?;
                let mut previous = 0;
                let mut line = Vec::new();
                loop {
                    let limit = if expecting_frame { frame::MAX_WIRE_BYTES } else { FRAME_LIMIT };
                    let capacity = (limit + 1).saturating_sub(line.len() as u64);
                    let mut reader = (&mut stdout).take(capacity);
                    tokio::select! {
                        received=reader.read_until(b'\n', &mut line) => {
                            received?;
                            ensure!(line.len() <= limit as usize && line.ends_with(b"\n"),
                                "Chromium exited or returned an invalid navigation frame");
                            match serde_json::from_slice::<Message>(&line)? {
                                Message::Resource { request } => {
                                    ensure!(request.id == previous + 1 && request.id <= REQUEST_LIMIT * DOCUMENT_LIMIT, "invalid browser resource sequence");
                                    previous = request.id;
                                    let resource = site.resource(&request).await;
                                    send_frame(&mut stdin, &json!({"id":request.id,"response":resource})).await?;
                                }
                                Message::Navigation { navigation } => {
                                    ensure!(approved_link.take().as_deref() == Some(navigation.as_str()),
                                        "browser attempted an unapproved document navigation");
                                    site.advance(&navigation)?;
                                }
                                Message::Observation { mut observation } => {
                                    ensure!(site.document && observation.text.len() <= 8192 && observation.snapshot.len() == 64
                                        && observation.snapshot.bytes().all(|b| b.is_ascii_hexdigit())
                                        && (expecting_frame || (observation.frame.is_none() && observation.scroll_y.is_none()))
                                        && expecting_movement == observation.movement.is_some()
                                        && observation.url.as_deref() == Some(site.url.as_str()), "invalid browser observation");
                                    expecting_frame = false;
                                    expecting_movement = false;
                                    approved_link = None;
                                    observation.resources = site.served;
                                    observation.text = clean(&observation.text);
                                    let reply = pending.take().context("unsolicited browser observation")?;
                                    if !retain {
                                        drop(stdin);
                                        ensure!(child.wait().await?.success(), "isolated Chromium navigation failed");
                                        let _ = reply.send(Ok(observation));
                                        return Ok(());
                                    }
                                    let _ = reply.send(Ok(observation));
                                }
                            }
                            line.clear();
                        }
                        command=commands.recv(), if pending.is_none()=> {
                            let Some(command) = command else { return Ok(()) };
                            if command.reply.is_closed() { continue; }
                            if let PageInput::FollowLink { action } = &command.command {
                                approved_link = Some(action.url.clone());
                            }
                            expecting_movement = matches!(command.command, PageInput::Scroll { .. });
                            expecting_frame = expecting_movement || matches!(command.command, PageInput::Frame);
                            pending = Some(command.reply);
                            send_frame(&mut stdin, &json!({"command":command.command})).await?;
                        }
                    }
                }
            }.await;
            if let Some(reply) = pending {
                let _ = reply.send(Err(result
                    .err()
                    .unwrap_or_else(|| anyhow::anyhow!("browser page closed"))));
            }
        });
        let page = Page { input, task };
        let observation = tokio::time::timeout(Duration::from_secs(10), opened)
            .await
            .context("isolated Chromium navigation timed out")?
            .context("browser page closed before opening")??;
        Ok((page, observation))
    }
}

async fn send_frame(pipe: &mut tokio::process::ChildStdin, frame: &Value) -> Result<()> {
    let mut encoded = serde_json::to_vec(frame)?;
    encoded.push(b'\n');
    pipe.write_all(&encoded).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_the_approved_document_and_its_same_origin_resources() -> Result<()> {
        let mut site = Site::new(reqwest::Url::parse("https://example.org/page")?, http()?);
        let request = |url: &str, kind: &str, method: &str| Request {
            id: 1,
            url: url.into(),
            kind: kind.into(),
            method: method.into(),
        };
        assert!(
            site.validate(&request("https://example.org/page", "document", "GET"))
                .is_some()
        );
        assert!(
            site.validate(&request("https://example.org/script.js", "script", "GET"))
                .is_none()
        );
        site.document_requested = true;
        assert!(
            site.validate(&request("https://example.org/page", "document", "GET"))
                .is_none()
        );
        site.document = true;
        assert!(
            site.validate(&request("https://example.org/script.js", "script", "GET"))
                .is_some()
        );
        for request in [
            request("https://example.org/page", "document", "GET"),
            request("https://example.org/iframe", "document", "GET"),
            request("https://example.org/form", "fetch", "POST"),
            request("https://other.example.org/image.png", "image", "GET"),
            request("http://127.0.0.1/private", "image", "GET"),
            request("https://secret@example.org/script.js", "script", "GET"),
            request("https://example.org:444/script.js", "script", "GET"),
        ] {
            assert!(site.validate(&request).is_none(), "{request:?}");
        }
        assert!(site.advance("https://other.example.org/next").is_err());
        site.advance("https://example.org/next")?;
        assert!(
            site.validate(&request("https://example.org/next", "document", "GET"))
                .is_some()
        );
        assert!(
            site.validate(&request("https://example.org/page", "document", "GET"))
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires Node, Chromium, Playwright and a cgroup v2 systemd user manager"]
    async fn chromium_navigation_renders_brokered_script_and_blocks_unreviewed_access() -> Result<()>
    {
        use axum::{
            Router,
            response::Html,
            routing::{any, get},
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let blocked = Arc::new(AtomicUsize::new(0));
        let trap = blocked.clone();
        let next_reads = Arc::new(AtomicUsize::new(0));
        let next = next_reads.clone();
        let cross_origin = std::net::TcpListener::bind("127.0.0.1:0")?;
        cross_origin.set_nonblocking(true)?;
        let html = format!(
            r#"<!doctype html><html lang="en"><body style="background:#1c74cf;min-height:2200px">
<h1 id="title">Before script</h1><button id="release">Show Linux</button><script src="/page.js" defer></script>
<a id="next" href="/next">Continue to releases</a>
<iframe src="/blocked"></iframe><img src="http://{}/blocked">
</body></html>"#,
            cross_origin.local_addr()?
        );
        let app = Router::new()
            .route("/index", get(move || async { Html(html) }))
            .route(
                "/page.js",
                get(|| async {
                    (
                        [("content-type", "text/javascript")],
                        r#"
document.getElementById('title').textContent = 'Rendered same-origin script'
fetch('/blocked', { method: 'POST' }).catch(() => {})
document.getElementById('next').onclick = event => {
  event.preventDefault()
  fetch('/blocked').catch(() => {})
}
let clicks = 0
document.getElementById('release').onclick = () => {
  document.getElementById('title').textContent = `Linux downloads ${++clicks}`
  document.body.style.backgroundColor = '#208040'
}
"#,
                    )
                }),
            )
            .route(
                "/next",
                get(move || {
                    next.fetch_add(1, Ordering::SeqCst);
                    async { Html("<html><body><h1>Release documents</h1></body></html>") }
                }),
            )
            .route(
                "/blocked",
                any(move || {
                    trap.fetch_add(1, Ordering::SeqCst);
                    async { Html("Blocked fixture") }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = reqwest::Url::parse(&format!("http://{}/index", listener.local_addr()?))?;
        let service = tokio::spawn(async move { axum::serve(listener, app).await });
        let browser = Browser {
            html: None,
            origins: web_fetch::Web::from_origins(vec!["https://example.org".into()])?,
            node: std::env::var("MEOWFIK_TEST_NODE")?.into(),
            playwright_core: std::env::var("MEOWFIK_TEST_PLAYWRIGHT_CORE")?.into(),
            chromium: std::env::var("MEOWFIK_TEST_CHROMIUM")?.into(),
        };
        assert!(browser.navigate(url.as_str()).await.is_err());
        let result = browser
            .navigate_site(Site::new(url.clone(), http()?))
            .await?;
        assert!(
            result.snapshot.contains("Rendered same-origin script"),
            "{}",
            result.snapshot
        );
        assert_eq!(result.resources, 2);
        let (page, initial) = browser
            .start_page(Site::new(url.clone(), http()?), true)
            .await?;
        assert_eq!(page.frame().await?.scroll_y, Some(0));
        let drift = page.scroll(99, Direction::Down).await?;
        assert_eq!(serde_json::to_value(drift.movement)?["outcome"], "stale");
        assert_eq!(drift.scroll_y, Some(0));
        let before = initial.snapshot.clone();
        let (mut session, _) = LiveSession::attach(page, initial, url.as_str(), "fixture-thread")?;
        assert!(session.in_scope(&session.id, "fixture-thread"));
        assert!(!session.in_scope(&session.id, "other-thread"));
        let frame = SessionCommand::Control {
            action: ControlCommand::Frame,
        };
        let started = std::time::Instant::now();
        let initial_frame: Viewport = serde_json::from_str(
            &session
                .command("operator-a", "viewport", frame.clone())
                .await?,
        )?;
        eprintln!(
            "Warm browser viewport capture {} ms",
            started.elapsed().as_millis()
        );
        let verify_pixel = |image: &Viewport, dominant: usize| -> Result<()> {
            let bytes = image.bytes()?;
            let mut decoder = image.decoder(&bytes)?;
            let info = decoder.info().context("missing Chromium JPEG metadata")?;
            assert_eq!(info.pixel_format, jpeg_decoder::PixelFormat::RGB24);
            let pixels = decoder.decode()?;
            let center = (usize::from(info.height / 2) * usize::from(info.width)
                + usize::from(info.width / 2))
                * 3;
            let pixel = &pixels[center..center + 3];
            assert!(
                pixel
                    .iter()
                    .enumerate()
                    .all(|(channel, value)| channel == dominant
                        || pixel[dominant].saturating_sub(*value) > 45),
                "unexpected viewport pixel {pixel:?}"
            );
            Ok(())
        };
        verify_pixel(&initial_frame, 2)?;
        let directory = tempfile::tempdir()?;
        let exported = directory.path().join("viewport.jpg");
        initial_frame.export(&exported)?;
        assert_eq!(std::fs::read(&exported)?, initial_frame.bytes()?);
        assert!(initial_frame.export(&exported).is_err());
        assert_eq!(initial_frame.epoch, 1);
        assert_eq!(initial_frame.sequence, 1);
        assert_eq!(initial_frame.controller, "agent");
        let mut scroll = ScrollRequest {
            thread: "fixture-thread".into(),
            session: session.id.clone(),
            epoch: 1,
            sequence: 1,
            direction: Direction::Down,
        };
        let scroll_command = |request: &ScrollRequest| SessionCommand::Scroll {
            epoch: request.epoch,
            sequence: request.sequence,
            direction: request.direction,
        };
        assert!(
            session
                .command("operator-a", "no-lease", scroll_command(&scroll))
                .await
                .is_err()
        );
        let click = Click {
            snapshot: before.clone(),
            button: "Show Linux".into(),
            heading: "Linux downloads 1".into(),
        };
        session
            .command(
                "operator-a",
                "check-agent",
                SessionCommand::CheckClick {
                    epoch: 1,
                    action: click.clone(),
                    agent: true,
                },
            )
            .await?;
        session
            .command(
                "operator-b",
                "take",
                SessionCommand::Control {
                    action: ControlCommand::Take,
                },
            )
            .await?;
        let denied_frame = session.command("operator-a", "peek", frame.clone()).await;
        assert!(
            denied_frame
                .err()
                .unwrap()
                .to_string()
                .contains("held by another operator")
        );
        let stale = session
            .command(
                "operator-a",
                "old-approval",
                SessionCommand::Click {
                    epoch: 1,
                    action: click.clone(),
                    agent: true,
                },
            )
            .await;
        assert!(
            stale
                .unwrap_err()
                .to_string()
                .contains("controller changed")
        );
        assert!(
            session
                .command(
                    "operator-a",
                    "agent-snapshot",
                    SessionCommand::AdvisorSnapshot
                )
                .await
                .is_err()
        );
        assert!(
            session
                .command(
                    "operator-a",
                    "wrong-operator",
                    SessionCommand::Click {
                        epoch: 2,
                        action: click.clone(),
                        agent: false
                    }
                )
                .await
                .is_err()
        );
        let changed = session
            .command(
                "operator-b",
                "click-once",
                SessionCommand::Click {
                    epoch: 2,
                    action: click.clone(),
                    agent: false,
                },
            )
            .await?;
        let changed: Value = serde_json::from_str(&changed)?;
        assert_eq!(changed["observation"]["outcome"], "verified");
        assert_ne!(changed["observation"]["snapshot"], before);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let changed_frame: Viewport = serde_json::from_str(
            &session
                .command("operator-b", "viewport-after-click", frame)
                .await?,
        )?;
        verify_pixel(&changed_frame, 1)?;
        assert_eq!(changed_frame.epoch, 2);
        assert_eq!(changed_frame.sequence, 2);
        assert_eq!(changed_frame.controller, "operator");
        assert_ne!(initial_frame.sha256, changed_frame.sha256);
        scroll.epoch = 2;
        scroll.sequence = changed_frame.sequence;
        assert!(
            session
                .command("operator-a", "other-owner", scroll_command(&scroll))
                .await
                .is_err()
        );
        assert!(
            session
                .command(
                    "operator-b",
                    "old-frame",
                    SessionCommand::Scroll {
                        epoch: 2,
                        sequence: initial_frame.sequence,
                        direction: Direction::Down,
                    }
                )
                .await
                .is_err()
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
        let down: ScrollReply = serde_json::from_str(
            &session
                .command("operator-b", "down", scroll_command(&scroll))
                .await?,
        )?;
        down.check(&scroll)?;
        assert!(down.movement.display().contains("from 0 to 540 px"));
        assert_eq!(down.epoch, 3);
        assert!(
            session
                .command("operator-b", "replayed-frame", scroll_command(&scroll))
                .await
                .is_err()
        );
        scroll.sequence = down
            .viewport
            .context("missing viewport after scroll")?
            .sequence;
        scroll.direction = Direction::Up;
        scroll.epoch = down.epoch;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let up: ScrollReply = serde_json::from_str(
            &session
                .command("operator-b", "up", scroll_command(&scroll))
                .await?,
        )?;
        up.check(&scroll)?;
        assert!(up.movement.display().contains("from 540 to 0 px"));
        assert_eq!(up.epoch, 4);
        scroll.sequence = up
            .viewport
            .context("missing viewport after scroll")?
            .sequence;
        scroll.epoch = up.epoch;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let boundary: ScrollReply = serde_json::from_str(
            &session
                .command("operator-b", "top-boundary", scroll_command(&scroll))
                .await?,
        )?;
        boundary.check(&scroll)?;
        assert_eq!(boundary.epoch, up.epoch);
        assert_eq!(
            boundary.movement.display(),
            "Page stayed at the same position"
        );
        assert!(
            session
                .command(
                    "operator-b",
                    "click-once",
                    SessionCommand::Click {
                        epoch: boundary.epoch,
                        action: click.clone(),
                        agent: false
                    }
                )
                .await
                .is_err()
        );
        let stale = session
            .command(
                "operator-b",
                "stale-snapshot",
                SessionCommand::Click {
                    epoch: boundary.epoch,
                    action: click,
                    agent: false,
                },
            )
            .await?;
        let stale: Value = serde_json::from_str(&stale)?;
        assert_eq!(stale["observation"]["outcome"], "stale");
        session
            .command(
                "operator-b",
                "handback",
                SessionCommand::Control {
                    action: ControlCommand::Handback,
                },
            )
            .await?;
        let retained = session
            .command("operator-a", "inspect", SessionCommand::AdvisorSnapshot)
            .await?;
        let retained: Value = serde_json::from_str(&retained)?;
        let agent_epoch = boundary.epoch + 1;
        assert_eq!(retained["epoch"], agent_epoch);
        assert!(
            retained["observation"]["text"]
                .as_str()
                .unwrap()
                .contains("Linux downloads 1")
        );
        let link = Link {
            snapshot: retained["observation"]["snapshot"].as_str().unwrap().into(),
            link: "Continue to releases".into(),
            url: url.join("/next")?.into(),
        };
        let wrong_destination = Link {
            url: url.join("/blocked")?.into(),
            ..link.clone()
        };
        let ignored = session
            .command(
                "operator-a",
                "wrong-destination",
                SessionCommand::FollowLink {
                    epoch: agent_epoch,
                    action: wrong_destination,
                    agent: true,
                },
            )
            .await?;
        assert_eq!(
            serde_json::from_str::<Value>(&ignored)?["observation"]["outcome"],
            "not_actionable"
        );
        let check = session
            .command(
                "operator-a",
                "check-link",
                SessionCommand::CheckLink {
                    epoch: agent_epoch,
                    action: link.clone(),
                    agent: true,
                },
            )
            .await?;
        assert_eq!(
            serde_json::from_str::<Value>(&check)?["observation"]["outcome"],
            "verified"
        );
        assert_eq!(next_reads.load(Ordering::SeqCst), 0);
        let followed = session
            .command(
                "operator-a",
                "approved-link",
                SessionCommand::FollowLink {
                    epoch: agent_epoch,
                    action: link.clone(),
                    agent: true,
                },
            )
            .await?;
        let followed: Value = serde_json::from_str(&followed)?;
        assert_eq!(followed["epoch"], agent_epoch + 1);
        assert_eq!(followed["source"], link.url);
        assert_eq!(followed["observation"]["outcome"], "verified");
        assert!(
            followed["observation"]["text"]
                .as_str()
                .unwrap()
                .contains("Release documents")
        );
        assert_ne!(followed["observation"]["snapshot"], link.snapshot);
        assert!(
            session
                .command(
                    "operator-a",
                    "approved-link",
                    SessionCommand::FollowLink {
                        epoch: agent_epoch,
                        action: link,
                        agent: true,
                    }
                )
                .await
                .is_err()
        );
        assert_eq!(next_reads.load(Ordering::SeqCst), 1);
        assert_eq!(blocked.load(Ordering::SeqCst), 0);
        assert_eq!(
            cross_origin.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        service.abort();
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires a Chromium worker and live public HTTPS access"]
    async fn retained_public_link_loads_a_second_document() -> Result<()> {
        let browser = Browser {
            html: None,
            origins: web_fetch::Web::from_origins(vec!["https://www.iana.org".into()])?,
            node: std::env::var("MEOWFIK_TEST_NODE")?.into(),
            playwright_core: std::env::var("MEOWFIK_TEST_PLAYWRIGHT_CORE")?.into(),
            chromium: std::env::var("MEOWFIK_TEST_CHROMIUM")?.into(),
        };
        let source = "https://www.iana.org/domains/reserved";
        let destination = "https://www.iana.org/domains";
        let (page, start) = browser.retained_page(source).await?;
        let action = Link {
            snapshot: start.snapshot.clone(),
            link: "Domains".into(),
            url: destination.into(),
        };
        let (mut session, _) = LiveSession::attach(page, start, source, "live-fixture")?;
        let result = session
            .command(
                "fixture",
                "fixture-link",
                SessionCommand::FollowLink {
                    epoch: 1,
                    action,
                    agent: true,
                },
            )
            .await?;
        let result: Value = serde_json::from_str(&result)?;
        assert_eq!(result["source"], destination);
        assert_eq!(result["observation"]["outcome"], "verified");
        Ok(())
    }
}
