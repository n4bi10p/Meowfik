//! Trusted MCP servers are explicitly registered by the operator. Each
//! approved call verifies the selected server's allowlisted schemas again.
mod remote;
mod resources;
use super::*;
use std::{
    collections::{BTreeMap, HashSet},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};
const VERSION: &str = "2025-06-18";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    namespace: Option<String>,
    command: Option<PathBuf>,
    #[serde(default)]
    args: Vec<String>,
    endpoint: Option<String>,
    token_env: Option<String>,
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default)]
    allow_resources: BTreeMap<String, String>,
}
struct Config {
    namespace: Option<String>,
    transport: Transport,
    allow: Vec<String>,
    allow_resources: BTreeMap<String, String>,
}
enum Transport {
    Stdio { command: PathBuf, args: Vec<String> },
    Http(remote::Endpoint),
}
struct Mcp {
    config: Config,
    tools: BTreeMap<String, Value>,
    resources: BTreeMap<String, String>,
}
pub struct Registry {
    servers: Vec<Mcp>,
    manual: BTreeMap<String, (usize, String)>,
    model: BTreeMap<String, (usize, String)>,
    resources: BTreeMap<String, (usize, String)>,
}

impl Registry {
    pub async fn load(paths: Vec<PathBuf>) -> Result<Self> {
        ensure!(
            (1..=8).contains(&paths.len()),
            "configure one to eight MCP servers"
        );
        let mut servers = Vec::new();
        let mut manual = BTreeMap::new();
        let mut model = BTreeMap::new();
        let mut resources = BTreeMap::new();
        let mut namespaces = HashSet::new();
        let multiple = paths.len() > 1;
        for path in paths {
            let server = Mcp::load(path).await?;
            if multiple {
                let name = server
                    .config
                    .namespace
                    .as_ref()
                    .context("multiple MCP servers need distinct namespaces")?;
                ensure!(namespaces.insert(name.clone()), "duplicate MCP namespace");
            }
            for name in server.tools.keys() {
                let (cli, wire) = if let Some(namespace) = &server.config.namespace {
                    (
                        format!("{namespace}.{name}"),
                        format!("{namespace}__{name}"),
                    )
                } else {
                    (name.clone(), name.clone())
                };
                ensure!(
                    wire.len() + 4 <= 64
                        && model.insert(wire, (servers.len(), name.clone())).is_none()
                        && manual.insert(cli, (servers.len(), name.clone())).is_none(),
                    "MCP tool name collision or length limit"
                );
                ensure!(model.len() <= 32, "combined MCP catalog exceeds 32 tools");
            }
            for (name, uri) in &server.config.allow_resources {
                let alias = server
                    .config
                    .namespace
                    .as_ref()
                    .map_or_else(|| name.clone(), |namespace| format!("{namespace}.{name}"));
                ensure!(
                    resources
                        .insert(alias, (servers.len(), uri.clone()))
                        .is_none()
                        && resources.len() <= 32,
                    "MCP resource name collision or combined limit exceeded"
                );
            }
            servers.push(server);
        }
        let registry = Self {
            servers,
            manual,
            model,
            resources,
        };
        ensure!(
            serde_json::to_vec(&registry.definitions())?.len() <= 48 * 1024,
            "combined MCP schemas exceed 48 KiB"
        );
        Ok(registry)
    }

    pub fn definitions(&self) -> Vec<Value> {
        let mut definitions = self
            .model
            .iter()
            .map(|(alias, (server, name))| {
                let tool = &self.servers[*server].tools[name];
                json!({"type":"function","function":{"name":format!("mcp_{alias}"),
                "description":tool["description"].as_str().unwrap_or("Requires explicit approval."),
                "parameters":tool["inputSchema"]}})
            })
            .collect::<Vec<_>>();
        if !self.resources.is_empty() {
            definitions.push(json!({"type":"function","function":{
                "name":"read_mcp_resource",
                "description":"Request approval to read an enrolled MCP text resource by its registered name.",
                "parameters":{"type":"object","required":["name"],"additionalProperties":false,
                    "properties":{"name":{"type":"string","enum":self.resources.keys().collect::<Vec<_>>()}}}
            }}));
        }
        definitions
    }

    pub async fn call_manual(&self, db: &Db, id: &str, name: &str, args: Value) -> Result<String> {
        let (server, tool) = self.manual.get(name).context("MCP tool not allowed")?;
        self.servers[*server].call(db, id, tool, args).await
    }

    pub async fn call_model(&self, db: &Db, id: &str, name: &str, args: Value) -> Result<String> {
        let (server, tool) = self.model.get(name).context("MCP tool not allowed")?;
        self.servers[*server].call(db, id, tool, args).await
    }
}

enum Session {
    Process(StdioSession),
    Http(remote::Session),
}

#[derive(Clone, Copy)]
enum Catalog {
    Tools,
    Resources,
}

