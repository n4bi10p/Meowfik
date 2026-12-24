use super::*;
mod frame;
mod navigation;
mod scroll;
mod session;
pub use frame::Viewport;
pub use navigation::{Open, open_page};
pub use scroll::{Direction, ScrollReply, ScrollRequest};
pub use session::{
    Control, ControlCommand, LiveSession, SessionCommand, State, advisor_snapshot, click_page,
    control, fill_search, follow_link, open_session, scroll,
};
use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, process::Stdio, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HELPER: &str = concat!(
    include_str!("../../browser/evidence.cjs"),
    include_str!("../../browser/preview.cjs")
);
const FRAME_LIMIT: u64 = 65536;
const SCOPE_CHECK: &str = r#"
set -eu
IFS=: read -r hierarchy controllers group < /proc/self/cgroup
test "$hierarchy" = 0
limits=/sys/fs/cgroup$group
read -r memory < "$limits/memory.max"
read -r swap < "$limits/memory.swap.max"
read -r tasks < "$limits/pids.max"
read -r quota period < "$limits/cpu.max"
test "$memory" = 805306368
test "$swap" = 0
test "$tasks" = 256
test "$quota" != max
test "$((quota * 2))" -le "$((period * 3))"
exec "$@"
"#;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Click {
    snapshot: String,
    button: String,
    heading: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    row: Option<String>,
}

impl Click {
    fn validate(&self) -> Result<()> {
        validate_labels(
            &self.snapshot,
            [&self.button, &self.heading].into_iter().chain(&self.row),
        )
    }

    fn check_worker(&self, worker: &gateway::Worker) -> Result<()> {
        self.validate()?;
        ensure!(
            self.row.is_none() || worker.browser_row_click,
            "update the selected worker to review browser clicks by row"
        );
        Ok(())
    }

