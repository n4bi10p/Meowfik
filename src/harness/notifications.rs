use super::*;
use reqwest::{Client, Url, header::HeaderValue};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const MAX_DESTINATIONS: usize = 16;
const MAX_RESPONSE: usize = 4096;

#[derive(clap::Args)]
pub(super) struct NotifyOptions {
    /// Register an HTTPS webhook destination as NAME=URL. Repeatable.
    #[arg(long = "notify-webhook")]
    webhooks: Vec<String>,
    /// Register an unauthenticated loopback test webhook as NAME=URL. Repeatable.
    #[arg(long = "notify-webhook-test")]
    test_webhooks: Vec<String>,
    /// Attach an HMAC-SHA256 signing secret env var to a webhook as NAME=ENV_VAR. Repeatable.
    #[arg(long = "notify-secret-env")]
    secret_envs: Vec<String>,
}

struct Destination {
    endpoint: Url,
    secret: Option<Vec<u8>>,
    secret_source: Option<String>,
    loopback: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DestinationSummary {
    pub name: String,
    pub endpoint: String,
    pub signed: bool,
    pub loopback_test: bool,
}

pub(super) struct Notifier {
    destinations: BTreeMap<String, Destination>,
}

impl NotifyOptions {
    pub fn open(self) -> Result<Option<Notifier>> {
        if self.webhooks.is_empty() && self.test_webhooks.is_empty() {
            ensure!(
                self.secret_envs.is_empty(),
                "--notify-secret-env requires a matching --notify-webhook"
            );
            return Ok(None);
        }
        let mut destinations = BTreeMap::new();
        for entry in self.webhooks {
            let (name, raw) = split_pair(&entry, "--notify-webhook NAME=URL")?;
            let endpoint = web_fetch::parse(raw)?;
            ensure!(
                destinations.len() < MAX_DESTINATIONS,
                "configure up to 16 notification destinations"
            );
            ensure!(
                !destinations.contains_key(name),
                "duplicate notification destination name"
            );
            destinations.insert(
                name.to_owned(),
                Destination {
                    endpoint,
                    secret: None,
                    secret_source: None,
                    loopback: false,
                },
            );
        }
        for entry in self.test_webhooks {
            let (name, raw) = split_pair(&entry, "--notify-webhook-test NAME=URL")?;
            let endpoint = Url::parse(raw)?;
            ensure!(
                matches!(endpoint.scheme(), "http" | "https")
                    && matches!(endpoint.host_str(), Some("127.0.0.1" | "[::1]"))
                    && endpoint.username().is_empty()
                    && endpoint.password().is_none()
                    && endpoint.query().is_none()
                    && endpoint.fragment().is_none(),
                "test notification webhook must be a loopback HTTP URL without credentials or query"
            );
            ensure!(
                destinations.len() < MAX_DESTINATIONS,
                "configure up to 16 notification destinations"
            );
            ensure!(
                !destinations.contains_key(name),
                "duplicate notification destination name"
            );
            destinations.insert(
                name.to_owned(),
                Destination {
                    endpoint,
                    secret: None,
                    secret_source: None,
                    loopback: true,
                },
            );
        }
        for entry in self.secret_envs {
            let (name, var) = split_pair(&entry, "--notify-secret-env NAME=ENV_VAR")?;
            let dest = destinations
                .get_mut(name)
                .context("signing secret does not match any --notify-webhook destination")?;
            ensure!(
                !dest.loopback,
                "loopback test webhooks cannot use signing secrets"
            );
            ensure!(
                dest.secret_source.is_none(),
                "duplicate signing secret for notification destination"
            );
            ensure!(
                !var.is_empty()
                    && var.len() <= 128
                    && var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "invalid notification secret environment variable"
            );
            let value = std::env::var(var)
                .context("notification secret environment variable is unavailable")?;
            ensure!(
                !value.is_empty() && value.len() <= 4096,
                "invalid notification signing secret"
            );
            dest.secret = Some(value.into_bytes());
            dest.secret_source = Some(var.to_owned());
        }
        Ok(Some(Notifier { destinations }))
    }
}

fn split_pair<'a>(raw: &'a str, usage: &str) -> Result<(&'a str, &'a str)> {
    let (name, value) = raw
        .split_once('=')
        .with_context(|| format!("use {usage}"))?;
    ensure!(valid(name), "invalid notification destination name");
    ensure!(!value.is_empty(), "use {usage}");
    Ok((name, value))
}

impl Notifier {
    pub fn summaries(&self) -> Vec<DestinationSummary> {
        self.destinations
            .iter()
            .map(|(name, dest)| DestinationSummary {
                name: name.clone(),
                endpoint: dest.endpoint.as_str().to_owned(),
                signed: dest.secret.is_some(),
                loopback_test: dest.loopback,
            })
            .collect()
    }

    pub fn binding(&self, name: &str) -> Option<String> {
        let dest = self.destinations.get(name)?;
        Some(format!(
            "{}|{}",
            dest.endpoint.as_str(),
            dest.secret_source.as_deref().unwrap_or_default()
        ))
    }

    pub fn bindings(&self) -> Vec<(String, String)> {
        self.destinations
            .keys()
            .filter_map(|name| self.binding(name).map(|b| (name.clone(), b)))
            .collect()
    }

    pub fn access(&self, name: &str) -> Result<String> {
        let dest = self
            .destinations
            .get(name)
            .context("notification destination is not configured")?;
        Ok(match &dest.secret_source {
            Some(var) => format!("HMAC-SHA256 signing from {var}"),
            None => "unsigned JSON POST".into(),
        })
    }

