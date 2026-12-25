use super::*;
use std::{
    fs::OpenOptions,
    io::{IsTerminal, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
};

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Openrouter,
    Openai,
    Deepseek,
    Muse,
    Custom,
    Offline,
}

impl Kind {
    fn preset(self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::Openrouter => Some((
                "https://openrouter.ai/api/v1/chat/completions",
                "openrouter/auto",
                "OPENROUTER_API_KEY",
            )),
            Self::Openai => Some((
                "https://api.openai.com/v1/chat/completions",
                "gpt-5.4-mini",
                "OPENAI_API_KEY",
            )),
            Self::Deepseek => Some((
                "https://api.deepseek.com/chat/completions",
                "deepseek-flash",
                "DEEPSEEK_API_KEY",
            )),
            Self::Muse => Some((
                "https://api.meta.ai/v1/chat/completions",
                "muse-spark-1.3",
                "MODEL_API_KEY",
            )),
            Self::Custom | Self::Offline => None,
        }
    }

    pub fn catalog() -> Value {
        json!(
            [Self::Openrouter, Self::Openai, Self::Deepseek, Self::Muse].map(|kind| {
                let (endpoint, model, key_env) = kind.preset().expect("built-in provider");
                json!({"provider":kind,"endpoint":endpoint,"default_model":model,"key_env":key_env})
            })
        )
    }
}

#[derive(Clone, Copy, clap::ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

#[derive(clap::Args, Clone, Default)]
pub struct Options {
    /// Read named inference settings from a trusted TOML file.
    #[arg(long, conflicts_with = "endpoint")]
    inference_config: Option<PathBuf>,
    /// Select a profile from the inference configuration.
    #[arg(long)]
    inference_profile: Option<String>,
    /// Inference service. Defaults to custom if an endpoint is set.
    #[arg(long, value_enum)]
    provider: Option<Kind>,
    /// Override the provider's model ID.
    #[arg(long)]
    model: Option<String>,
    /// Full Chat Completions URL for the custom provider.
    #[arg(long)]
    endpoint: Option<String>,
    /// Override the model-list URL for a nonstandard compatible endpoint.
    #[arg(long)]
    models_endpoint: Option<String>,
    /// Prompt for an API key without echoing or storing it.
    #[arg(long, conflicts_with_all = ["no_api_key", "api_key_file"])]
    prompt_key: bool,
    /// Read an API key from a private regular file.
    #[arg(long, conflicts_with = "no_api_key")]
    api_key_file: Option<PathBuf>,
    /// Send requests without Authorization, for a custom provider.
    #[arg(long)]
    no_api_key: bool,
    /// Limit generated tokens per model request.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=16384))]
    max_output_tokens: Option<u32>,
    /// Limit serialized message and tool-schema bytes per inference request.
    #[arg(long,value_parser = clap::value_parser!(u32).range(8192..=262144))]
    context_bytes: Option<u32>,
    /// Cap generated tokens across all gateway runs per UTC day.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000_000))]
    daily_output_tokens: Option<u32>,
    /// Allow up to this many inference requests per turn.
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=12))]
    max_steps: Option<u8>,
    /// Disable model tool calls. Explicit CLI tools are still available.
    #[arg(long)]
    no_model_tools: bool,
    /// Omit stream_options for endpoints that do not support it.
    #[arg(long)]
    no_stream_usage: bool,
    /// Muse reasoning budget. Omit to use the selected model's default.
    #[arg(long, value_enum)]
    reasoning_effort: Option<ReasoningEffort>,
    #[arg(skip)]
    enrolled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profiles {
    default_profile: Option<String>,
    profiles: std::collections::BTreeMap<String, Profile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    provider: Kind,
    model: Option<String>,
    endpoint: Option<String>,
    models_endpoint: Option<String>,
    key_env: Option<String>,
    key_file: Option<PathBuf>,
    max_output_tokens: Option<u32>,
    daily_output_tokens: Option<u32>,
    daily_spend_microusd: Option<u64>,
    pricing: Option<pricing::Pricing>,
    max_steps: Option<u8>,
    context_bytes: Option<u32>,
    #[serde(default)]
    no_api_key: bool,
    #[serde(default)]
    no_model_tools: bool,
    #[serde(default)]
    no_stream_usage: bool,
    reasoning_effort: Option<ReasoningEffort>,
}

