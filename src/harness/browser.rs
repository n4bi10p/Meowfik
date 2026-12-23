use super::*;
use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, process::Stdio, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HELPER: &str = include_str!("../../browser/preview.cjs");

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

    pub async fn preview(&self, root: Arc<workspace::Root>) -> Result<String> {
        let path = self.html.clone();
        let html = tokio::task::spawn_blocking(move || root.handle(Op::Read { path })).await??;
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
            .take(8193);
        let output = tokio::time::timeout(Duration::from_secs(12), async {
            stdin.write_all(html.as_bytes()).await?;
            drop(stdin);
            let mut output = String::new();
            stdout.read_to_string(&mut output).await?;
            ensure!(output.len() <= 8192, "preview response exceeds 8 KiB");
            ensure!(
                child.wait().await?.success(),
                "isolated preview failed; check Node, Chromium and user namespaces"
            );
            Ok::<_, anyhow::Error>(output)
        })
        .await
        .context("browser preview timed out")??;
        Ok(format!(
            "Rendered {} · accessibility snapshot\n{}",
            clean(&self.html),
            clean(&output)
        ))
    }
}