    pub async fn send(
        &self,
        destination: &str,
        delivery_id: &str,
        payload: &Value,
    ) -> Result<String> {
        let dest = self
            .destinations
            .get(destination)
            .context("notification destination is not configured")?;
        let body = serde_json::to_vec(payload)?;
        let client = if dest.loopback {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(10))
                .user_agent("Meowfik-Notify")
                .build()?
        } else {
            web_fetch::pinned_client(&dest.endpoint, Duration::from_secs(10)).await?
        };
        let mut request = client
            .post(dest.endpoint.clone())
            .header("content-type", "application/json")
            .header("user-agent", "Meowfik-Notify")
            .header("x-meowfik-delivery-id", delivery_id);
        if let Some(secret) = &dest.secret {
            let signature = format!("sha256={}", hmac_sha256(secret, &body));
            let mut value = HeaderValue::from_str(&signature)?;
            value.set_sensitive(true);
            request = request.header("x-meowfik-signature", value);
        }
        let mut response =
            request.body(body).send().await.map_err(|error| {
                anyhow::anyhow!("webhook transport error: {}", error.without_url())
            })?;
        let status = response.status();
        let mut reply = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            let take = MAX_RESPONSE.saturating_sub(reply.len()).min(chunk.len());
            reply.extend_from_slice(&chunk[..take]);
            if reply.len() >= MAX_RESPONSE {
                break;
            }
        }
        if status.is_success() {
            return Ok(format!("HTTP {status}"));
        }
        let detail = clean(&String::from_utf8_lossy(&reply));
        let snippet = &detail[..detail.floor_char_boundary(detail.len().min(200))];
        if snippet.is_empty() {
            bail!("webhook returned HTTP {status}");
        }
        bail!("webhook returned HTTP {status}: {snippet}");
    }
}

pub(super) async fn enroll(
    server: &gateway::Server,
    run: &str,
    thread: &str,
    args: &str,
) -> Result<String> {
    let notifier = server
        .notifier
        .as_ref()
        .context("start the gateway with --notify-webhook to subscribe to notifications")?;
    let words = args.split_whitespace().take(5).collect::<Vec<_>>();
    let (["subscribe", name, destination] | ["subscribe", name, destination, _]) = words.as_slice()
    else {
        bail!("use /notify subscribe NAME DESTINATION [SCHEDULE]");
    };
    let schedule_filter = words.get(3).copied();
    ensure!(
        valid(name) && valid(destination) && schedule_filter.is_none_or(valid),
        "use valid subscription, destination and schedule names"
    );
    let binding = notifier
        .binding(destination)
        .context("notification destination is not configured")?;
    let summary = notifier
        .summaries()
        .into_iter()
        .find(|item| item.name == *destination)
        .context("notification destination is not configured")?;
    let scope = schedule_filter.map_or_else(
        || "all future inbox notices for this device".into(),
        |schedule| format!("future inbox notices from schedule {schedule}"),
    );
    server.db.request(
        run,
        json!({
            "path": name,
            "destination": destination,
            "schedule": schedule_filter,
            "diff": format!(
                "Deliver private inbox notices to webhook {destination}\nPOST {} with {}\nScope: {scope}\nWarning: notice summaries leave the gateway. Redirects are disabled.\nFailed deliveries stay recorded without automatic retry.",
                summary.endpoint,
                notifier.access(destination)?
            ),
        }),
    )?;
    while !server.db.approval_ready(run)? {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let message = server.db.enroll_notification_subscription(
        run,
        thread,
        name,
        destination,
        &binding,
        schedule_filter,
        crate::now(),
    )?;
    server.wake_notifications();
    Ok(message)
}

pub(super) fn dispatch(server: &gateway::Server) -> Result<()> {
    let Some(notifier) = server.notifier.clone() else {
        return Ok(());
    };
    let bindings = notifier.bindings();
    let Some(job) = server.db.claim_due_delivery(&bindings, crate::now())? else {
        return Ok(());
    };
    let server = server.clone();
    tokio::spawn(async move {
        let stopped = async {
            while server.db.delivery_active(&job.delivery_id).unwrap_or(false) {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        let result = tokio::select! {
            biased;
            _ = stopped => return,
            outcome = notifier.send(&job.destination, &job.delivery_id, &job.payload) => outcome,
        };
        if let Err(error) = server
            .db
            .finish_delivery(&job.delivery_id, result, crate::now())
        {
            eprintln!(
                "Could not record notification delivery {}: {error}",
                job.delivery_id
            );
        }
        server.wake_notifications();
    });
    Ok(())
}

/// Standard RFC 2104 HMAC-SHA256 returned as lowercase hex.
pub(super) fn hmac_sha256(key: &[u8], message: &[u8]) -> String {
    const BLOCK: usize = 64;
    let mut k_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let hashed = Sha256::digest(key);
        k_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    format!("{:x}", outer.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc_4231_test_case_2() {
        let got = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            got,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn hmac_sha256_handles_keys_longer_than_block_size() {
        let key = [0xaau8; 131];
        let got = hmac_sha256(
            &key,
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            got,
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn options_reject_loopback_secret_and_insecure_remote_urls() {
        let bad_remote = NotifyOptions {
            webhooks: vec!["ops=http://example.com/hook".into()],
            test_webhooks: vec![],
            secret_envs: vec![],
        };
        assert!(bad_remote.open().is_err());

        let bad_loopback_secret = NotifyOptions {
            webhooks: vec![],
            test_webhooks: vec!["local=http://127.0.0.1:9999/hook".into()],
            secret_envs: vec!["local=PATH".into()],
        };
        assert!(bad_loopback_secret.open().is_err());
    }
}