fn read_profile(path: &Path, name: Option<String>) -> Result<(String, Profile)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .context("open inference configuration")?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 65536,
        "inference configuration must be a regular file of at most 64 KiB"
    );
    let mut text = String::new();
    file.take(65537).read_to_string(&mut text)?;
    ensure!(
        text.len() <= 65536,
        "inference configuration exceeds 64 KiB"
    );
    // Don't echo a config line to stderr. It might contain a misplaced key.
    let mut config: Profiles = toml::from_str(&text).map_err(|_| {
        anyhow::anyhow!("invalid inference configuration; expected a [profiles.NAME] table")
    })?;
    let name = name
        .or(config.default_profile)
        .unwrap_or_else(|| "default".into());
    ensure!(valid(&name), "invalid inference profile name");
    let mut profile = config
        .profiles
        .remove(&name)
        .context("inference profile does not exist")?;
    ensure!(
        !profile.no_api_key || profile.key_env.is_none() && profile.key_file.is_none(),
        "an unauthenticated profile cannot configure a key file or variable"
    );
    ensure!(
        profile.key_env.is_none() || profile.key_file.is_none(),
        "choose one key source per inference profile"
    );
    if let Some(var) = &profile.key_env {
        ensure!(
            !var.is_empty()
                && var.len() <= 128
                && var
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
            "key_env must name an uppercase environment variable"
        );
    }
    if let Some(file) = &mut profile.key_file
        && file.is_relative()
    {
        *file = path.parent().unwrap_or(Path::new(".")).join(&*file);
    }
    Ok((name, profile))
}

#[derive(Clone)]
pub struct Config {
    pub kind: Kind,
    pub profile: Option<String>,
    pub model: String,
    pub url: reqwest::Url,
    pub models_url: reqwest::Url,
    pub key: Option<String>,
    pub max_steps: u8,
    pub tools_enabled: bool,
    pub max_output_tokens: u32,
    pub context_bytes: u32,
    pub daily_output_tokens: Option<u32>,
    pub daily_spend_microusd: Option<u64>,
    pub pricing: Option<pricing::Pricing>,
    stream_usage: bool,
    reasoning_effort: Option<ReasoningEffort>,
}

