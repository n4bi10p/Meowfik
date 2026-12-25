use super::*;
mod discovery;
use std::{collections::BTreeMap, sync::Arc};

pub struct Registry {
    default: Route,
    discovery: std::sync::RwLock<discovery::Cache>,
    discovery_gate: tokio::sync::Mutex<()>,
    profiles: BTreeMap<String, Route>,
    pub daily_output_tokens: Option<u32>,
    pub daily_spend_microusd: Option<u64>,
}

#[derive(Clone)]
pub struct Route {
    pub key: String,
    pub revision: String,
    legacy: String,
    pub provider: Option<Arc<agent::Provider>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub thread: String,
    pub worker: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub target: Target,
    pub profile: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Choice {
    pub profile: Option<String>,
    pub model: String,
    pub provider: providers::Kind,
    pub origin: String,
    pub tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Catalog {
    pub active: Option<Choice>,
    pub default: Option<Choice>,
    pub selected: Option<String>,
    pub stale: bool,
    pub profiles: Vec<Choice>,
    pub revision: Option<String>,
    #[serde(default)]
    pub discovery_notes: Vec<String>,
}

pub const CHANGED: &str = "Model selection changed. Check the model and send again.";

pub fn uses_model(text: &str) -> bool {
    if let Some(("/delegate", arguments)) = text.trim().split_once(' ')
        && arguments.trim() == "list"
    {
        return false;
    }
    text.split_whitespace()
        .next()
        .is_some_and(|verb| !verb.starts_with('/') || matches!(verb, "/skill" | "/delegate"))
}

impl Catalog {
    pub fn label(&self) -> String {
        if self.stale {
            return "Select a model profile".into();
        }
        let Some(model) = &self.active else {
            return "Tools only".into();
        };
        let label = clean(&model.model);
        match &model.profile {
            Some(profile) => format!("{label} · {profile}"),
            None => label,
        }
    }

    pub fn display(&self) -> String {
        let next = match (&self.active, &self.selected) {
            (Some(model), Some(name)) => format!(
                "Next turn · {name} · {} · {}",
                clean(&model.model),
                model.origin
            ),
            (Some(model), None) => format!(
                "Next turn · gateway default · {} · {}",
                clean(&model.model),
                model.origin
            ),
            (None, Some(name)) => format!(
                "Profile {name} changed or is unavailable. Select a profile or reset to default."
            ),
            (None, None) => "Next turn · tools only".into(),
        };
        let mut lines = vec![next];
        if !self.profiles.is_empty() {
            lines.push("Enrolled profiles".into());
            lines.extend(self.profiles.iter().map(|model| {
                format!(
                    "{} · {} · {}{}",
                    model.profile.as_deref().unwrap_or_default(),
                    clean(&model.model),
                    model.origin,
                    if model.unavailable.is_some() {
                        " · unavailable for chat"
                    } else if model.tools {
                        ""
                    } else {
                        " · chat only"
                    }
                )
            }));
        }
        lines.extend(
            self.discovery_notes
                .iter()
                .map(|note| format!("Discovery · {}", clean(note))),
        );
        lines.join("\n")
    }
}

impl Route {
    fn hosted(config: providers::Config, client: &reqwest::Client) -> Self {
        Self {
            key: config.route(),
            revision: uuid(),
            legacy: config.legacy_route(),
            provider: Some(Arc::new(agent::Provider::new(config, client.clone()))),
        }
    }

    fn choice(&self) -> Option<Choice> {
        let config = &self.provider.as_ref()?.config;
        Some(Choice {
            profile: config.profile.clone(),
            model: config.model.clone(),
            provider: config.kind,
            origin: config.url.origin().ascii_serialization(),
            tools: config.tools_enabled,
            unavailable: None,
        })
    }
}

impl Registry {
    pub fn load(options: providers::Options, mut enrolled: Vec<String>) -> Result<Self> {
        let mut default = options.clone().load()?;
        if let Some(name) = default.as_ref().and_then(|p| p.profile.as_deref()) {
            enrolled.retain(|extra| extra != name);
        }
        let mut extras = options.load_enrolled(enrolled)?;
        let configs = || default.iter().chain(&extras);
        let output = configs().filter_map(|c| c.daily_output_tokens).min();
        let spend = configs().filter_map(|c| c.daily_spend_microusd).min();
        ensure!(
            spend.is_none() || configs().all(|c| c.pricing.is_some()),
            "all enrolled providers require pricing when the gateway has a daily spend limit"
        );
        for config in default.iter_mut().chain(&mut extras) {
            config.daily_output_tokens = output;
            config.daily_spend_microusd = spend;
        }
        let client = (!extras.is_empty() || default.is_some())
            .then(http)
            .transpose()?;
        let default = match default {
            Some(config) => Route::hosted(
                config,
                client.as_ref().context("inference transport unavailable")?,
            ),
            None => Route {
                key: "offline".into(),
                revision: uuid(),
                legacy: "offline".into(),
                provider: None,
            },
        };
        let mut profiles = BTreeMap::new();
        for config in extras {
            let name = config
                .profile
                .clone()
                .context("missing enrolled profile name")?;
            profiles.insert(
                name,
                Route::hosted(
                    config,
                    client.as_ref().context("inference transport unavailable")?,
                ),
            );
        }
        Ok(Self {
            default,
            discovery: Default::default(),
            discovery_gate: Default::default(),
            profiles,
            daily_output_tokens: output,
            daily_spend_microusd: spend,
        })
    }

    pub fn default(&self) -> &Route {
        &self.default
    }

    pub fn named(&self, name: &str) -> Option<Route> {
        if self
            .default
            .provider
            .as_ref()
            .and_then(|p| p.config.profile.as_deref())
            == Some(name)
        {
            Some(self.default.clone())
        } else {
            self.profiles
                .get(name)
                .cloned()
                .or_else(|| self.discovery.read().unwrap().current.get(name).cloned())
        }
    }

    pub fn route(&self, key: &str) -> Option<Route> {
        std::iter::once(&self.default)
            .chain(self.profiles.values())
            .find(|route| route.key == key || route.legacy == key)
            .cloned()
            .or_else(|| self.discovery.read().unwrap().routes.get(key).cloned())
    }

    pub fn catalog(&self, selection: Option<store::ModelSelection>) -> Catalog {
        let active = match &selection {
            Some(selected) => self
                .named(&selected.profile)
                .filter(|route| route.key == selected.route),
            None => Some(self.default.clone()),
        };
        let mut profiles: Vec<_> = self
            .default
            .choice()
            .filter(|choice| choice.profile.is_some())
            .into_iter()
            .chain(self.profiles.values().filter_map(Route::choice))
            .collect();
        let cache = self.discovery.read().unwrap();
        profiles.extend(cache.current.values().filter_map(Route::choice));
        profiles.extend(cache.unavailable.values().cloned());
        Catalog {
            active: active.as_ref().and_then(Route::choice),
            revision: active.as_ref().map(|route| route.revision.clone()),
            discovery_notes: cache.notes.clone(),
            default: self.default.choice(),
            stale: active.is_none(),
            selected: selection.map(|s| s.profile),
            profiles,
        }
    }
}
