mod acp;
mod agent;
mod backup;
mod browser;
mod client;
mod comparison;
mod context;
mod delegation;
mod edits;
mod feed;
mod gateway;
mod github_ci;
mod mcp;
mod mcp_server;
mod model_routes;
mod notifications;
mod pricing;
mod providers;
mod receipts;
mod sandbox;
mod scheduled_check;
mod scheduled_ci;
mod sensors;
mod store;
mod terminal;
mod web_fetch;
mod web_search;
mod worker_client;
mod workspace;
mod worktree;
use anyhow::{Context, Result, bail, ensure};
pub use client::{Action, run};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use store::{Db, Event};
use workspace::Op;
fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}
fn workspace_scope(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    format!("{:x}", Sha256::digest(path.as_os_str().as_bytes()))
}
fn valid(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.len() <= 100
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if (c.is_control() && !matches!(c, '\n' | '\t'))
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            {
                '�'
            } else {
                c
            }
        })
        .collect()
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    thread: String,
    id: String,
    text: String,
    worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worker_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    steer: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    enqueue: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fork {
    source: String,
    thread: String,
    worker: Option<String>,
    at: Option<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AcpScope {
    workspace: String,
    worker: Option<String>,
}
impl AcpScope {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.workspace.len() == 64
                && self.workspace.bytes().all(|b| b.is_ascii_hexdigit())
                && self.worker.as_deref().is_none_or(valid),
            "invalid ACP workspace scope"
        );
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
struct Job {
    id: String,
    op: Op,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum WorkerFrame {
    Job(Job),
    Cancel { cancel: String },
}
#[derive(Serialize, Deserialize)]
struct Reply {
    id: String,
    result: std::result::Result<String, String>,
}
fn endpoint(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw)?;
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "use a URL without credentials or query"
    );
    ensure!(
        url.scheme() == "https"
            || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))),
        "HTTPS required outside loopback"
    );
    Ok(url)
}
fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(90))
        .build()?)
}