impl Options {
    pub fn load_enrolled(&self, names: Vec<String>) -> Result<Vec<Config>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let unique = names.iter().collect::<std::collections::BTreeSet<_>>();
        ensure!(
            names.len() <= 8 && unique.len() == names.len() && names.iter().all(|name| valid(name)),
            "enroll up to eight distinct inference profile names"
        );
        let file = self
            .inference_config
            .clone()
            .or_else(|| std::env::var_os("MEOWFIK_INFERENCE_CONFIG").map(PathBuf::from))
            .context("--enable-inference-profile requires an inference configuration")?;
        ensure!(
            self.provider != Some(Kind::Offline),
            "offline mode cannot enroll hosted model profiles"
        );
        names
            .into_iter()
            .map(|name| {
                let options = Self {
                    inference_config: Some(file.clone()),
                    inference_profile: Some(name.clone()),
                    max_output_tokens: self.max_output_tokens,
                    context_bytes: self.context_bytes,
                    daily_output_tokens: self.daily_output_tokens,
                    max_steps: self.max_steps,
                    no_model_tools: self.no_model_tools,
                    no_stream_usage: self.no_stream_usage,
                    enrolled: true,
                    ..Self::default()
                };
                options
                    .resolve(
                        |key| std::env::var(key).ok(),
                        |_| bail!("enrolled profile needs its configured credential"),
                    )
                    .with_context(|| format!("enroll inference profile {name}"))?
                    .context("enrolled profiles must select a hosted provider")
            })
            .collect()
    }

    pub fn load(self) -> Result<Option<Config>> {
        self.resolve(
            |name| std::env::var(name).ok(),
            |prompt| {
                ensure!(
                    std::io::stdin().is_terminal(),
                    "provide a key with --api-key-file or the provider's key variable"
                );
                Ok(rpassword::prompt_password(prompt)?)
            },
        )
    }

    fn resolve(
        mut self,
        env: impl Fn(&str) -> Option<String>,
        read_key: impl FnOnce(&str) -> Result<String>,
    ) -> Result<Option<Config>> {
        let file = self
            .inference_config
            .take()
            .or_else(|| env("MEOWFIK_INFERENCE_CONFIG").map(PathBuf::from));
        let profile_name = self
            .inference_profile
            .take()
            .or_else(|| env("MEOWFIK_INFERENCE_PROFILE"));
        let mut named = None;
        let mut named_key_env = None;
        let mut daily_spend_microusd = None;
        let mut pricing = None;
        if let Some(file) = file {
            if self.provider == Some(Kind::Offline) {
                return Ok(None);
            }
            ensure!(
                self.provider.is_none() && self.endpoint.is_none(),
                "select a named profile or set a provider and endpoint directly"
            );
            let (name, profile) = read_profile(&file, profile_name)?;
            ensure!(
                !self.enrolled
                    || profile.provider != Kind::Custom
                    || profile.no_api_key
                    || profile.key_env.is_some()
                    || profile.key_file.is_some(),
                "enrolled custom profiles require an explicit key_env, key_file or no_api_key"
            );
            daily_spend_microusd = profile.daily_spend_microusd;
            pricing = profile.pricing;
            if let Some(price) = pricing {
                price.validate()?;
                let fixed_model = profile
                    .model
                    .as_deref()
                    .context("pricing requires an explicit profile model")?;
                ensure!(
                    self.model
                        .as_deref()
                        .is_none_or(|model| model == fixed_model),
                    "select a different pricing profile to change its model"
                );
                if profile.provider == Kind::Openrouter {
                    ensure!(
                        fixed_model.split_once('/').is_some_and(|(vendor, name)| {
                            vendor != "openrouter"
                                && !vendor.is_empty()
                                && !name.is_empty()
                                && !name.contains(':')
                        }),
                        "priced OpenRouter profiles require a fixed model without routing suffixes"
                    );
                }
            }
            ensure!(
                daily_spend_microusd
                    .is_none_or(|limit| pricing.is_some()
                        && (1..=pricing::MAX_DAILY_SPEND).contains(&limit)),
                "daily_spend_microusd requires a valid pricing table and positive budget"
            );
            named = Some(name);
            named_key_env = profile.key_env;
            self.provider = Some(profile.provider);
            self.endpoint = profile.endpoint;
            self.models_endpoint = self.models_endpoint.or(profile.models_endpoint);
            self.model = self.model.or(profile.model);
            self.api_key_file = self.api_key_file.or(profile.key_file);
            self.max_steps = self.max_steps.or(profile.max_steps);
            self.max_output_tokens = self.max_output_tokens.or(profile.max_output_tokens);
            self.context_bytes = self.context_bytes.or(profile.context_bytes);
            self.daily_output_tokens = self.daily_output_tokens.or(profile.daily_output_tokens);
            self.no_api_key |= profile.no_api_key;
            self.no_model_tools |= profile.no_model_tools;
            self.no_stream_usage |= profile.no_stream_usage;
            self.reasoning_effort = self.reasoning_effort.or(profile.reasoning_effort);
        } else {
            ensure!(
                profile_name.is_none(),
                "select --inference-config before choosing an inference profile"
            );
        }
        let provider = match self.provider {
            Some(provider) => Some(provider),
            None => env("MEOWFIK_PROVIDER")
                .map(|name| clap::ValueEnum::from_str(&name, true).map_err(anyhow::Error::msg))
                .transpose()?,
        };
        if provider == Some(Kind::Offline) {
            return Ok(None);
        }
        let legacy = |name| if named.is_none() { env(name) } else { None };
        let custom_url = self.endpoint.or_else(|| legacy("MEOWFIK_ENDPOINT"));
        let override_model = self.model.or_else(|| legacy("MEOWFIK_MODEL"));
        let kind = match provider {
            Some(kind) => kind,
            None if custom_url.is_some() => Kind::Custom,
            None if self.prompt_key || self.api_key_file.is_some() => Kind::Openrouter,
            None if override_model.is_some() || self.no_api_key => {
                bail!("select --provider or set MEOWFIK_ENDPOINT for the configured model")
            }
            None => return Ok(None),
        };
        let preset = kind.preset();
        ensure!(
            self.reasoning_effort.is_none() || kind == Kind::Muse,
            "--reasoning-effort is currently supported by --provider muse"
        );
        let (url, model, key_env) = if let Some((url, model, key_env)) = preset {
            ensure!(
                custom_url.is_none(),
                "use --provider custom with an endpoint override"
            );
            ensure!(
                !self.no_api_key,
                "--no-api-key requires the custom provider"
            );
            (
                url.to_owned(),
                override_model.unwrap_or_else(|| model.into()),
                key_env,
            )
        } else {
            (
                custom_url.context("custom provider requires --endpoint or MEOWFIK_ENDPOINT")?,
                override_model.context("custom provider requires --model or MEOWFIK_MODEL")?,
                "MEOWFIK_API_KEY",
            )
        };
        let url = endpoint(&url)?;
        let models_url = match self.models_endpoint {
            Some(raw) => endpoint(&raw)?,
            None => {
                let mut list = url.clone();
                let path = url.path().trim_end_matches('/');
                let base = path
                    .strip_suffix("/chat/completions")
                    .unwrap_or_else(|| path.rsplit_once('/').map_or("", |(base, _)| base));
                list.set_path(&format!("{base}/models"));
                list
            }
        };
        ensure!(
            models_url.origin() == url.origin(),
            "model list must use the inference origin"
        );
        ensure!(
            !model.trim().is_empty() && model.len() <= 256 && !model.chars().any(char::is_control),
            "invalid model ID"
        );
        let max_steps = self.max_steps.unwrap_or(6);
        let max_output_tokens = self.max_output_tokens.unwrap_or(2048);
        let context_bytes = self.context_bytes.unwrap_or(128 * 1024);
        ensure!(
            (1..=12).contains(&max_steps)
                && (1..=16384).contains(&max_output_tokens)
                && (8192..=262144).contains(&context_bytes)
                && self
                    .daily_output_tokens
                    .is_none_or(|tokens| (1..=1_000_000_000).contains(&tokens)),
            "inference profile limits are out of range"
        );
        let key_env = named_key_env.as_deref().unwrap_or(key_env);
        let automatic_key = env(key_env).or_else(|| legacy("MEOWFIK_API_KEY"));
        let key = if self.no_api_key {
            None
        } else {
            let key = if self.prompt_key {
                read_key(&format!("{key_env} (hidden): "))?
            } else if let Some(path) = self.api_key_file {
                private_key(&path)?
            } else if let Some(key) = automatic_key {
                key
            } else {
                read_key(&format!(
                    "{key_env} (hidden, set {key_env} for unattended use): "
                ))?
            };
            let key = key.trim();
            ensure!(
                !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic()),
                "invalid API key"
            );
            Some(key.to_owned())
        };
        Ok(Some(Config {
            kind,
            profile: named,
            model,
            url,
            models_url,
            key,
            max_steps,
            max_output_tokens,
            context_bytes,
            daily_output_tokens: self.daily_output_tokens,
            daily_spend_microusd,
            pricing,
            tools_enabled: !self.no_model_tools,
            stream_usage: !self.no_stream_usage,
            reasoning_effort: self.reasoning_effort,
        }))
    }
}

