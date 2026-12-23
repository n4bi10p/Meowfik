use super::*;
use fs2::FileExt;
use rustix::fs::{Mode, OFlags, openat};
use std::{fs::File, os::unix::fs::MetadataExt, process::Stdio};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

#[derive(clap::Subcommand)]
pub enum Action {
    /// Create a separate checkout on a new, local meowfik/ branch.
    Add {
        name: String,
        #[arg(long)]
        root: PathBuf,
        /// Existing parent directory for the new checkout.
        #[arg(long)]
        under: PathBuf,
        #[arg(long, default_value = "HEAD")]
        base: String,
    },
    /// List registered worktrees for the primary checkout.
    List {
        #[arg(long)]
        root: PathBuf,
    },
    /// Remove a clean checkout and retain its branch.
    Remove {
        name: String,
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        under: PathBuf,
    },
}

#[derive(Serialize, Default)]
struct Entry {
    path: PathBuf,
    head: Option<String>,
    branch: Option<String>,
    locked: bool,
}

pub struct LinkedGit {
    common: File,
    slot: String,
    link: String,
}

impl LinkedGit {
    pub fn open(root: &workspace::Root, common: &Path, home: &Path) -> Result<Self> {
        let repo = common
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        ensure!(
            common.file_name().is_some_and(|n| n == ".git"),
            "select the primary checkout's .git directory"
        );
        let repo = workspace::Root::open(repo, false, home)?;
        let canonical = repo.descriptor_path().canonicalize()?.join(".git");
        let common = repo.git_directory()?;
        let link = root
            .git_link()
            .context("linked checkout needs a regular .git pointer file")?;
        let pointer = link
            .trim_end_matches(['\r', '\n'])
            .strip_prefix("gitdir: ")
            .context("invalid linked .git pointer")?;
        let metadata = root
            .descriptor_path()
            .canonicalize()?
            .join(pointer)
            .canonicalize()?;
        ensure!(
            metadata.parent() == Some(canonical.join("worktrees").as_path()),
            "linked checkout is outside the granted Git metadata"
        );
        let slot = metadata
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| valid(s))
            .context("invalid Git worktree registration")?;
        let linked = Self {
            common,
            slot: slot.into(),
            link,
        };
        linked.check(root)?;
        Ok(linked)
    }

    pub fn common_fd(&self) -> Result<File> {
        Ok(self.common.try_clone()?)
    }

    pub fn git_dir(&self) -> String {
        format!("--git-dir=/git-common/worktrees/{}", self.slot)
    }

    pub fn check(&self, root: &workspace::Root) -> Result<()> {
        ensure!(
            root.git_link()? == self.link,
            "linked Git registration changed; restart the worker"
        );
        let registered = open_directory(&self.common, "worktrees")?;
        let entry = open_directory(&registered, &self.slot)?;
        let commondir = read_marker(&entry, "commondir")?;
        ensure!(
            commondir.trim_end_matches(['\r', '\n']) == "../..",
            "unexpected Git common directory"
        );
        let back = read_marker(&entry, "gitdir")?;
        let actual = descriptor_path(&entry)
            .canonicalize()?
            .join(back.trim_end_matches(['\r', '\n']))
            .canonicalize()?;
        let expected = root.descriptor_path().canonicalize()?.join(".git");
        ensure!(
            actual == expected,
            "Git registration points to a different checkout"
        );
        Ok(())
    }
}

fn descriptor_path(file: &File) -> PathBuf {
    use std::os::fd::AsRawFd;
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn open_directory(parent: &File, name: &str) -> Result<File> {
    Ok(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn read_marker(parent: &File, name: &str) -> Result<String> {
    use std::io::Read;
    let file = File::from(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.len() <= 4096,
        "invalid Git metadata file"
    );
    let mut text = String::new();
    file.take(4097).read_to_string(&mut text)?;
    ensure!(
        text.len() <= 4096 && !text.contains('\0'),
        "invalid Git metadata text"
    );
    Ok(text)
}

pub async fn run(action: Action, home: &Path) -> Result<Value> {
    let root = match &action {
        Action::Add { root, .. } | Action::List { root } | Action::Remove { root, .. } => root,
    };
    let root = workspace::Root::open(root, false, home)?;
    let repo = root.descriptor_path().canonicalize()?;
    let git_dir = root.git_directory()?;
    if matches!(action, Action::List { .. }) {
        return Ok(json!(entries(&repo).await?));
    }
    // Git owns the registration. Serialize lifecycle operations from this CLI.
    let lock = File::from(openat(
        &git_dir,
        "meowfik-worktree.lock",
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let meta = lock.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "invalid worktree lifecycle lock"
    );
    lock.try_lock_exclusive()
        .context("another Meowfik worktree operation is active")?;
    vet_config(&repo).await?;

    match action {
        Action::Add {
            name, under, base, ..
        } => {
            let destination = location(&repo, &under, &name, home)?;
            let branch = format!("meowfik/{name}");
            if let Some(entry) = entries(&repo)
                .await?
                .into_iter()
                .find(|entry| entry.path == destination)
            {
                check_entry(&entry, &branch, &repo, home)?;
                return Ok(json!(entry));
            }
            match destination.symlink_metadata() {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
                Err(err) => return Err(err.into()),
                Ok(_) => bail!("worktree destination already exists"),
            }
            ensure!(
                base.len() <= 256 && !base.is_empty() && !base.chars().any(char::is_control),
                "invalid base revision"
            );
            let rev = format!("{base}^{{commit}}");
            let commit = git(&repo, &["rev-parse", "--verify", "--end-of-options", &rev]).await?;
            let commit = commit.trim_end_matches('\n');
            ensure!(
                matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit()),
                "Git did not resolve a commit"
            );
            git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "--no-track",
                    "-b",
                    &branch,
                    path_text(&destination)?,
                    commit,
                ],
            )
            .await?;
            let entry = entries(&repo)
                .await?
                .into_iter()
                .find(|entry| entry.path == destination)
                .context("Git did not register the new worktree")?;
            check_entry(&entry, &branch, &repo, home)?;
            Ok(json!(entry))
        }
        Action::Remove { name, under, .. } => {
            let destination = location(&repo, &under, &name, home)?;
            let branch = format!("meowfik/{name}");
            let entry = entries(&repo)
                .await?
                .into_iter()
                .find(|entry| entry.path == destination)
                .context("Git has no worktree at the selected path")?;
            let checkout = check_entry(&entry, &branch, &repo, home)?;
            checkout.lock_cleanup()?;
            let changes = git(
                &destination,
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--ignored=matching",
                    "--ignore-submodules=none",
                ],
            )
            .await?;
            ensure!(
                changes.is_empty(),
                "worktree contains tracked changes, untracked files or ignored files; review it before removing it"
            );
            git(&repo, &["worktree", "remove", path_text(&destination)?]).await?;
            Ok(json!({"removed":destination,"retained_branch":branch}))
        }
        Action::List { .. } => unreachable!(),
    }
}

