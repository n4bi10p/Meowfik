use super::*;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderValue};
use std::collections::HashSet;

const BRAVE_ENDPOINT: &str = "https://api.search.brave.com/res/v1/web/search";
const RESULT_LIMIT: usize = 5;
const BODY_LIMIT: usize = 256 * 1024;

#[derive(Clone, Copy, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Brave,
    Custom,
}

#[derive(Default, clap::Args)]
pub struct SearchOptions {
    /// Enable an approved public web search provider.
    #[arg(long = "web-search", value_enum)]
    search_provider: Option<Provider>,
    /// Full Brave-compatible POST URL for the custom search provider.
    #[arg(long = "web-search-endpoint", requires = "search_provider")]
    search_endpoint: Option<String>,
    /// Environment variable for the custom provider's subscription token.
    #[arg(long = "web-search-key-env", requires = "search_provider")]
    search_key_env: Option<String>,
}

pub struct Search {
    provider: Provider,
    url: reqwest::Url,
    key: Option<HeaderValue>,
    client: reqwest::Client,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub query: String,
}

#[derive(Serialize)]
struct Hit {
    title: String,
    url: String,
    snippet: String,
}

#[derive(Serialize)]
pub struct Results {
    provider: Provider,
    searched_at: u64,
    source_status: &'static str,
    results: Vec<Hit>,
}

impl Results {
    pub fn display(&self) -> String {
        if self.results.is_empty() {
            return "No public search candidates returned.".into();
        }
        let mut lines = vec!["Public search candidates · pages unvisited".to_owned()];
        for hit in &self.results {
            lines.push(format!("{}\n{}\n{}", hit.title, hit.url, hit.snippet));
        }
        lines.join("\n\n")
    }
}

impl SearchOptions {
    pub fn open(self) -> Result<Option<Search>> {
        let Some(provider) = self.search_provider else {
            return Ok(None);
        };
        let (url, key_env) = match provider {
            Provider::Brave => {
                ensure!(
                    self.search_endpoint.is_none() && self.search_key_env.is_none(),
                    "use --web-search custom for endpoint and credential overrides"
                );
                (BRAVE_ENDPOINT.to_owned(), Some("BRAVE_API_KEY".to_owned()))
            }
            Provider::Custom => (
                self.search_endpoint
                    .context("custom search requires --web-search-endpoint")?,
                self.search_key_env,
            ),
        };
        ensure!(
            url.len() <= 2048 && !url.contains(char::is_whitespace),
            "invalid search endpoint"
        );
        let url = endpoint(&url).context("invalid search endpoint")?;
        let key = key_env
            .map(|name| {
                ensure!(
                    !name.is_empty()
                        && name.len() <= 128
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
                    "search key variable must be uppercase"
                );
                let key =
                    std::env::var(&name).with_context(|| format!("set {name} for web search"))?;
                let key = key.trim();
                ensure!(
                    !key.is_empty()
                        && key.len() <= 4096
                        && key.bytes().all(|b| b.is_ascii_graphic()),
                    "invalid search subscription token"
                );
                let mut key = HeaderValue::from_str(key)?;
                key.set_sensitive(true);
                Ok::<_, anyhow::Error>(key)
            })
            .transpose()?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Some(Search {
            provider,
            url,
            key,
            client,
        }))
    }
}

impl Search {
    pub fn definition(&self) -> Value {
        json!({"type":"function","function":{
            "name":"web_search",
            "description":"Request approval to search the public web. Results are unvisited candidate URLs and untrusted snippets. Open an approved source separately before treating it as evidence.",
            "parameters":{"type":"object","required":["query"],"additionalProperties":false,
                "properties":{"query":{"type":"string","maxLength":600}}}
        }})
    }

    pub async fn run(&self, db: &Db, run: &str, request: Query) -> Result<Results> {
        let query = request.query.trim();
        ensure!(
            !query.is_empty()
                && query.chars().count() <= 600
                && query.split_whitespace().count() <= 75
                && !query.chars().any(char::is_control)
                && clean(query) == query,
            "use a single line of at most 600 characters and 75 words"
        );
        db.request(run, json!({
            "worker":"gateway public search", "path":self.url.as_str(),
            "diff":format!("Share this query with {}\n\n{}\n\nUp to five candidate links. Search may use provider credits.",self.url,query)
        }))?;
        let operation = loop {
            if let Some(operation) = db.claim(run, store::Claim::External)? {
                break operation;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let body = json!({"q":query,"count":RESULT_LIMIT,"text_decorations":false,
            "result_filter":["web"],"spellcheck":false});
        let mut request = self
            .client
            .post(self.url.clone())
            .header(ACCEPT, "application/json")
            .json(&body);
        if let Some(key) = &self.key {
            request = request.header("X-Subscription-Token", key);
        }
        let mut response = request
            .send()
            .await
            .context("search provider connection failed")?;
        ensure!(
            response.status().is_success(),
            "search provider returned {}",
            response.status()
        );
        let mime = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::trim);
        ensure!(
            mime.is_some_and(|v| v.eq_ignore_ascii_case("application/json")),
            "search provider did not return JSON"
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|n| n <= BODY_LIMIT as u64),
            "oversized search response"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= BODY_LIMIT,
                "oversized search response"
            );
            bytes.extend_from_slice(&chunk);
        }
        let results = Results {
            provider: self.provider,
            searched_at: crate::now(),
            source_status: "unvisited_candidates",
            results: candidates(&bytes)?,
        };
        db.applied(run, json!({"operation":operation,"tool":"web_search","provider":self.provider,
            "result_count":results.results.len(),"result_sha256":hash(&serde_json::to_string(&results)?)}))?;
        Ok(results)
    }
}

fn candidates(bytes: &[u8]) -> Result<Vec<Hit>> {
    let response: Value = serde_json::from_slice(bytes).context("invalid search response JSON")?;
    let rows = match response.get("web") {
        Some(web) => web["results"]
            .as_array()
            .context("invalid web search results")?,
        None if response["type"] == "search" => return Ok(vec![]),
        None => bail!("missing web search results"),
    };
    let line = |value: &Value, limit: usize| {
        let text = clean(value.as_str().unwrap_or_default());
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        text[..text.floor_char_boundary(text.len().min(limit))].to_owned()
    };
    let mut found = HashSet::new();
    let mut hits = Vec::new();
    for row in rows {
        let Some(raw) = row["url"]
            .as_str()
            .filter(|s| s.len() <= 2048 && !s.contains(char::is_whitespace))
        else {
            continue;
        };
        let Ok(mut url) = reqwest::Url::parse(raw) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || !url.domain().is_some_and(|domain| {
                domain.contains('.') && !domain.trim_end_matches('.').ends_with(".localhost")
            })
        {
            continue;
        }
        url.set_fragment(None);
        let url = url.to_string();
        if found.insert(url.clone()) {
            hits.push(Hit {
                title: line(&row["title"], 240),
                url,
                snippet: line(&row["description"], 640),
            });
        }
        if hits.len() == RESULT_LIMIT {
            break;
        }
    }
    Ok(hits)
}