impl Config {
    pub fn clear_reasoning(&mut self) {
        self.reasoning_effort = None;
    }
    pub fn legacy_route(&self) -> String {
        hash(
            &json!([
                self.kind,
                self.profile,
                self.model,
                self.url.as_str(),
                self.key
            ])
            .to_string(),
        )
    }

    pub fn route(&self) -> String {
        let mut settings = json!([
            self.legacy_route(),
            self.max_steps,
            self.max_output_tokens,
            self.context_bytes,
            self.daily_output_tokens,
            self.daily_spend_microusd,
            self.pricing,
            self.tools_enabled,
            self.stream_usage,
        ]);
        if let Some(effort) = self.reasoning_effort {
            settings
                .as_array_mut()
                .expect("route settings")
                .push(json!(effort));
        }
        format!("v2-{}", hash(&settings.to_string()))
    }
}

fn private_key(path: &Path) -> Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .context("open API key file")?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.mode() & 0o077 == 0 && meta.len() <= 4096,
        "API key file must be a small private regular file (0600)"
    );
    let mut key = String::new();
    file.take(4097).read_to_string(&mut key)?;
    ensure!(key.len() <= 4096, "API key is too large");
    Ok(key)
}

impl Config {
    pub fn request(&self, messages: &[Value], tools: Option<&Value>, output_limit: u32) -> Value {
        let mut request = json!({"model":self.model,"messages":messages,"stream":true});
        let token_field = if self.kind == Kind::Openai {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        request[token_field] = json!(output_limit);
        if let Some(effort) = self.reasoning_effort {
            request["reasoning_effort"] = json!(effort);
        }
        if self.stream_usage {
            request["stream_options"] = json!({"include_usage":true});
        }
        if let Some(tools) = tools.filter(|_| self.tools_enabled) {
            request["tools"] = tools.clone();
            if self.kind != Kind::Deepseek {
                request["parallel_tool_calls"] = json!(false);
            }
        }
        if self.kind == Kind::Deepseek {
            request["thinking"] = json!({"type":"disabled"});
        }
        if let Some(pricing) = self.pricing.filter(|_| self.kind == Kind::Openrouter) {
            request["provider"] = json!({"max_price":pricing.router_price_filter()});
        }
        request
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        options: Options,
    }

    fn options(args: &[&str]) -> Options {
        Cli::try_parse_from(std::iter::once("serve").chain(args.iter().copied()))
            .unwrap()
            .options
    }

    #[test]
    fn model_list_urls_keep_api_prefix_and_credentials_on_origin() {
        for (name, expected) in [
            ("muse", "https://api.meta.ai/v1/models"),
            ("openrouter", "https://openrouter.ai/api/v1/models"),
            ("deepseek", "https://api.deepseek.com/models"),
            ("openai", "https://api.openai.com/v1/models"),
        ] {
            let config = options(&["--provider", name])
                .resolve(
                    |key| key.ends_with("API_KEY").then(|| "fixture".into()),
                    |_| unreachable!(),
                )
                .unwrap()
                .unwrap();
            assert_eq!(config.models_url.as_str(), expected);
        }
        let custom = [
            "--provider",
            "custom",
            "--endpoint",
            "http://127.0.0.1/v2/generate",
            "--model",
            "fixture",
            "--no-api-key",
            "--models-endpoint",
            "http://127.0.0.1/catalog",
        ];
        let config = options(&custom)
            .resolve(|_| None, |_| unreachable!())
            .unwrap()
            .unwrap();
        assert_eq!(config.models_url.path(), "/catalog");
        let mut invalid = custom;
        invalid[8] = "https://elsewhere.invalid/models";
        assert!(
            options(&invalid)
                .resolve(|_| None, |_| unreachable!())
                .is_err()
        );
    }

    #[test]
    fn providers_resolve_defaults_and_wire_formats() {
        for (name, key_env, field) in [
            ("openrouter", "OPENROUTER_API_KEY", "max_tokens"),
            ("openai", "OPENAI_API_KEY", "max_completion_tokens"),
            ("deepseek", "DEEPSEEK_API_KEY", "max_tokens"),
            ("muse", "MODEL_API_KEY", "max_tokens"),
        ] {
            let config = options(&["--provider", name])
                .resolve(
                    |key| (key == key_env).then(|| "fixture".into()),
                    |_| panic!("unexpected prompt"),
                )
                .unwrap()
                .unwrap();
            assert_eq!(config.key.as_deref(), Some("fixture"));
            assert_eq!(
                config.model,
                Kind::catalog()
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|preset| preset["provider"] == name)
                    .unwrap()["default_model"]
            );
            let body = config.request(
                &[],
                Some(&json!([{"type":"function"}])),
                config.max_output_tokens,
            );
            assert_eq!(body[field], 2048);
            assert_eq!(body["stream_options"]["include_usage"], true);
            if name == "deepseek" {
                assert_eq!(body["thinking"]["type"], "disabled");
                assert!(body.get("parallel_tool_calls").is_none());
            } else {
                assert_eq!(body["parallel_tool_calls"], false);
            }
        }
    }

