use super::*;
use std::process::{ExitStatus, Stdio};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

const OUTPUT_LIMIT: u64 = 12 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(10);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub argv: Vec<String>,
}

pub(super) struct RegisteredCheck {
    pub fingerprint: String,
    pub review: String,
}

pub(super) async fn registered_check(worker: &gateway::Worker) -> Result<RegisteredCheck> {
    ensure!(worker.check, "worker has no registered check");
    let description = worker.call(Op::CheckInfo).await?;
    let check: Check = serde_json::from_str(&description)?;
    ensure!(
        !check.argv.is_empty() && description.len() <= 16384,
        "invalid worker check"
    );
    let fingerprint = hash(&serde_json::to_string(&check)?);
    let review = format!(
        "Working directory /workspace (read only)\nNetwork disabled\n{}",
        serde_json::to_string_pretty(&check)?,
    );
    ensure!(clean(&review) == review, "check cannot be displayed safely");
    Ok(RegisteredCheck {
        fingerprint,
        review,
    })
}

pub struct Sandbox {
    git: bool,
    linked: Option<worktree::LinkedGit>,
    check: Option<Check>,
}

impl Sandbox {
    pub async fn open(
        root: &workspace::Root,
        git: bool,
        config: Option<PathBuf>,
        linked: Option<worktree::LinkedGit>,
    ) -> Result<Self> {
        let check = config
            .map(|path| {
                let path = path.canonicalize()?;
                root.reject_inside(&path)?;
                ensure!(
                    path.metadata()?.len() <= 16384,
                    "check configuration is too large"
                );
                let argv: Vec<String> = serde_json::from_slice(&std::fs::read(path)?)?;
                ensure!(
                    !argv.is_empty()
                        && argv.len() <= 32
                        && argv
                            .iter()
                            .all(|arg| clean(arg) == *arg && !arg.contains(['\n', '\t'])),
                    "expected a bounded JSON array of command arguments"
                );
                ensure!(
                    argv[0].starts_with("/usr/bin/") || argv[0].starts_with("/workspace/"),
                    "use an absolute /usr/bin or /workspace executable in check configuration"
                );
                Ok::<_, anyhow::Error>(Check { argv })
            })
            .transpose()?;
        let sandbox = Self { git, check, linked };
        if sandbox.git || sandbox.check.is_some() {
            let probe = run(root, &["/usr/bin/true"], sandbox.linked.as_ref())
                .await
                .context("start Bubblewrap sandbox")?;
            ensure!(
                probe.status.success(),
                "Bubblewrap isolation is unavailable: {}",
                probe.stderr
            );
        }
        Ok(sandbox)
    }

    pub fn git(&self) -> bool {
        self.git
    }
    pub fn check(&self) -> bool {
        self.check.is_some()
    }

    pub fn linked_checkout(&self, root: &workspace::Root) -> Result<Option<String>> {
        self.linked
            .as_ref()
            .map(|linked| linked.checkout_scope(root))
            .transpose()
    }

    pub async fn handle(&self, root: &workspace::Root, op: &Op) -> Result<String> {
        match op {
            Op::GitStatus | Op::GitDiff { .. } => {
                ensure!(self.git, "worker has no Git inspection grant");
                let git_dir = if let Some(linked) = &self.linked {
                    linked.check(root)?;
                    linked.git_dir()
                } else {
                    root.git_directory()?;
                    "--git-dir=.git".into()
                };
                let mut argv = vec![
                    "/usr/bin/git",
                    "--no-pager",
                    "--literal-pathspecs",
                    "-c",
                    "core.fsmonitor=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                    &git_dir,
                    "--work-tree=.",
                ];
                match op {
                    Op::GitStatus => argv.extend([
                        "status",
                        "--porcelain=v1",
                        "-b",
                        "--untracked-files=normal",
                        "--ignore-submodules=all",
                    ]),
                    Op::GitDiff { path, staged } => {
                        root.inspect_path(path)?;
                        argv.extend([
                            "diff",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--ignore-submodules=all",
                        ]);
                        if *staged {
                            argv.push("--cached");
                        }
                        argv.extend(["--", path.as_str()]);
                    }
                    _ => unreachable!(),
                }
                let output = run(root, &argv, self.linked.as_ref()).await?;
                ensure!(
                    output.status.success(),
                    "Git inspection failed: {}",
                    output.stderr
                );
                Ok(if output.stdout.is_empty() {
                    "No changes".into()
                } else {
                    output.stdout
                })
            }
            Op::CheckInfo => {
                let check = self
                    .check
                    .as_ref()
                    .context("worker has no registered check")?;
                Ok(serde_json::to_string(check)?)
            }
            Op::CheckRun { fingerprint } => {
                let check = self
                    .check
                    .as_ref()
                    .context("worker has no registered check")?;
                ensure!(
                    hash(&serde_json::to_string(check)?) == *fingerprint,
                    "check arguments changed since review"
                );
                let argv = check.argv.iter().map(String::as_str).collect::<Vec<_>>();
                let output = run(root, &argv, None).await?;
                Ok(format!(
                    "Check {}\n{}{}",
                    output.status, output.stdout, output.stderr
                ))
            }
            _ => bail!("invalid sandbox operation"),
        }
    }
}