impl Catalog {
    fn fields(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Tools => ("tools", "tools/list", "name"),
            Self::Resources => ("resources", "resources/list", "uri"),
        }
    }

    fn validate(self, item: &Value) -> bool {
        match self {
            Self::Tools => item["inputSchema"]["type"] == "object",
            Self::Resources => {
                item["name"].as_str().is_some_and(|name| !name.is_empty())
                    && item.to_string().len() <= 4096
            }
        }
    }
}

fn parse_reply(msg: Value, id: u8, method: &str) -> Result<Option<Value>> {
    ensure!(msg["jsonrpc"] == "2.0", "invalid MCP response");
    if msg.get("id").is_none()
        && matches!(
            msg["method"].as_str(),
            Some(
                "notifications/message"
                    | "notifications/tools/list_changed"
                    | "notifications/resources/list_changed"
            )
        )
    {
        return Ok(None);
    }
    ensure!(
        msg["id"] == id
            && msg.get("method").is_none()
            && msg.get("error").is_none()
            && msg["result"].is_object(),
        "MCP request {method} failed or unexpected message"
    );
    Ok(Some(msg["result"].clone()))
}

struct StdioSession {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl StdioSession {
    async fn send(&mut self, msg: Value) -> Result<()> {
        let mut data = serde_json::to_vec(&msg)?;
        data.push(b'\n');
        self.input.write_all(&data).await?;
        self.input.flush().await?;
        Ok(())
    }
    async fn rpc(&mut self, id: u8, method: &str, params: Value) -> Result<Value> {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        for _ in 0..16 {
            let mut line = Vec::new();
            (&mut self.output)
                .take(65537)
                .read_until(b'\n', &mut line)
                .await?;
            ensure!(
                line.len() <= 65536 && line.ends_with(b"\n"),
                "truncated or oversized MCP response"
            );
            if let Some(result) = parse_reply(serde_json::from_slice(&line)?, id, method)? {
                return Ok(result);
            }
        }
        bail!("too many MCP notifications")
    }
    fn open(command: &Path, args: &[String]) -> Result<Self> {
        let mut child = Command::new(command)
            .args(args)
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            input: child.stdin.take().context("MCP stdin")?,
            output: BufReader::new(child.stdout.take().context("MCP stdout")?),
            child,
        })
    }

    async fn close(mut self) {
        drop(self.input);
        let _ = timeout(Duration::from_millis(500), self.child.wait()).await;
    }
}

impl Session {
    async fn rpc(&mut self, id: u8, method: &str, params: Value) -> Result<Value> {
        match self {
            Self::Process(process) => process.rpc(id, method, params).await,
            Self::Http(http) => http.rpc(id, method, params).await,
        }
    }