    #[test]
    fn muse_presets_profiles_and_reasoning_keep_their_credential_and_route() -> Result<()> {
        let load = |args: &[&str]| {
            options(args).resolve(
                |name| (name == "MODEL_API_KEY").then(|| "fixture-meta-key".into()),
                |_| bail!("missing test key"),
            )
        };
        let default = load(&["--provider", "muse"])?.unwrap();
        assert_eq!(
            default.url.as_str(),
            "https://api.meta.ai/v1/chat/completions"
        );
        assert_eq!(default.model, "muse-spark-1.3");
        assert!(
            default
                .request(&[], None, 2048)
                .get("reasoning_effort")
                .is_none()
        );
        let configured = load(&[
            "--provider",
            "muse",
            "--model",
            "muse-wonder-1.0",
            "--reasoning-effort",
            "max",
        ])?
        .unwrap();
        assert_eq!(
            configured.request(&[], None, 4096)["reasoning_effort"],
            "max"
        );
        assert_eq!(configured.request(&[], None, 4096)["max_tokens"], 4096);
        assert_ne!(default.route(), configured.route());
        let high = load(&["--provider", "muse", "--reasoning-effort", "high"])?.unwrap();
        assert_ne!(high.route(), default.route());
        assert!(load(&["--provider", "openai", "--reasoning-effort", "high"]).is_err());
        assert!(
            load(&[
                "--provider",
                "muse",
                "--endpoint",
                "https://example.org/infer"
            ])
            .is_err()
        );
        assert!(load(&["--provider", "muse", "--no-api-key"]).is_err());
        assert!(
            Cli::try_parse_from(["serve", "--provider", "muse", "--reasoning-effort", "none"])
                .is_err()
        );
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("inference.toml");
        std::fs::write(
            &file,
            "[profiles.ember]\nprovider='muse'\nmodel='muse-ember-1.1'\nreasoning_effort='low'\n",
        )?;
        let config = load(&[
            "--inference-config",
            file.to_str().unwrap(),
            "--inference-profile",
            "ember",
        ])?
        .unwrap();
        assert_eq!(config.key.as_deref(), Some("fixture-meta-key"));
        assert_eq!(config.request(&[], None, 2048)["reasoning_effort"], "low");
        Ok(())
    }

