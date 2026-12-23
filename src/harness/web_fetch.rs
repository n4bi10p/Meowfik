use super::*;
use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr},
};

const MAX_BODY: usize = 256 * 1024;
const MAX_TEXT: usize = 24 * 1024;

pub struct Web {
    origins: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fetch {
    pub url: String,
}

impl Web {
    pub fn from_origins(origins: Vec<String>) -> Result<Self> {
        ensure!(origins.len() <= 16, "configure up to 16 web origins");
        let mut allowed = BTreeSet::new();
        for origin in origins {
            let url = parse(&origin)?;
            ensure!(
                url.path() == "/" && url.query().is_none(),
                "register an HTTPS origin without a path or query"
            );
            allowed.insert(url.origin().ascii_serialization());
        }
        Ok(Self { origins: allowed })
    }

    pub fn enabled(&self) -> bool {
        !self.origins.is_empty()
    }

    pub fn definition(&self) -> Value {
        json!({"type":"function","function":{
            "name":"web_fetch",
            "description":format!("Request approval to read a public page. Redirects are disabled. Approved origins: {}",self.origins.iter().cloned().collect::<Vec<_>>().join(", ")),
            "parameters":{"type":"object","required":["url"],"additionalProperties":false,
                "properties":{"url":{"type":"string"}}}
        }})
    }

    pub(super) fn validate(&self, input: &str) -> Result<reqwest::Url> {
        let url = parse(input)?;
        ensure!(
            self.origins.contains(&url.origin().ascii_serialization()),
            "web origin is not registered on the gateway"
        );
        Ok(url)
    }

    pub async fn fetch(&self, db: &Db, run: &str, request: Fetch) -> Result<String> {
        let url = self.validate(&request.url)?;
        db.request(run,json!({
            "worker":"gateway public web","path":url.as_str(),
            "diff":format!("GET {}\nNo credentials or redirects. Response text may be sent to the configured model.",url)
        }))?;
        while db.claim(run, store::Claim::External)?.is_none() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let client = pinned_client(&url, Duration::from_secs(15)).await?;
        let result = read_response(&client, &url).await?;
        db.applied(
            run,
            json!({"tool":"web_fetch","source":url.as_str(),"result_sha256":hash(&result)}),
        )?;
        Ok(result)
    }
}

pub(super) async fn pinned_client(
    url: &reqwest::Url,
    timeout: Duration,
) -> Result<reqwest::Client> {
    let domain = url
        .domain()
        .context("web access requires a public DNS name")?;
    let records = tokio::time::timeout(
        Duration::from_secs(4),
        tokio::net::lookup_host((domain, 443)),
    )
    .await
    .context("web DNS lookup timed out")??
    .take(17)
    .collect::<Vec<_>>();
    validate_addresses(&records)?;
    // TLS still verifies the DNS name while the connector uses only checked destinations.
    Ok(reqwest::Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(timeout.min(Duration::from_secs(6)))
        .resolve_to_addrs(domain, &records)
        .build()?)
}

pub(super) fn parse(input: &str) -> Result<reqwest::Url> {
    ensure!(
        input.len() <= 2048 && !input.chars().any(|c| c.is_whitespace() || c.is_control()),
        "invalid web URL"
    );
    let url = reqwest::Url::parse(input)?;
    ensure!(
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.domain().is_some_and(|name| name.contains('.'))
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "use a public HTTPS DNS name on port 443 without credentials or a fragment",
    );
    Ok(url)
}

fn validate_addresses(records: &[SocketAddr]) -> Result<()> {
    ensure!(
        !records.is_empty() && records.len() <= 16,
        "web host must resolve to one to sixteen addresses"
    );
    ensure!(
        records.iter().all(|record| public_ip(record.ip())),
        "web host resolved to a private or special-purpose address"
    );
    Ok(())
}

fn public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127, _, _)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
                    | (224..=255, _, _)
            )
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x01ff | 0x0db8) | (0x2002, _) | (0x3fff, 0..=0x0fff)
                )
        }
    }
}

async fn read_response(client: &reqwest::Client, url: &reqwest::Url) -> Result<String> {
    let mut response = client
        .get(url.clone())
        .header(
            "Accept",
            "text/html, text/plain, text/markdown, application/json",
        )
        .header("User-Agent", concat!("Meowfik/", env!("CARGO_PKG_VERSION")))
        .send()
        .await
        .context("web request failed")?;
    ensure!(
        response.status().is_success(),
        "web server returned {} (redirects are disabled)",
        response.status()
    );
    let mime = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    ensure!(
        matches!(
            mime.as_str(),
            "text/html" | "text/plain" | "text/markdown" | "application/json"
        ),
        "web response is not a supported text format"
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= MAX_BODY as u64),
        "web response exceeds 256 KiB"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= MAX_BODY,
            "web response exceeds 256 KiB"
        );
        bytes.extend_from_slice(&chunk);
    }
    let text = if mime == "text/html" {
        tokio::task::spawn_blocking(move || html2text::from_read(&bytes[..], 100)).await??
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let text = clean(text.trim());
    ensure!(!text.is_empty(), "web response has no readable text");
    let end = text.floor_char_boundary(MAX_TEXT.min(text.len()));
    let marker = if end < text.len() {
        "\n[Page text shortened to 24 KiB.]"
    } else {
        ""
    };
    Ok(format!("Source: {url}\n\n{}{marker}", &text[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_origin_exactly_and_rejects_ambiguous_dns() -> Result<()> {
        let web = Web::from_origins(vec!["https://example.org".into()])?;
        assert!(web.validate("https://example.org/guide?q=api").is_ok());
        for location in [
            "http://example.org",
            "https://example.org.evil.invalid/",
            "https://example.org@evil.invalid/",
            "https://example.org:8443/",
            "https://example.org/#hidden",
            "https://127.0.0.1/",
            "https://[::1]/",
        ] {
            assert!(web.validate(location).is_err(), "{location}");
        }
        let public = "93.184.216.34:443".parse().unwrap();
        assert!(validate_addresses(&[public]).is_ok());
        for ip in [
            "127.0.0.1",
            "10.2.3.4",
            "100.101.1.1",
            "169.254.169.254",
            "192.168.1.1",
            "198.18.1.1",
            "::1",
            "::ffff:10.1.2.3",
            "fd00::1",
            "2001:db8::1",
            "2002:7f00:1::",
        ] {
            let address = SocketAddr::new(ip.parse().unwrap(), 443);
            assert!(validate_addresses(&[public, address]).is_err(), "{ip}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn reads_html_without_following_redirects() -> Result<()> {
        use axum::{
            Router,
            response::{Html, Redirect},
            routing::get,
        };
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let app=Router::new().route("/content",get(||async {
            Html("<html><script>INVISIBLE</script><h1>Fixture heading</h1><p>Public documentation text</p></html>")
        })).route("/redirect",get(||async {Redirect::temporary("/content")}));
        let server = tokio::spawn(async {
            let _ = axum::serve(listener, app).await;
        });
        let client = http()?;
        let content = read_response(&client, &format!("{origin}/content").parse()?).await?;
        assert!(
            content.contains("Fixture heading") && content.contains("Public documentation text")
        );
        assert!(!content.contains("INVISIBLE"));
        assert!(
            read_response(&client, &format!("{origin}/redirect").parse()?)
                .await
                .is_err()
        );
        server.abort();
        Ok(())
    }
}