    async fn open(config: &Config) -> Result<(Self, Value)> {
        let mut session = match &config.transport {
            Transport::Stdio { command, args } => Self::Process(StdioSession::open(command, args)?),
            Transport::Http(endpoint) => Self::Http(remote::Session::new(endpoint.clone())),
        };
        let hello=session.rpc(1,"initialize",json!({"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"meowfik","version":env!("CARGO_PKG_VERSION")}})).await?;
        ensure!(
            hello["protocolVersion"] == VERSION && hello["capabilities"].is_object(),
            "unsupported MCP server"
        );
        match &mut session {
            Self::Process(process) => {
                process
                    .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
                    .await?
            }
            Self::Http(http) => http.initialized().await?,
        }
        Ok((session, hello["capabilities"].clone()))
    }

    async fn list(
        &mut self,
        capabilities: &Value,
        kind: Catalog,
        first: u8,
        allowed: &[impl AsRef<str>],
    ) -> Result<BTreeMap<String, Value>> {
        let mut items = BTreeMap::new();
        if allowed.is_empty() {
            return Ok(items);
        }
        let (field, method, identity) = kind.fields();
        ensure!(
            capabilities[field].is_object(),
            "MCP server did not negotiate {field}"
        );
        let mut cursor: Option<String> = None;
        let mut visited = HashSet::new();
        for page_id in first..first + 4 {
            let params = cursor
                .take()
                .map_or_else(|| json!({}), |value| json!({"cursor":value}));
            let catalog = self.rpc(page_id, method, params).await?;
            for item in catalog[field]
                .as_array()
                .with_context(|| format!("missing MCP {field}"))?
            {
                let name = item[identity]
                    .as_str()
                    .with_context(|| format!("missing MCP {identity}"))?;
                if allowed.iter().any(|allowed| allowed.as_ref() == name) {
                    ensure!(
                        kind.validate(item) && items.insert(name.into(), item.clone()).is_none(),
                        "invalid or duplicate MCP definition"
                    );
                }
            }
            if catalog["nextCursor"].is_null() {
                break;
            }
            let next = catalog["nextCursor"]
                .as_str()
                .context("invalid MCP cursor")?;
            ensure!(
                page_id < first + 3
                    && !next.is_empty()
                    && next.len() <= 512
                    && visited.insert(next.to_owned()),
                "invalid or excessive MCP pagination"
            );
            cursor = Some(next.to_owned());
        }
        ensure!(
            items.len() == allowed.len(),
            "missing or duplicate allowlisted MCP {field}"
        );
        Ok(items)
    }
    async fn close(self) {
        match self {
            Self::Process(process) => process.close().await,
            Self::Http(http) => http.close().await,
        }
    }
}

impl Mcp {
    pub async fn load(path: PathBuf) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "MCP config must be a regular file"
        );
        let mut contents = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(file, 16385), &mut contents)?;
        ensure!(contents.len() <= 16384, "MCP config exceeds 16 KiB");
        let settings: Settings = serde_json::from_slice(&contents)
            .map_err(|_| anyhow::anyhow!("invalid MCP configuration"))?;
        ensure!(
            settings
                .namespace
                .as_deref()
                .is_none_or(|name| valid(name) && name.len() <= 16 && !name.contains('.')),
            "invalid MCP namespace"
        );
        ensure!(
            (!settings.allow.is_empty() || !settings.allow_resources.is_empty())
                && settings.allow.len() <= 16
                && settings
                    .allow
                    .iter()
                    .all(|n| valid(n) && n.len() <= 58 && !n.contains('.')),
            "expected an explicit MCP allowlist"
        );
        resources::validate(&settings.allow_resources)?;
        let transport = match (settings.command, settings.endpoint) {
            (Some(command), None) => {
                ensure!(
                    command.is_absolute() && settings.token_env.is_none(),
                    "stdio MCP requires an absolute command"
                );
                Transport::Stdio {
                    command,
                    args: settings.args,
                }
            }
            (None, Some(endpoint)) => {
                ensure!(
                    settings.args.is_empty(),
                    "MCP HTTP configuration cannot supply command arguments"
                );
                Transport::Http(remote::Endpoint::open(
                    &endpoint,
                    settings.token_env.as_deref(),
                )?)
            }
            _ => bail!("choose an MCP command or endpoint"),
        };
        let config = Config {
            namespace: settings.namespace,
            transport,
            allow: settings.allow,
            allow_resources: settings.allow_resources,
        };
        let (tools, resources) = timeout(Duration::from_secs(10), async {
            let (mut session, capabilities) = Session::open(&config).await?;
            let result = async {
                let tools = session
                    .list(&capabilities, Catalog::Tools, 2, &config.allow)
                    .await?;
                let uris = config.allow_resources.values().cloned().collect::<Vec<_>>();
                let resources = session
                    .list(&capabilities, Catalog::Resources, 6, &uris)
                    .await?;
                Ok::<_, anyhow::Error>((tools, resources))
            }
            .await;
            session.close().await;
            result
        })
        .await??;
        Ok(Self {
            config,
            tools,
            resources: resources
                .into_iter()
                .map(|(uri, descriptor)| (uri, resources::descriptor_digest(&descriptor)))
                .collect(),
        })
    }
    pub async fn call(&self, db: &Db, id: &str, name: &str, args: Value) -> Result<String> {
        let definition = self.tools.get(name).context("MCP tool not allowed")?;
        ensure!(
            args.is_object() && args.to_string().len() <= 16384,
            "invalid MCP arguments"
        );
        let mut review = serde_json::to_string_pretty(&args)?;
        if let Transport::Http(endpoint) = &self.config.transport {
            review = format!("Endpoint {}\nArguments\n{review}", endpoint.url());
        }
        ensure!(
            review == clean(&review),
            "cannot safely display MCP arguments"
        );
        let qualified = self.config.namespace.as_ref().map_or_else(
            || name.to_owned(),
            |namespace| format!("{namespace}.{name}"),
        );
        db.request(id,json!({"worker":"gateway MCP","path":qualified,"diff":review,"schema":hash(&definition.to_string())}))?;
        while !db.approval_ready(id)? {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (operation, response) = timeout(Duration::from_secs(20), async {
            let (mut session, capabilities) = Session::open(&self.config).await?;
            let result = async {
                let tools = session
                    .list(&capabilities, Catalog::Tools, 2, &self.config.allow)
                    .await?;
                ensure!(
                    tools == self.tools,
                    "MCP definitions changed, restart and review"
                );
                let operation = db
                    .claim(id, store::Claim::External)?
                    .context("MCP approval unavailable")?;
                let result = session
                    .rpc(6, "tools/call", json!({"name":name,"arguments":args}))
                    .await?;
                Ok::<_, anyhow::Error>((operation, result))
            }
            .await;
            session.close().await;
            result
        })
        .await
        .context("MCP deadline exceeded")??;
        ensure!(
            response["isError"].as_bool() != Some(true),
            "MCP tool reported an error"
        );
        let content = response["content"]
            .as_array()
            .context("missing MCP content")?;
        let text = content
            .iter()
            .map(|item| {
                ensure!(item["type"] == "text", "only MCP text supported");
                item["text"].as_str().context("malformed text")
            })
            .collect::<Result<Vec<_>>>()?
            .join("\n");
        ensure!(text.len() <= workspace::LIMIT, "oversized MCP result");
        db.applied(
            id,
            json!({"operation":operation,"tool":qualified,"result_sha256":hash(&text)}),
        )?;
        Ok(text)
    }
}