struct Output {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

async fn read_output(pipe: impl AsyncRead + Unpin) -> Result<String> {
    let mut bytes = Vec::new();
    pipe.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes).await?;
    ensure!(
        bytes.len() as u64 <= OUTPUT_LIMIT,
        "sandbox output exceeded 12 KiB per stream"
    );
    Ok(clean(&String::from_utf8_lossy(&bytes)))
}

async fn run(
    root: &workspace::Root,
    argv: &[&str],
    linked: Option<&worktree::LinkedGit>,
) -> Result<Output> {
    let mut command = Command::new("/usr/bin/bwrap");
    command
        .current_dir(root.descriptor_path())
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .args([
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--clearenv",
            "--ro-bind",
            "/usr",
            "/usr",
        ]);
    for directory in ["/lib", "/lib64", "/bin", "/sbin"] {
        // Most current systems link these into /usr. Bind the resolved directory
        // for systems with a separate loader directory.
        command.args(["--ro-bind-try", directory, directory]);
    }
    if let Some(linked) = linked {
        // Pass only the directory the operator opened, even if its pathname is replaced.
        command
            .stdin(Stdio::from(linked.common_fd()?))
            .args(["--ro-bind-fd", "0", "/git-common"]);
    }
    command
        .args([
            "--ro-bind",
            ".",
            "/workspace",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--size",
            "67108864",
            "--tmpfs",
            "/tmp",
            "--dir",
            "/tmp/home",
            "--chdir",
            "/workspace",
            "--setenv",
            "HOME",
            "/tmp/home",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "LC_ALL",
            "C",
            "--setenv",
            "GIT_OPTIONAL_LOCKS",
            "0",
            "--setenv",
            "GIT_CONFIG_NOSYSTEM",
            "1",
            "--setenv",
            "PYTHONDONTWRITEBYTECODE",
            "1",
            "--setenv",
            "CARGO_TARGET_DIR",
            "/tmp/target",
            "--",
            "/usr/bin/prlimit",
            "--core=0",
            "--cpu=8",
            "--as=1073741824",
            "--nofile=128",
            "--",
        ])
        .args(argv);
    let mut child = command
        .spawn()
        .context("Bubblewrap and prlimit are required for worker checks")?;
    let stdout = child.stdout.take().context("missing sandbox stdout")?;
    let stderr = child.stderr.take().context("missing sandbox stderr")?;
    let result = timeout(TIME_LIMIT, async {
        let (status, stdout, stderr) = tokio::try_join!(
            async { Ok::<_, anyhow::Error>(child.wait().await?) },
            read_output(stdout),
            read_output(stderr),
        )?;
        Ok::<_, anyhow::Error>(Output {
            status,
            stdout,
            stderr,
        })
    })
    .await;
    match result {
        Ok(Ok(output)) => Ok(output),
        failure => {
            let _ = child.kill().await;
            match failure {
                Ok(Err(error)) => Err(error),
                Err(_) => bail!("sandbox command timed out after 10 seconds"),
                Ok(Ok(_)) => unreachable!(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn registered_check_keeps_workspace_and_host_state_separate() -> Result<()> {
        let state = tempfile::tempdir()?;
        let checkout = tempfile::Builder::new()
            .prefix("sandbox-check-")
            .tempdir()?;
        let root = workspace::Root::open(checkout.path(), false, state.path())?;
        let fixture = checkout.path().join("doc");
        std::fs::write(&fixture, "fixture")?;
        let secret = state.path().join("private");
        std::fs::write(&secret, "outside token")?;
        let config = state.path().join("check.json");
        let argv = json!([
            "/usr/bin/sh",
            "-c",
            "set -e; test ! -e \"$1\"; test -z \"${MEOWFIK_API_KEY:-}\"; test \"$(readlink /proc/self/ns/net)\" != \"$2\"; ! (echo changed > /workspace/doc) 2>/dev/null; echo scratch > /tmp/scratch; cat doc",
            "check",
            secret,
            std::fs::read_link("/proc/self/ns/net")?
        ]);
        std::fs::write(&config, argv.to_string())?;
        let sandbox = match Sandbox::open(&root, false, Some(config), None).await {
            Ok(sandbox) => sandbox,
            Err(error) => {
                assert!(error.to_string().contains("Bubblewrap"));
                eprintln!("No sandbox on this host: {error}");
                return Ok(());
            }
        };
        let advertised = sandbox.handle(&root, &Op::CheckInfo).await?;
        assert!(
            sandbox
                .handle(
                    &root,
                    &Op::CheckRun {
                        fingerprint: hash("incorrect")
                    }
                )
                .await
                .is_err()
        );
        let out = sandbox
            .handle(
                &root,
                &Op::CheckRun {
                    fingerprint: hash(&advertised),
                },
            )
            .await?;
        assert!(out.contains("exit status: 0"), "{out}");
        assert!(out.contains("fixture"), "{out}");
        assert_eq!(std::fs::read_to_string(fixture)?, "fixture");
        Ok(())
    }
}
