use super::*;
use futures_util::StreamExt;
use std::{collections::BTreeSet, time::Instant};

const MAX_MODELS: usize = 4096;
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Cache {
    pub current: BTreeMap<String, Route>,
    // Retain accepted routes for queued turns even if a provider delists a model.
    pub routes: BTreeMap<String, Route>,
    pub notes: Vec<String>,
    pub unavailable: BTreeMap<String, Choice>,
    checked: Option<Instant>,
}

async fn list(config: &providers::Config) -> Result<Vec<String>> {
    let client = http()?;
    let mut url = config.models_url.clone();
    let mut ids = BTreeSet::new();
    let mut bytes = 0;
    for _ in 0..16 {
        let mut request = client.get(url.clone());
        if let Some(key) = &config.key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("model list connection failed"))?;
        ensure!(
            response.status().is_success(),
            "model list returned HTTP {}",
            response.status().as_u16()
        );
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| anyhow::anyhow!("model list read failed"))?;
            bytes += chunk.len();
            ensure!(bytes <= MAX_BYTES, "model list exceeds 2 MiB");
            body.extend_from_slice(&chunk);
        }
        let page: Value = serde_json::from_slice(&body)
            .map_err(|_| anyhow::anyhow!("invalid model list JSON"))?;
        let data = page["data"]
            .as_array()
            .context("model list needs a data array")?;
        for entry in data {
            let id = entry["id"]
                .as_str()
                .context("model list entry needs an ID")?;
            ensure!(
                !id.is_empty() && id.len() <= 256 && id.bytes().all(|b| b.is_ascii_graphic()),
                "invalid model list ID"
            );
            ids.insert(id.to_owned());
            ensure!(ids.len() <= MAX_MODELS, "model list exceeds 4096 entries");
        }
        if page["has_more"] != true {
            return Ok(ids.into_iter().collect());
        }
        let after = page["last_id"]
            .as_str()
            .filter(|id| ids.contains(*id))
            .context("invalid model list pagination")?;
        url = config.models_url.clone();
        url.query_pairs_mut().append_pair("after", after);
    }
    bail!("model list exceeds 16 pages")
}

