use super::*;
use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, process::Stdio, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HELPER: &str = include_str!("../../browser/preview.cjs");
const FRAME_LIMIT: u64 = 65536;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Click {
    snapshot: String,
    button: String,
    heading: String,
}

impl Click {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.snapshot.len() == 64 && self.snapshot.bytes().all(|b| b.is_ascii_hexdigit()),
            "use the current preview snapshot ID"
        );
        for label in [&self.button, &self.heading] {
            ensure!(
                !label.trim().is_empty()
                    && label.len() <= 256
                    && label.trim() == label
                    && !label.chars().any(char::is_control)
                    && clean(label) == *label,
                "preview click requires a short button and heading label on one line"
            );
        }
        Ok(())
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
    action.validate()?;
    ensure!(
        worker.preview_click,
        "reviewed clicks are unavailable on this worker"
    );
    let review = format!(
        "Click button {:?} once in the registered offline preview.\nVerify a newly visible heading {:?}.\nSnapshot {}",
        action.button, action.heading, action.snapshot,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browser {
    html: String,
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
        let config: Self =
            toml::from_str(&text).map_err(|_| anyhow::anyhow!("invalid browser configuration"))?;
        ensure!(
            config.html.ends_with(".html"),
            "register a workspace .html file"
        );
        root.inspect_path(&config.html)?;
        ensure!(
            Path::new("/usr/bin/bwrap").is_file(),
            "browser preview requires Bubblewrap"
        );
        ensure!(
            config.node.is_absolute() && config.node.is_file(),
            "browser preview requires an absolute Node.js binary path"
        );
        ensure!(
            config.playwright_core.is_absolute()
                && config.playwright_core.join("package.json").is_file(),
            "install the pinned playwright-core package and use its absolute directory"
        );
        ensure!(
            config.chromium.is_absolute()
                && config.chromium.is_file()
                && config.chromium.components().count() >= 4,
            "browser preview requires the actual Chromium ELF executable"
        );
        let config = Self {
            node: config.node.canonicalize()?,
            playwright_core: config.playwright_core.canonicalize()?,
            chromium: config.chromium.canonicalize()?,
            ..config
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

    pub async fn render(
        &self,
        root: Arc<workspace::Root>,
        action: Option<&Click>,
    ) -> Result<Observation> {
        if let Some(action) = action {
            action.validate()?;
        }
        let path = self.html.clone();
        let html = tokio::task::spawn_blocking(move || root.handle(Op::Read { path })).await??;
        let input = serde_json::to_vec(&json!({"html":html,"source":self.html,"action":action}))?;
        let chromium_dir = self
            .chromium
            .parent()
            .context("Chromium installation directory")?;
        let executable = Path::new("/chromium").join(
            self.chromium
                .file_name()
                .context("Chromium executable name")?,
        );
        let mut command = tokio::process::Command::new("/usr/bin/bwrap");
        command.env_clear().args([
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
            .arg(HELPER)
            .arg(executable);
        let mut child = command
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("launch isolated Chromium preview")?;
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
            result.text.len() <= 8192 && result.source == self.html,
            "invalid preview snapshot"
        );
        Ok(result)
    }
}
