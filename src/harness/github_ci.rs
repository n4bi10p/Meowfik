use super::*;
use reqwest::{Client, Url, header::HeaderValue};

const GITHUB: &str = "https://api.github.com";
const MAX_BODY: usize = 2 * 1024 * 1024;

#[derive(clap::Args)]
pub(super) struct GitHubOptions {
    /// Enable approved GitHub CI watches with --run-schedules.
    #[arg(long, requires = "run_schedules")]
    github_ci: bool,
    /// Environment variable containing an optional read-only GitHub token.
    #[arg(long, requires = "github_ci", conflicts_with = "github_ci_api")]
    github_ci_token_env: Option<String>,
    /// Loopback GitHub-compatible test endpoint. Requests omit credentials.
    #[arg(long, requires = "github_ci")]
    github_ci_api: Option<Url>,
}

pub(super) struct GitHub {
    client: Client,
    origin: Url,
    credential: Option<HeaderValue>,
    credential_source: Option<String>,
}

impl GitHubOptions {
    pub fn open(self) -> Result<Option<GitHub>> {
        if !self.github_ci {
            return Ok(None);
        }
        let origin = if let Some(origin) = self.github_ci_api {
            ensure!(
                matches!(origin.scheme(), "http" | "https")
                    && matches!(origin.host_str(), Some("127.0.0.1" | "[::1]"))
                    && origin.username().is_empty()
                    && origin.password().is_none()
                    && origin.path() == "/"
                    && origin.query().is_none()
                    && origin.fragment().is_none(),
                "the CI test endpoint must be a loopback HTTP origin"
            );
            origin
        } else {
            Url::parse(GITHUB)?
        };
        let credential = self
            .github_ci_token_env
            .as_ref()
            .map(|name| {
                ensure!(
                    !name.is_empty()
                        && name.len() <= 128
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                    "invalid GitHub token environment variable"
                );
                let token = std::env::var(name)
                    .context("GitHub CI token environment variable is unavailable")?;
                ensure!(
                    !token.is_empty()
                        && token.len() <= 2048
                        && !token.contains(char::is_whitespace),
                    "invalid GitHub CI token"
                );
                let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
                    .context("invalid GitHub CI token")?;
                value.set_sensitive(true);
                Ok::<_, anyhow::Error>(value)
            })
            .transpose()?;
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .user_agent("Meowfik-CI")
            .build()?;
        Ok(Some(GitHub {
            client,
            origin,
            credential,
            credential_source: self.github_ci_token_env,
        }))
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Target {
    pub repository: String,
    pub reference: String,
}

impl Target {
    pub fn validate(&self) -> Result<()> {
        let (owner, repo) = self.repository.split_once('/').context("use OWNER/REPO")?;
        ensure!(
            !owner.is_empty()
                && owner.len() <= 39
                && owner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !owner.starts_with('-')
                && !owner.ends_with('-')
                && valid(repo),
            "use a GitHub repository as OWNER/REPO"
        );
        ensure!(
            commit_id(&self.reference)
                || self.reference.strip_prefix("heads/").is_some_and(|branch| {
                    branch.len() <= 200
                        && !branch.contains("..")
                        && !branch.ends_with('.')
                        && branch.split('/').all(|name| {
                            valid(name) && !name.starts_with('.') && !name.ends_with(".lock")
                        })
                }),
            "use a full GitHub commit ID or heads/BRANCH"
        );
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct Cooldown(pub u64);

impl std::fmt::Display for Cooldown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "GitHub rate limited the watch until {} UTC seconds",
            self.0
        )
    }
}

impl std::error::Error for Cooldown {}

pub(super) struct Observation {
    pub signature: String,
    pub report: String,
}

#[derive(Deserialize)]
struct Reference {
    #[serde(rename = "ref")]
    reference: String,
    object: Commit,
}

#[derive(Deserialize)]
struct Commit {
    #[serde(rename = "type")]
    kind: String,
    sha: String,
}

#[derive(Deserialize)]
struct Runs {
    total_count: usize,
    check_runs: Vec<Check>,
}

#[derive(Deserialize)]
struct Check {
    head_sha: String,
    name: String,
    app: Option<App>,
    status: String,
    conclusion: Option<String>,
}

#[derive(Deserialize)]
struct App {
    slug: Option<String>,
}

#[derive(Deserialize)]
struct Statuses {
    sha: String,
    total_count: usize,
    statuses: Vec<Status>,
}

#[derive(Deserialize)]
struct Status {
    context: String,
    state: String,
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    outcome: Outcome,
    kind: &'static str,
    app: String,
    name: String,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Failed,
    Pending,
    Unknown,
    Passed,
    Skipped,
}

impl Outcome {
    fn check(check: &Check) -> Self {
        match (check.status.as_str(), check.conclusion.as_deref()) {
            ("completed", Some("success")) => Self::Passed,
            ("completed", Some("neutral" | "skipped")) => Self::Skipped,
            (
                "completed",
                Some(
                    "failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure"
                    | "stale",
                ),
            ) => Self::Failed,
            ("queued" | "in_progress" | "waiting" | "requested" | "pending", _) => Self::Pending,
            _ => Self::Unknown,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Pending => "pending",
            Self::Unknown => "unknown",
            Self::Passed => "passed",
            Self::Skipped => "skipped or neutral",
        }
    }
}

impl GitHub {
    pub fn origin(&self) -> &str {
        self.origin.as_str()
    }

    pub fn access(&self) -> String {
        self.credential_source.as_ref().map_or_else(
            || "anonymous access".into(),
            |name| format!("a read-only token from {name}"),
        )
    }