fn location(repo: &Path, under: &Path, name: &str, home: &Path) -> Result<PathBuf> {
    ensure!(
        valid(name) && !name.starts_with('.'),
        "use a visible worktree name of letters, numbers, dashes, dots or underscores"
    );
    let parent = workspace::Root::open(under, false, home)?;
    let destination = parent.descriptor_path().canonicalize()?.join(name);
    ensure!(
        destination != repo && !destination.starts_with(repo) && !repo.starts_with(&destination),
        "select a separate checkout outside the primary repository"
    );
    path_text(repo)?;
    path_text(&destination)?;
    Ok(destination)
}

fn check_entry(entry: &Entry, branch: &str, repo: &Path, home: &Path) -> Result<workspace::Root> {
    ensure!(
        entry.branch.as_deref() == Some(branch) && !entry.locked,
        "checkout does not match the requested unlocked Meowfik branch"
    );
    let root = workspace::Root::open(&entry.path, false, home)?;
    ensure!(
        root.descriptor_path().canonicalize()? == entry.path,
        "registered checkout path changed"
    );
    LinkedGit::open(&root, &repo.join(".git"), home)?;
    Ok(root)
}

fn path_text(path: &Path) -> Result<&str> {
    let text = path.to_str().context("use a UTF-8 checkout path")?;
    ensure!(
        clean(text) == text && !text.chars().any(char::is_control),
        "invalid checkout path"
    );
    Ok(text)
}

async fn vet_config(repo: &Path) -> Result<()> {
    let config = git(
        repo,
        &[
            "config",
            "--local",
            "--no-includes",
            "--null",
            "--name-only",
            "--list",
        ],
    )
    .await?;
    ensure!(
        config.split('\0').all(|key| {
            let key = key.to_ascii_lowercase();
            !key.starts_with("filter.")
                && !key.starts_with("include.")
                && !key.starts_with("includeif.")
                && !matches!(key.as_str(), "core.worktree" | "extensions.worktreeconfig")
        }),
        "worktree management requires a primary Git checkout without filter, include or custom worktree configuration"
    );
    Ok(())
}

async fn entries(repo: &Path) -> Result<Vec<Entry>> {
    let raw = git(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
    let mut entries = Vec::new();
    for record in raw.split("\0\0").filter(|line| !line.is_empty()) {
        let mut entry = Entry::default();
        for field in record.split('\0') {
            let (key, value) = field.split_once(' ').unwrap_or((field, ""));
            match key {
                "worktree" => entry.path = PathBuf::from(value),
                "HEAD" => entry.head = Some(value.into()),
                "branch" => entry.branch = value.strip_prefix("refs/heads/").map(str::to_owned),
                "locked" => entry.locked = true,
                _ => (),
            }
        }
        ensure!(entry.path.is_absolute(), "invalid Git worktree listing");
        entries.push(entry);
    }
    Ok(entries)
}

async fn git(root: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new("/usr/bin/git");
    let mut child = command
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .args([
            "--no-pager",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "submodule.recurse=false",
            "-c",
            "worktree.useRelativePaths=false",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take().context("Git stdout")?;
    let stderr = child.stderr.take().context("Git stderr")?;
    let (status, out, err) = timeout(Duration::from_secs(30), async {
        tokio::try_join!(
            async { Ok::<_, anyhow::Error>(child.wait().await?) },
            read_output(stdout),
            read_output(stderr)
        )
    })
    .await
    .context("Git worktree operation timed out; inspect the checkout before retrying")??;
    ensure!(
        status.success(),
        "Git worktree operation failed: {}",
        clean(String::from_utf8_lossy(&err).trim())
    );
    String::from_utf8(out).context("Git returned non-UTF-8 worktree data")
}

async fn read_output(pipe: impl AsyncRead + Unpin) -> Result<Vec<u8>> {
    const LIMIT: u64 = 256 * 1024;
    let mut bytes = Vec::new();
    pipe.take(LIMIT + 1).read_to_end(&mut bytes).await?;
    ensure!(
        bytes.len() as u64 <= LIMIT,
        "Git worktree output exceeded 256 KiB"
    );
    Ok(bytes)
}
