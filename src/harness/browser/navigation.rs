use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use std::collections::BTreeMap;
use tokio::io::{AsyncBufReadExt, BufReader};

const SCRIPT: &str = include_str!("../../../browser/navigate.cjs");
const REQUEST_LIMIT: u32 = 48;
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
    let url = web_fetch::parse(&request.url)?;
    let registered = worker
        .call(Op::NavigateInspect {
            url: url.to_string(),
        })
        .await?;
    ensure!(
        registered == url.as_str(),
        "worker navigation destination changed"
    );
    db.request(run, json!({"worker":worker.device,"path":url.as_str(),"diff":format!(
        "Open {} in isolated Chromium.\nAllow bounded same-origin GET resources, without cookies or credentials.", url
    )}))?;
    let operation = loop {
        if let Some(operation) = db.claim(run, store::Claim::Interruptible)? {
            break operation;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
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
    Snapshot { snapshot: String },
}

#[derive(Serialize)]
struct Resource {
    headers: BTreeMap<&'static str, String>,
    bytes: String,
}

struct Site {
    url: reqwest::Url,
    client: reqwest::Client,
    document: bool,
    bytes_left: usize,
    served: u32,
}

impl Site {
    fn new(url: reqwest::Url, client: reqwest::Client) -> Self {
        Self {
            url,
            client,
            document: false,
            bytes_left: TOTAL_LIMIT,
            served: 0,
        }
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
            "document" if !self.document && url == self.url => Some(url),
            "script" | "stylesheet" | "image" | "font" | "xhr" | "fetch" if self.document => {
                Some(url)
            }
            _ => None,
        }
    }

    async fn resource(&mut self, request: &Request) -> Option<Resource> {
        let url = self.validate(request)?;
        let max = self.bytes_left.min(RESOURCE_LIMIT);
        if max == 0 {
            return None;
        }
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
        let is_document = request.kind == "document";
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

    async fn navigate_site(&self, mut site: Site) -> Result<Snapshot> {
        let mut child = self.spawn(SCRIPT, true)?;
        let mut stdin = child.stdin.take().context("browser request pipe")?;
        let mut stdout = BufReader::new(child.stdout.take().context("browser response pipe")?);
        let initial = json!({"url":site.url.as_str()}).to_string();
        let snapshot = tokio::time::timeout(Duration::from_secs(10), async {
            stdin.write_all(initial.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            let mut previous = 0;
            loop {
                let mut line = Vec::new();
                (&mut stdout)
                    .take(FRAME_LIMIT + 1)
                    .read_until(b'\n', &mut line)
                    .await?;
                ensure!(
                    line.len() <= FRAME_LIMIT as usize && line.ends_with(b"\n"),
                    "Chromium exited or returned an invalid navigation frame"
                );
                match serde_json::from_slice::<Message>(&line)? {
                    Message::Resource { request } => {
                        ensure!(
                            request.id == previous + 1 && request.id <= REQUEST_LIMIT,
                            "invalid browser resource sequence"
                        );
                        previous = request.id;
                        let resource = site.resource(&request).await;
                        let frame =
                            serde_json::to_vec(&json!({"id":request.id,"response":resource}))?;
                        stdin.write_all(&frame).await?;
                        stdin.write_all(b"\n").await?;
                    }
                    Message::Snapshot { snapshot } => {
                        ensure!(
                            site.document && snapshot.len() <= 8192,
                            "invalid public navigation snapshot"
                        );
                        drop(stdin);
                        ensure!(
                            child.wait().await?.success(),
                            "isolated Chromium navigation failed"
                        );
                        return Ok::<_, anyhow::Error>(snapshot);
                    }
                }
            }
        })
        .await
        .context("isolated Chromium navigation timed out")??;
        Ok(Snapshot {
            url: site.url.to_string(),
            rendered_at: crate::now(),
            snapshot: clean(&snapshot),
            resources: site.served,
        })
    }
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
        let cross_origin = std::net::TcpListener::bind("127.0.0.1:0")?;
        cross_origin.set_nonblocking(true)?;
        let html = format!(
            r#"<!doctype html><html lang="en"><body>
<h1 id="title">Before script</h1><script src="/page.js" defer></script>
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
"#,
                    )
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
        let result = browser.navigate_site(Site::new(url, http()?)).await?;
        assert!(
            result.snapshot.contains("Rendered same-origin script"),
            "{}",
            result.snapshot
        );
        assert_eq!(result.resources, 2);
        assert_eq!(blocked.load(Ordering::SeqCst), 0);
        assert_eq!(
            cross_origin.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        service.abort();
        Ok(())
    }
}