    #[tokio::test]
    async fn muse_stream_parses_fragmented_tool_arguments_and_reported_usage() -> Result<()> {
        use axum::{Json, Router, http::HeaderMap, routing::post};
        let api = Router::new().route("/v1/chat/completions", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["authorization"], "Bearer fixture-meta-key");
            assert_eq!(body["model"], "muse-spark-1.3");
            assert_eq!(body["max_tokens"], 2048);
            assert_eq!(body["reasoning_effort"], "low");
            assert_eq!(body["parallel_tool_calls"], false);
            assert_eq!(body["stream_options"]["include_usage"], true);
            let frames = [
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-meta","type":"function","function":{"name":"read","arguments":"{\"path\":"}}]},"finish_reason":null}]}),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"README.md\"}"}}]},"finish_reason":null}]}),
                json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
                json!({"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":24,"completion_tokens_details":{"reasoning_tokens":16}}}),
            ];
            let mut output = frames.into_iter().map(|frame| format!("data: {frame}\n\n")).collect::<String>();
            output.push_str("data: [DONE]\n\n");
            ([("content-type","text/event-stream")], output)
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/v1/chat/completions", listener.local_addr()?);
        let server = tokio::spawn(async { axum::serve(listener, api).await.unwrap() });
        let mut config = options(&["--provider", "muse", "--reasoning-effort", "low"])
            .resolve(
                |name| (name == "MODEL_API_KEY").then(|| "fixture-meta-key".into()),
                |_| bail!("missing test key"),
            )?
            .unwrap();
        // Replace only the test transport destination. Production presets remain pinned.
        config.url = endpoint.parse()?;
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("state");
        let db = Db::open(&home)?;
        rusqlite::Connection::open(home.join("gateway.sqlite3"))?.execute(
            "INSERT INTO runs(id,thread,device,request,digest,cursor,phase) VALUES('muse','muse','fixture','muse','fixture',0,'running')", [],
        )?;
        let reservation = db.reserve_inference("muse", &config)?;
        let provider = agent::Provider::new(config, reqwest::Client::new());
        let tools = json!([{"type":"function","function":{"name":"read","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}}]);
        let result = provider
            .stream(
                &[json!({"role":"user","content":"Read the README"})],
                Some(&tools),
                &db,
                "muse",
                &reservation,
                true,
            )
            .await?;
        assert_eq!(result.name, "read");
        assert_eq!(
            serde_json::from_str::<Value>(&result.args)?,
            json!({"path":"README.md"})
        );
        assert_eq!(result.usage, (Some(100), Some(24)));
        server.abort();
        Ok(())
    }

    #[test]
    fn endpoint_and_credential_require_an_explicit_destination() {
        let env = |name: &str| match name {
            "MEOWFIK_ENDPOINT" => Some("https://fixture.invalid/v1/chat/completions".into()),
            "MEOWFIK_MODEL" => Some("fixture-model".into()),
            "OPENAI_API_KEY" => Some("never-send".into()),
            _ => None,
        };
        assert!(
            options(&["--provider", "openai"])
                .resolve(env, |_| panic!("unexpected prompt"))
                .is_err()
        );
        let custom = options(&[
            "--model",
            "picked",
            "--no-api-key",
            "--no-model-tools",
            "--no-stream-usage",
        ])
        .resolve(env, |_| panic!("unexpected prompt"))
        .unwrap()
        .unwrap();
        assert_eq!(custom.model, "picked");
        assert!(custom.key.is_none());
        let body = custom.request(
            &[],
            Some(&json!([{"type":"function"}])),
            custom.max_output_tokens,
        );
        assert!(body.get("stream_options").is_none());
        assert!(body.get("tools").is_none());
        assert!(
            options(&[])
                .resolve(
                    |name| (name == "MEOWFIK_API_KEY").then(|| "orphan".into()),
                    |_| panic!("unexpected prompt")
                )
                .unwrap()
                .is_none()
        );
        assert!(
            options(&["--provider", "offline"])
                .resolve(env, |_| panic!("unexpected prompt"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn key_prompt_defaults_openrouter_and_honors_model_override() {
        let config = options(&[
            "--prompt-key",
            "--model",
            "vendor/model",
            "--max-steps",
            "3",
        ])
        .resolve(
            |_| None,
            |prompt| {
                assert!(prompt.contains("OPENROUTER_API_KEY"));
                Ok("fixture".into())
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(config.url.host_str(), Some("openrouter.ai"));
        assert_eq!(config.model, "vendor/model");
        assert_eq!(config.max_steps, 3);
    }

    #[test]
    fn priced_openrouter_profile_pins_its_model_and_caps_provider_rates() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("rates.toml");
        let profile = r#"
[profiles.default]
provider = "openrouter"
model = "vendor/fixture"
daily_spend_microusd = 1000000

[profiles.default.pricing]
input_token_ceiling = 4096
input_microusd_per_million = 125000
output_microusd_per_million = 2000000
"#;
        std::fs::write(&path, profile)?;
        let flags = ["--inference-config", path.to_str().context("fixture path")?];
        let load = |flags: &[&str]| {
            options(flags).resolve(
                |key| (key == "OPENROUTER_API_KEY").then(|| "fixture".into()),
                |_| unreachable!(),
            )
        };
        let config = load(&flags)?.context("priced fixture")?;
        let body = config.request(&[], None, 4);
        assert_eq!(
            body["provider"]["max_price"],
            json!({"prompt":0.125,"completion":2.0,"request":0})
        );
        assert!(load(&[flags[0], flags[1], "--model", "vendor/other"]).is_err());
        std::fs::write(&path, profile.replace("vendor/fixture", "openrouter/auto"))?;
        assert!(load(&flags).is_err());
        Ok(())
    }
    #[test]
    fn named_profiles_select_their_own_endpoint_and_key_source() -> Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("providers.toml");
        fs::write(
            &file,
            r#"
default_profile = "personal"

[profiles.personal]
provider = "openrouter"
model = "openrouter/auto"
key_env = "PERSONAL_MODEL_API_KEY"
daily_output_tokens = 100
max_steps = 4

[profiles.lab]
provider = "custom"
endpoint = "http://127.0.0.1:8090/v1/chat/completions"
model = "fixture-model"
key_file = "fixture.token"
no_model_tools = true
no_stream_usage = true
"#,
        )?;
        let fixture = dir.path().join("fixture.token");
        fs::write(&fixture, "fixture-key\n")?;
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o600))?;
        let filename = file.to_str().context("fixture file name")?;
        let env = |name: &str| match name {
            "PERSONAL_MODEL_API_KEY" => Some("personal-key".into()),
            "MEOWFIK_ENDPOINT" => Some("https://fixture.invalid/session".into()),
            "MEOWFIK_PROVIDER" => Some("custom".into()),
            "MEOWFIK_MODEL" => Some("stale".into()),
            "MEOWFIK_API_KEY" => Some("stale-key".into()),
            _ => None,
        };
        let personal = options(&["--inference-config", filename, "--max-steps", "3"])
            .resolve(env, |_| panic!("unexpected key prompt"))?
            .context("personal config")?;
        assert_eq!(personal.profile.as_deref(), Some("personal"));
        assert_eq!(personal.url.host_str(), Some("openrouter.ai"));
        assert_eq!(personal.key.as_deref(), Some("personal-key"));
        assert_eq!(personal.daily_output_tokens, Some(100));
        assert_eq!(personal.max_steps, 3);

        let lab = options(&["--inference-config", filename, "--inference-profile", "lab"])
            .resolve(env, |_| panic!("unexpected key prompt"))?
            .context("lab config")?;
        assert_eq!(lab.key.as_deref(), Some("fixture-key"));
        assert_eq!(lab.model, "fixture-model");
        assert!(!lab.tools_enabled && !lab.stream_usage);
        assert!(
            options(&["--inference-config", filename, "--provider", "offline"])
                .resolve(env, |_| panic!("unexpected key prompt"))?
                .is_none()
        );
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o644))?;
        assert!(
            options(&["--inference-config", filename, "--inference-profile", "lab"])
                .resolve(env, |_| panic!("unexpected key prompt"))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn enrolled_custom_profile_requires_an_explicit_credential_policy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("inference.toml");
        let custom = r#"
[profiles.lab]
provider = "custom"
endpoint = "http://127.0.0.1:8090/v1/chat/completions"
model = "fixture-model"
"#;
        std::fs::write(&file, custom)?;
        let filename = file.to_str().context("fixture file name")?;
        let opts = options(&[
            "--inference-config",
            filename,
            "--prompt-key",
            "--no-model-tools",
        ]);
        let failure = opts
            .load_enrolled(vec!["lab".into()])
            .err()
            .context("expected failure")?;
        assert!(
            format!("{failure:#}").contains("enrolled custom profiles require an explicit key_env")
        );
        std::fs::write(&file, format!("{custom}no_api_key = true\n"))?;
        let config = opts
            .load_enrolled(vec!["lab".into()])?
            .pop()
            .context("missing profile")?;
        assert!(config.key.is_none());
        assert!(!config.tools_enabled);
        Ok(())
    }
}