    fn target_description(&self) -> String {
        let mut target = format!("button {:?}", self.button);
        if let Some(row) = &self.row {
            target.push_str(&format!(" in the row with cell {row:?}"));
        }
        target
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SearchFill {
    snapshot: String,
    field: String,
    value: String,
    heading: String,
}

impl SearchFill {
    fn validate(&self) -> Result<()> {
        validate_labels(&self.snapshot, [&self.field, &self.heading])?;
        ensure!(
            self.value.len() <= 512
                && !self.value.chars().any(char::is_control)
                && clean(&self.value) == self.value,
            "search text must be a single public query of at most 512 bytes"
        );
        Ok(())
    }
}

fn validate_labels<'a>(snapshot: &str, labels: impl IntoIterator<Item = &'a String>) -> Result<()> {
    ensure!(
        snapshot.len() == 64 && snapshot.bytes().all(|b| b.is_ascii_hexdigit()),
        "use the current browser snapshot ID"
    );
    for label in labels {
        ensure!(
            !label.is_empty()
                && label.len() <= 256
                && label.trim() == label
                && !label.chars().any(char::is_control)
                && clean(label) == *label,
            "browser labels must be nonempty, at most 256 bytes and on one line"
        );
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    snapshot: String,
    link: String,
    url: String,
}

impl Link {
    fn target(&self) -> Result<reqwest::Url> {
        ensure!(
            self.snapshot.len() == 64 && self.snapshot.bytes().all(|b| b.is_ascii_hexdigit()),
            "use the current browser snapshot ID"
        );
        ensure!(
            !self.link.is_empty()
                && self.link.len() <= 256
                && self.link.trim() == self.link
                && !self.link.chars().any(char::is_control)
                && clean(&self.link) == self.link,
            "use the exact accessible link name on one line"
        );
        ensure!(
            self.url.len() <= 2048
                && !self
                    .url
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control()),
            "invalid browser link destination"
        );
        let url = reqwest::Url::parse(&self.url)?;
        ensure!(
            url.as_str() == self.url
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none(),
            "use a canonical absolute document URL without credentials or a fragment"
        );
        Ok(url)
    }
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Snapshot,
    Verified,
    Stale,
    NotActionable,
    AlreadyVisible,
    Unmet,
    Unknown,
}

#[derive(Deserialize, Serialize)]
pub struct Observation {
    outcome: Outcome,
    source: String,
    snapshot: String,
    text: String,
}

impl Observation {
    pub fn display(&self) -> String {
        format!(
            "Rendered {} · accessibility snapshot\nSnapshot {}\n{}",
            clean(&self.source),
            clean(&self.snapshot),
            clean(&self.text)
        )
    }
}

pub async fn click(db: &Db, run: &str, worker: &gateway::Worker, action: Click) -> Result<String> {
    action.check_worker(worker)?;
    ensure!(
        worker.preview_click,
        "reviewed clicks are unavailable on this worker"
    );
    let review = format!(
        "Click {} once in the registered offline preview.\nVerify a newly visible heading {:?}.\nSnapshot {}",
        action.target_description(),
        action.heading,
        action.snapshot,
    );
    db.request(
        run,
        json!({"worker":worker.device,"path":"local browser preview","diff":review}),
    )?;
    let operation = loop {
        if let Some(operation) = db.claim(run, store::Claim::Interruptible)? {
            break operation;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let raw = worker
        .call_named(operation.clone(), Op::PreviewClick { action })
        .await?;
    ensure!(
        raw.len() <= FRAME_LIMIT as usize,
        "oversized preview result"
    );
    let result: Observation = serde_json::from_str(&raw).context("invalid preview result")?;
    ensure!(
        result.outcome != Outcome::Snapshot,
        "preview did not report the click outcome"
    );
    db.applied(run, json!({"operation":operation,"worker":worker.device,"tool":"preview_click",
        "outcome":result.outcome,"source":result.source,"snapshot":result.snapshot,"sha256":hash(&raw)}))?;
    match result.outcome {
        Outcome::Verified => Ok(format!("Click verified\n{}", result.display())),
        Outcome::Stale => {
            bail!("preview changed before input; run /preview and review the updated page")
        }
        Outcome::NotActionable => bail!("the preview button is missing, ambiguous or unavailable"),
        Outcome::AlreadyVisible => bail!("the expected heading was visible before input"),
        Outcome::Unmet => bail!("click delivered; the expected heading was not verified"),
        Outcome::Unknown => {
            bail!("click outcome unknown; refresh the preview before trying another action")
        }
        Outcome::Snapshot => unreachable!(),
    }
}

pub struct Browser {
    html: Option<String>,
    origins: web_fetch::Web,
    node: PathBuf,
    playwright_core: PathBuf,
    chromium: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    html: Option<String>,
    #[serde(default)]
    public_origins: Vec<String>,
    node: PathBuf,
    playwright_core: PathBuf,
    chromium: PathBuf,
}

impl Browser {
    pub fn open(config: &Path, root: &workspace::Root, home: &Path, token: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(config)
            .context("open trusted browser configuration")?;
        ensure!(
            file.metadata()?.is_file(),
            "browser configuration must be a regular file"
        );
        let mut text = String::new();
        file.take(8193).read_to_string(&mut text)?;
        ensure!(text.len() <= 8192, "browser configuration exceeds 8 KiB");
        let settings: Settings =
            toml::from_str(&text).map_err(|_| anyhow::anyhow!("invalid browser configuration"))?;
        let origins = web_fetch::Web::from_origins(settings.public_origins)?;
        ensure!(
            settings.html.is_some() || origins.enabled(),
            "register workspace HTML or public browser origins"
        );
        if let Some(html) = &settings.html {
            ensure!(html.ends_with(".html"), "register a workspace .html file");
            root.inspect_path(html)?;
        }
        if origins.enabled() {
            ensure!(
                Path::new("/usr/bin/systemd-run").is_file(),
                "public navigation requires systemd-run"
            );
        }
        ensure!(
            Path::new("/usr/bin/bwrap").is_file(),
            "browser preview requires Bubblewrap"
        );
        ensure!(
            settings.node.is_absolute() && settings.node.is_file(),
            "browser preview requires an absolute Node.js binary path"
        );
        ensure!(
            settings.playwright_core.is_absolute()
                && settings.playwright_core.join("package.json").is_file(),
            "install the pinned playwright-core package and use its absolute directory"
        );
        ensure!(
            settings.chromium.is_absolute()
                && settings.chromium.is_file()
                && settings.chromium.components().count() >= 4,
            "browser preview requires the actual Chromium ELF executable"
        );
        let config = Self {
            node: settings.node.canonicalize()?,
            playwright_core: settings.playwright_core.canonicalize()?,
            chromium: settings.chromium.canonicalize()?,
            html: settings.html,
            origins,
        };
        let chromium_dir = config
            .chromium
            .parent()
            .context("Chromium package directory")?;
        ensure!(
            config
                .playwright_core
                .file_name()
                .is_some_and(|name| name == "playwright-core")
                && chromium_dir.join("resources.pak").is_file(),
            "select the dedicated Chromium and playwright-core package directories"
        );
        let mut magic = [0; 4];
        std::fs::File::open(&config.chromium)?.read_exact(&mut magic)?;
        ensure!(
            magic == *b"\x7fELF",
            "select the Chromium binary inside its package"
        );
        let token = token.canonicalize()?;
        let home = home.canonicalize()?;
        let workspace = root.descriptor_path().canonicalize()?;
        for mount in [
            chromium_dir,
            &config.playwright_core,
            Path::new("/usr"),
            Path::new("/lib"),
            Path::new("/lib64"),
            Path::new("/etc/fonts"),
        ] {
            ensure!(
                !token.starts_with(mount)
                    && !home.starts_with(mount)
                    && !workspace.starts_with(mount),
                "browser runtime mounts must stay outside gateway state, workspace and credentials"
            );
        }
        ensure!(
            config.node != token,
            "the Node binary cannot be the worker credential"
        );
        Ok(config)
    }

    pub fn preview_enabled(&self) -> bool {
        self.html.is_some()
    }

    pub fn public_enabled(&self) -> bool {
        self.origins.enabled()
    }

    fn spawn(&self, helper: &str, public: bool) -> Result<tokio::process::Child> {
        let chromium_dir = self
            .chromium
            .parent()
            .context("Chromium installation directory")?;
        let executable = Path::new("/chromium").join(
            self.chromium
                .file_name()
                .context("Chromium executable name")?,
        );
        let mut command = if public {
            let mut command = tokio::process::Command::new("/usr/bin/systemd-run");
            command.env_clear().args([
                "--user",
                "--scope",
                "--quiet",
                "--expand-environment=no",
                "--property=MemoryMax=768M",
                "--property=MemorySwapMax=0",
                "--property=TasksMax=256",
                "--property=CPUQuota=150%",
                "--",
                "/bin/sh",
                "-c",
                SCOPE_CHECK,
                "scope-check",
                "/usr/bin/bwrap",
            ]);
            for name in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
            command
        } else {
            let mut command = tokio::process::Command::new("/usr/bin/bwrap");
            command.env_clear();
            command
        };
        command.args([
            "--unshare-all",
            "--new-session",
            "--die-with-parent",
            "--cap-drop",
            "ALL",
            "--clearenv",
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind-try",
            "/lib",
            "/lib",
            "--ro-bind-try",
            "/lib64",
            "/lib64",
            "--ro-bind-try",
            "/etc/fonts",
            "/etc/fonts",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--size",
            "67108864",
            "--tmpfs",
            "/tmp",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "PATH",
            "/usr/bin",
            "--chdir",
            "/tmp",
        ]);
        command
            .arg("--ro-bind")
            .arg(chromium_dir)
            .arg("/chromium")
            .arg("--ro-bind")
            .arg(&self.node)
            .arg("/node")
            .arg("--ro-bind")
            .arg(&self.playwright_core)
            .arg("/playwright")
            .args([
                "--",
                "/usr/bin/prlimit",
                "--core=0",
                "--cpu=8",
                "--nofile=512",
                "--",
            ])
            .arg("/node")
            .arg("--eval")
            .arg(helper)
            .arg(executable);
        command
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if cfg!(test) && public {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn()
            .context("launch isolated Chromium")
    }

    pub async fn render(
        &self,
        root: Arc<workspace::Root>,
        action: Option<&Click>,
    ) -> Result<Observation> {
        if let Some(action) = action {
            action.validate()?;
        }
        let source = self
            .html
            .as_ref()
            .context("workspace HTML preview is disabled")?;
        let path = source.clone();
        let html = tokio::task::spawn_blocking(move || root.handle(Op::Read { path })).await??;
        let input = serde_json::to_vec(&json!({"html":html,"source":source,"action":action}))?;
        let mut child = self.spawn(HELPER, false)?;
        let mut stdin = child.stdin.take().context("preview input pipe")?;
        let mut stdout = child
            .stdout
            .take()
            .context("preview output pipe")?
            .take(FRAME_LIMIT + 1);
        let output = tokio::time::timeout(Duration::from_secs(12), async {
            stdin.write_all(&input).await?;
            drop(stdin);
            let mut output = String::new();
            stdout.read_to_string(&mut output).await?;
            ensure!(
                output.len() <= FRAME_LIMIT as usize,
                "oversized Chromium preview reply"
            );
            ensure!(
                child.wait().await?.success(),
                "isolated preview failed; check Node, Chromium and user namespaces"
            );
            Ok::<_, anyhow::Error>(output)
        })
        .await
        .context("browser preview timed out")??;
        let result: Observation =
            serde_json::from_str(&output).context("invalid Chromium preview reply")?;
        ensure!(
            result.text.len() <= 8192 && result.source == *source,
            "invalid preview snapshot"
        );
        Ok(result)
    }
}
