use super::*;
use reqwest::{
    Method, Response, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};

const SESSION: &str = "mcp-session-id";
const PROTOCOL: &str = "mcp-protocol-version";
const ACCEPTED: &str = "application/json, text/event-stream";
const REPLY_LIMIT: usize = 65536;

#[derive(Clone)]
pub struct Endpoint {
    url: reqwest::Url,
    client: reqwest::Client,
    authorization: Option<HeaderValue>,
}

impl Endpoint {
    pub fn open(url: &str, token_env: Option<&str>) -> Result<Self> {
        ensure!(
            url.len() <= 2048 && !url.contains(char::is_whitespace),
            "invalid MCP URL"
        );
        let url = endpoint(url).context("invalid MCP endpoint")?;
        let authorization = token_env
            .map(|name| {
                ensure!(
                    !name.is_empty()
                        && name.len() <= 128
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
                    "MCP token_env must name an uppercase environment variable"
                );
                let token = std::env::var(name).context("MCP token variable is unavailable")?;
                ensure!(
                    !token.is_empty()
                        && token.len() <= 4096
                        && token.bytes().all(|b| b.is_ascii_graphic()),
                    "invalid MCP bearer token"
                );
                let mut header = HeaderValue::from_str(&format!("Bearer {token}"))?;
                header.set_sensitive(true);
                Ok::<_, anyhow::Error>(header)
            })
            .transpose()?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            url,
            client,
            authorization,
        })
    }

    pub fn url(&self) -> &str {
        self.url.as_str()
    }
}

pub struct Session {
    endpoint: Endpoint,
    session: Option<HeaderValue>,
}

impl Session {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            session: None,
        }
    }

    fn request(&self, method: Method, initialize: bool) -> reqwest::RequestBuilder {
        let mut request = self
            .endpoint
            .client
            .request(method, self.endpoint.url.clone());
        if let Some(token) = &self.endpoint.authorization {
            request = request.header(AUTHORIZATION, token);
        }
        if !initialize {
            request = request.header(PROTOCOL, VERSION);
        }
        if let Some(session) = &self.session {
            request = request.header(SESSION, session);
        }
        request
    }

    async fn post(&mut self, msg: Value) -> Result<Response> {
        let initialize = msg["method"] == "initialize";
        let response = self
            .request(Method::POST, initialize)
            .header(ACCEPT, ACCEPTED)
            .json(&msg)
            .send()
            .await
            .context("MCP HTTP connection failed")?;
        ensure!(
            response.status().is_success(),
            "MCP HTTP returned {}",
            response.status()
        );
        let mut sessions = response.headers().get_all(SESSION).iter();
        if let Some(id) = sessions.next() {
            ensure!(sessions.next().is_none(), "multiple MCP session IDs");
            let bytes = id.as_bytes();
            ensure!(
                !bytes.is_empty() && bytes.len() <= 256 && bytes.iter().all(u8::is_ascii_graphic),
                "invalid MCP session ID"
            );
            if initialize {
                let mut id = id.clone();
                id.set_sensitive(true);
                self.session = Some(id);
            } else {
                ensure!(self.session.as_ref() == Some(id), "MCP session changed");
            }
        }
        Ok(response)
    }

    pub async fn rpc(&mut self, id: u8, method: &str, params: Value) -> Result<Value> {
        let mut response = self
            .post(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        let media_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim)
            .unwrap_or_default();
        match media_type {
            mime if mime.eq_ignore_ascii_case("application/json") => {
                let mut body = Vec::new();
                while let Some(chunk) = response.chunk().await? {
                    ensure!(
                        body.len() + chunk.len() <= REPLY_LIMIT,
                        "oversized MCP HTTP result"
                    );
                    body.extend_from_slice(&chunk);
                }
                parse_reply(serde_json::from_slice(&body)?, id, method)?
                    .context("missing MCP HTTP result")
            }
            mime if mime.eq_ignore_ascii_case("text/event-stream") => {
                read_sse(response, id, method).await
            }
            _ => bail!("unsupported MCP HTTP content type"),
        }
    }

    pub async fn initialized(&mut self) -> Result<()> {
        let response = self
            .post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        ensure!(
            response.status() == StatusCode::ACCEPTED,
            "MCP HTTP notification was not accepted"
        );
        Ok(())
    }

    pub async fn close(self) {
        if self.session.is_some() {
            let _ = timeout(
                Duration::from_millis(500),
                self.request(Method::DELETE, false).send(),
            )
            .await;
        }
    }
}

async fn read_sse(mut response: Response, id: u8, method: &str) -> Result<Value> {
    let mut total = 0;
    let mut buffer = Vec::new();
    let mut data = Vec::new();
    let mut notices = 0;
    let mut previous_cr = false;
    let mut first_line = true;
    while let Some(chunk) = response.chunk().await? {
        total += chunk.len();
        ensure!(total <= REPLY_LIMIT, "oversized MCP HTTP stream");
        for byte in chunk {
            if previous_cr && byte == b'\n' {
                previous_cr = false;
                continue;
            }
            previous_cr = byte == b'\r';
            buffer.push(if previous_cr { b'\n' } else { byte });
        }
        let mut consumed = 0;
        while let Some(newline) = buffer[consumed..].iter().position(|b| *b == b'\n') {
            let end = consumed + newline;
            let mut line = &buffer[consumed..end];
            if first_line {
                first_line = false;
                line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
            }
            consumed = end + 1;
            if let Some(field) = line.strip_prefix(b"data:") {
                data.extend_from_slice(field.strip_prefix(b" ").unwrap_or(field));
                data.push(b'\n');
            } else if line.is_empty() && !data.is_empty() {
                if !data.iter().all(u8::is_ascii_whitespace) {
                    if let Some(result) = parse_reply(serde_json::from_slice(&data)?, id, method)? {
                        return Ok(result);
                    }
                    notices += 1;
                    ensure!(notices < 16, "too many MCP HTTP notifications");
                }
                data.clear();
            }
        }
        buffer.drain(..consumed);
    }
    bail!("MCP HTTP stream disconnected before a result")
}