    pub fn binding(&self) -> String {
        format!(
            "{}|{}",
            self.origin(),
            self.credential_source.as_deref().unwrap_or_default()
        )
    }

    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        target: &Target,
        suffix: &[&str],
        query: &[(&str, &str)],
        active: &impl Fn() -> Result<bool>,
    ) -> Result<T> {
        ensure!(active()?, "The CI watch was stopped.");
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("validated GitHub HTTP origin")
            .pop_if_empty()
            .push("repos")
            .extend(target.repository.split('/'))
            .extend(suffix.iter().copied());
        let mut request = self
            .client
            .get(url)
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2026-03-10")
            .query(query);
        if let Some(credential) = &self.credential {
            request = request.header("authorization", credential.clone());
        }
        let mut response = request
            .send()
            .await
            .map_err(|error| anyhow::anyhow!("GitHub transport error: {}", error.without_url()))?;
        let status = response.status();
        let header_number = |name| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
        };
        let remaining = header_number("x-ratelimit-remaining");
        let retry_after = header_number("retry-after");
        let forbidden = status == reqwest::StatusCode::FORBIDDEN;
        if remaining == Some(0)
            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || (forbidden && retry_after.is_some())
        {
            let now = crate::now();
            let reset = (remaining == Some(0))
                .then(|| header_number("x-ratelimit-reset"))
                .flatten()
                .unwrap_or(now);
            let retry = now.saturating_add(retry_after.unwrap_or(60));
            return Err(Cooldown(reset.max(retry).min(253_402_300_799)).into());
        }
        ensure!(
            status.is_success() || forbidden,
            "GitHub returned HTTP {status}"
        );
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                body.len() + chunk.len() <= MAX_BODY,
                "GitHub response exceeds 2 MiB"
            );
            body.extend(chunk);
        }
        if forbidden {
            if serde_json::from_slice::<Value>(&body)
                .ok()
                .is_some_and(|body| {
                    body["message"]
                        .as_str()
                        .is_some_and(|message| message.to_ascii_lowercase().contains("rate limit"))
                })
            {
                return Err(Cooldown(crate::now() + 60).into());
            }
            bail!("GitHub returned HTTP {status}");
        }
        serde_json::from_slice(&body).context("invalid GitHub CI response")
    }

    pub async fn observe(
        &self,
        target: &Target,
        active: impl Fn() -> Result<bool>,
    ) -> Result<Observation> {
        target.validate()?;
        let commit = if commit_id(&target.reference) {
            target.reference.to_ascii_lowercase()
        } else {
            let mut path = vec!["git", "ref"];
            path.extend(target.reference.split('/'));
            let found: Reference = self.get(target, &path, &[], &active).await?;
            ensure!(
                found.reference == format!("refs/{}", target.reference)
                    && found.object.kind == "commit"
                    && commit_id(&found.object.sha),
                "GitHub did not resolve the reviewed branch to a commit"
            );
            found.object.sha.to_ascii_lowercase()
        };
        let runs: Runs = self
            .get(
                target,
                &["commits", &commit, "check-runs"],
                &[("filter", "latest"), ("per_page", "100")],
                &active,
            )
            .await?;
        let statuses: Statuses = self
            .get(
                target,
                &["commits", &commit, "status"],
                &[("per_page", "100")],
                &active,
            )
            .await?;
        ensure!(
            runs.total_count == runs.check_runs.len()
                && runs.total_count <= 100
                && statuses.total_count == statuses.statuses.len()
                && statuses.total_count <= 100,
            "GitHub CI result is incomplete or exceeds 100 entries of one kind"
        );
        ensure!(
            statuses.sha.eq_ignore_ascii_case(&commit)
                && runs
                    .check_runs
                    .iter()
                    .all(|check| check.head_sha.eq_ignore_ascii_case(&commit)),
            "GitHub CI results do not match the observed commit"
        );
        let mut entries: Vec<_> = runs
            .check_runs
            .into_iter()
            .map(|check| Entry {
                outcome: Outcome::check(&check),
                kind: "check",
                app: check.app.and_then(|app| app.slug).unwrap_or_default(),
                name: check.name,
            })
            .collect();
        entries.extend(statuses.statuses.into_iter().map(|status| Entry {
            outcome: match status.state.as_str() {
                "success" => Outcome::Passed,
                "error" | "failure" => Outcome::Failed,
                "pending" => Outcome::Pending,
                _ => Outcome::Unknown,
            },
            kind: "status",
            app: String::new(),
            name: status.context,
        }));
        entries.sort_unstable();
        let signature = hash(&serde_json::to_string(&(&commit, &entries))?);
        let counts = [
            Outcome::Failed,
            Outcome::Pending,
            Outcome::Unknown,
            Outcome::Passed,
            Outcome::Skipped,
        ]
        .into_iter()
        .filter_map(|outcome| {
            let count = entries
                .iter()
                .filter(|entry| entry.outcome == outcome)
                .count();
            (count > 0).then(|| format!("{count} {}", outcome.label()))
        })
        .collect::<Vec<_>>()
        .join(" · ");
        let mut report = format!(
            "GitHub CI · {} {}\nCommit {commit}\nSource {}\n{}",
            target.repository,
            target.reference,
            self.origin(),
            if counts.is_empty() {
                "No check runs or commit statuses reported"
            } else {
                &counts
            }
        );
        for entry in entries.iter().take(12) {
            let label = clean(&entry.name)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            report.push_str(&format!(
                "\n{} · {}",
                entry.outcome.label(),
                &label[..label.floor_char_boundary(120.min(label.len()))]
            ));
        }
        if entries.len() > 12 {
            report.push_str(&format!("\n{} more reported entries", entries.len() - 12));
        }
        Ok(Observation { signature, report })
    }
}

fn commit_id(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