impl Registry {
    pub async fn discover(&self, force: bool) {
        let _gate = self.discovery_gate.lock().await;
        let elapsed = self.discovery.read().unwrap().checked.map(|t| t.elapsed());
        // Coalesce requests, including repeated explicit refreshes.
        if elapsed.is_some_and(|age| age < Duration::from_secs(if force { 2 } else { 60 })) {
            return;
        }
        let mut sources = BTreeMap::new();
        for route in std::iter::once(&self.default).chain(self.profiles.values()) {
            if let Some(provider) = &route.provider {
                let config = &provider.config;
                let key = hash(&format!("{}|{:?}", config.models_url, config.key));
                sources.entry(key).or_insert_with(|| config.clone());
            }
        }
        let results =
            futures_util::future::join_all(sources.into_values().map(|config| async move {
                let result = tokio::time::timeout(Duration::from_secs(8), list(&config))
                    .await
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("model list timed out")));
                (config, result)
            }))
            .await;
        let transport = http().ok();
        let mut cache = self.discovery.write().unwrap();
        let mut current = BTreeMap::new();
        let mut unavailable = BTreeMap::new();
        let mut notes = Vec::new();
        for (config, result) in results {
            let ids = match result {
                Ok(ids) => ids,
                Err(error) => {
                    notes.push(format!(
                        "{}: {error}; keeping configured and cached models",
                        config.models_url.origin().ascii_serialization()
                    ));
                    // Preserve only this source's previous catalog on failure.
                    for (name, route) in &cache.current {
                        if route.provider.as_ref().is_some_and(|p| {
                            p.config.models_url == config.models_url && p.config.key == config.key
                        }) {
                            current.insert(name.clone(), route.clone());
                        }
                    }
                    for (name, choice) in &cache.unavailable {
                        if choice.origin == config.url.origin().ascii_serialization() {
                            unavailable.insert(name.clone(), choice.clone());
                        }
                    }
                    continue;
                }
            };
            for model in ids {
                let already_configured = std::iter::once(&self.default)
                    .chain(self.profiles.values())
                    .any(|r| {
                        r.provider.as_ref().is_some_and(|p| {
                            p.config.url == config.url
                                && p.config.key == config.key
                                && p.config.model == model
                        })
                    });
                if already_configured {
                    continue;
                }
                if current.len() + unavailable.len() >= MAX_MODELS {
                    notes.push("Discovery cache limit reached".into());
                    break;
                }
                let mut next = config.clone();
                next.model = model;
                // Never reuse another model's pricing or reasoning setting.
                next.pricing = None;
                next.clear_reasoning();
                let name = format!(
                    "model-{}",
                    &hash(&format!("{}|{:?}|{}", next.url, next.key, next.model))[..20]
                );
                if self.profiles.contains_key(&name)
                    || self
                        .default
                        .provider
                        .as_ref()
                        .and_then(|p| p.config.profile.as_deref())
                        == Some(&name)
                {
                    continue;
                }
                next.profile = Some(name.clone());
                let media = match config.kind {
                    providers::Kind::Muse => [
                        "muse-image-",
                        "muse-video-",
                        "muse-realtime-voice-",
                        "muse-voice-transcribe-",
                        "sam-",
                    ]
                    .iter()
                    .any(|prefix| next.model.starts_with(prefix)),
                    providers::Kind::Openai => {
                        [
                            "gpt-image-",
                            "dall-e-",
                            "whisper-",
                            "tts-",
                            "text-embedding-",
                        ]
                        .iter()
                        .any(|prefix| next.model.starts_with(prefix))
                            || next.model.contains("realtime")
                            || next.model.contains("transcribe")
                            || next.model.contains("-tts")
                    }
                    _ => false,
                };
                let blocked = if media {
                    Some("Requires a media adapter".to_owned())
                } else if self.daily_spend_microusd.is_some() {
                    Some("Enroll a model-specific pricing profile first".to_owned())
                } else {
                    None
                };
                if let Some(reason) = blocked {
                    unavailable.insert(
                        name.clone(),
                        Choice {
                            profile: Some(name),
                            model: next.model,
                            provider: next.kind,
                            origin: next.url.origin().ascii_serialization(),
                            tools: false,
                            unavailable: Some(reason),
                        },
                    );
                    continue;
                }
                let route_key = next.route();
                let route = match cache.routes.get(&route_key) {
                    Some(route) => route.clone(),
                    None if cache.routes.len() >= MAX_MODELS * 2 => {
                        notes.push("Discovery history limit reached; restart the gateway to accept new model IDs".into());
                        continue;
                    }
                    None => match &transport {
                        Some(client) => Route::hosted(next, client),
                        None => {
                            notes.push("Model discovery transport unavailable".into());
                            continue;
                        }
                    },
                };
                cache.routes.insert(route.key.clone(), route.clone());
                current.insert(name, route);
            }
        }
        cache.current = current;
        cache.unavailable = unavailable;
        cache.notes = notes;
        cache.checked = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::Query,
        http::{HeaderMap, StatusCode},
        routing::get,
    };
    use clap::Parser;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Parser)]
    struct Flags {
        #[command(flatten)]
        options: providers::Options,
    }

    fn registry(url: &str) -> Registry {
        Registry::load(
            Flags::parse_from([
                "test",
                "--provider",
                "custom",
                "--model",
                "configured",
                "--endpoint",
                url,
                "--no-api-key",
            ])
            .options,
            vec![],
        )
        .unwrap()
    }

    #[tokio::test]
    async fn discovery_caches_routes_and_keeps_last_catalog_on_failure() {
        let calls = Arc::new(AtomicUsize::new(0));
        let fail = Arc::new(AtomicBool::new(false));
        let (count, failed) = (calls.clone(), fail.clone());
        let app = Router::new().route("/v1/models", get(move || {
            let (count, failed) = (count.clone(), failed.clone());
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                if failed.load(Ordering::SeqCst) { return (StatusCode::UNAUTHORIZED, Json(json!({"error":"must not echo me"}))); }
                (StatusCode::OK, Json(json!({"data":[{"id":"configured"},{"id":"vendor/ember:free"},{"id":"vendor/ember:free"}]})))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let registry = registry(&url);
        registry.discover(false).await;
        let catalog = registry.catalog(None);
        assert_eq!(catalog.profiles.len(), 1);
        assert_eq!(catalog.profiles[0].model, "vendor/ember:free");
        let name = catalog.profiles[0].profile.as_deref().unwrap();
        let selected = registry.named(name).unwrap();
        assert_eq!(
            selected.provider.as_ref().unwrap().config.model,
            "vendor/ember:free"
        );
        assert!(registry.route(&selected.key).is_some());
        registry.discover(false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(registry.named(name).unwrap().revision, selected.revision);
        fail.store(true, Ordering::SeqCst);
        registry.discovery.write().unwrap().checked = None;
        registry.discover(false).await;
        assert_eq!(registry.named(name).unwrap().revision, selected.revision);
        let notes = registry.catalog(None).discovery_notes.join(" ");
        assert!(notes.contains("401") && !notes.contains("must not echo me"));
        server.abort();
    }

    #[tokio::test]
    async fn model_list_auth_pagination_and_invalid_ids() {
        let app = Router::new()
            .route(
                "/v1/models",
                get(
                    |headers: HeaderMap, Query(query): Query<BTreeMap<String, String>>| async move {
                        assert_eq!(headers["authorization"], "Bearer fixture-key");
                        Json(if query.contains_key("after") {
                            json!({"data":[{"id":"second"}],"has_more":false})
                        } else {
                            json!({"data":[{"id":"first"}],"has_more":true,"last_id":"first"})
                        })
                    },
                ),
            )
            .route(
                "/bad/models",
                get(|| async { Json(json!({"data":[{"id":"bad\nID"}]})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let registry = registry(&format!("{base}/v1/chat/completions"));
        let mut config = registry.default.provider.as_ref().unwrap().config.clone();
        config.key = Some("fixture-key".into());
        assert_eq!(list(&config).await.unwrap(), vec!["first", "second"]);
        config.models_url = format!("{base}/bad/models").parse().unwrap();
        assert!(
            list(&config)
                .await
                .unwrap_err()
                .to_string()
                .contains("invalid model list ID")
        );
        server.abort();
    }

    #[tokio::test]
    async fn media_models_are_visible_but_not_selectable_and_pricing_is_not_inherited() {
        let app = Router::new().route(
            "/models",
            get(|| async {
                Json(json!({"data":[{"id":"muse-ember-1.1"},{"id":"muse-image-2.0"}]}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/chat/completions", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut registry = registry(&url);
        let provider = Arc::get_mut(registry.default.provider.as_mut().unwrap()).unwrap();
        provider.config.kind = providers::Kind::Muse;
        provider.config.pricing = Some(serde_json::from_value(json!({"input_token_ceiling":131072,"input_microusd_per_million":100,"output_microusd_per_million":100})).unwrap());
        registry.discover(false).await;
        let catalog = registry.catalog(None);
        let image = catalog
            .profiles
            .iter()
            .find(|c| c.model == "muse-image-2.0")
            .unwrap();
        assert!(image.unavailable.is_some());
        assert!(registry.named(image.profile.as_deref().unwrap()).is_none());
        let ember = catalog
            .profiles
            .iter()
            .find(|c| c.model == "muse-ember-1.1")
            .unwrap();
        assert!(
            registry
                .named(ember.profile.as_deref().unwrap())
                .unwrap()
                .provider
                .as_ref()
                .unwrap()
                .config
                .pricing
                .is_none()
        );
        // Removed entries disappear from selection but accepted queued routes remain available.
        let route = registry.named(ember.profile.as_deref().unwrap()).unwrap();
        registry.discovery.write().unwrap().current.clear();
        assert!(registry.named(ember.profile.as_deref().unwrap()).is_none());
        assert!(registry.route(&route.key).is_some());
        registry.daily_spend_microusd = Some(100);
        registry.discovery.write().unwrap().checked = None;
        registry.discover(false).await;
        let catalog = registry.catalog(None);
        assert!(
            catalog
                .profiles
                .iter()
                .find(|c| c.model == "muse-ember-1.1")
                .unwrap()
                .unavailable
                .as_deref()
                .unwrap()
                .contains("pricing")
        );
        server.abort();
    }
}
