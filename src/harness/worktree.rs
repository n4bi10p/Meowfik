use super::*;
use fs2::FileExt;
use rustix::fs::{Mode, OFlags, openat};
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    process::{ExitStatus, Stdio},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

pub(super) mod integration;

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

#[derive(Serialize, Deserialize, Default)]
struct Entry {
    path: PathBuf,
    head: Option<String>,
    branch: Option<String>,
    locked: bool,
}

pub(super) const DISCOVERY_LIMIT: usize = 64;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Candidate {
    pub target: Target,
    pub checkout: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provision {
    name: String,
    path: PathBuf,
    branch: String,
    commit: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub path: PathBuf,
    pub branch: String,
    pub commit: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeInput {
    pub path: String,
    pub commit: String,
    pub base_sha256: String,
    pub primary_sha256: String,
    pub contents: String,
    pub checkpoint: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum MergeResult {
    Merged { contents: String },
    Conflict,
    BaseUnavailable,
}

impl Target {
    pub fn validate(&self, scope: &str) -> Result<()> {
        path_text(&self.path)?;
        ensure!(
            self.path.is_absolute()
                && workspace_scope(&self.path) == scope
                && self.branch.strip_prefix("meowfik/").is_some_and(valid)
                && is_object_id(&self.commit),
            "invalid delegated worktree target"
        );
        Ok(())
    }
}

pub async fn command(db: &Db, run: &str, worker: &gateway::Worker, arg: &str) -> Result<String> {
    ensure!(worker.worktrees, "selected worker needs --worktree-parent");
    let mut args = arg.split_whitespace();
    match (args.next(), args.next(), args.next(), args.next()) {
        (None | Some("list"), None, None, None) => {
            let raw = worker.call(Op::WorktreeList).await?;
            let list: Vec<Entry> =
                serde_json::from_str(&raw).context("invalid worktree listing")?;
            let lines = list.iter().map(|entry| {
                format!(
                    "{} · {} · {}{}",
                    clean(&entry.path.to_string_lossy()),
                    clean(entry.branch.as_deref().unwrap_or("detached")),
                    clean(entry.head.as_deref().unwrap_or("unborn")),
                    if entry.locked { " · locked" } else { "" },
                )
            });
            Ok(lines.collect::<Vec<_>>().join("\n"))
        }
        (Some("add"), Some(name), base, None) => {
            validate_name(name)?;
            review_create(db, run, worker, name, base.unwrap_or("HEAD")).await
        }
        _ => bail!("use /worktree list or /worktree add NAME [REF]"),
    }
}

async fn review_create(
    db: &Db,
    run: &str,
    worker: &gateway::Worker,
    name: &str,
    base: &str,
) -> Result<String> {
    let raw = worker
        .call(Op::WorktreePreview {
            name: name.into(),
            base: base.into(),
        })
        .await?;
    let plan: Provision = serde_json::from_str(&raw).context("invalid worker worktree plan")?;
    ensure!(
        plan.name == name
            && plan.branch == format!("meowfik/{name}")
            && plan.path.is_absolute()
            && plan.path.file_name().is_some_and(|part| part == name)
            && is_object_id(&plan.commit),
        "worktree plan does not match the request"
    );
    let path = path_text(&plan.path)?.to_owned();
    let branch = plan.branch.clone();
    let commit = plan.commit.clone();
    db.request(
        run,
        json!({"worker":worker.device,"path":path,"diff":format!(
            "Create a separate Git checkout at {path}.\nBranch {branch}\nCommit {commit}"
        )}),
    )?;
    let operation = loop {
        if let Some(operation) = db.claim(run, store::Claim::External)? {
            break operation;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let receipt = worker
        .call_named(operation.clone(), Op::WorktreeCreate { plan })
        .await
        .map_err(|error| anyhow::anyhow!("{error}. Check /worktree list before retrying."))?;
    let entry: Entry = serde_json::from_str(&receipt).context("invalid worktree receipt")?;
    ensure!(
        entry.path == Path::new(&path)
            && entry.branch.as_deref() == Some(&branch)
            && entry.head.as_deref() == Some(&commit)
            && !entry.locked,
        "receipt does not match the reviewed worktree. Check /worktree list before retrying."
    );
    db.applied(
        run,
        json!({"operation":operation,"tool":"worktree_create","worker":worker.device,
        "path":path,"branch":branch,"commit":commit}),
    )?;
    Ok(format!("Created worktree {path}\n{branch} · {commit}"))
}

pub struct Enrollment {
    parent: workspace::Root,
    parent_path: PathBuf,
    repo_path: PathBuf,
    git_dir: File,
    home: PathBuf,
}

impl Enrollment {
    pub async fn open(root: &workspace::Root, parent: &Path, home: &Path) -> Result<Self> {
        let git_dir = root.git_directory()?;
        let repo_path = root.descriptor_path().canonicalize()?;
        let parent = workspace::Root::open(parent, false, home)?;
        let parent_path = parent.descriptor_path().canonicalize()?;
        ensure!(
            !parent_path.starts_with(&repo_path),
            "enroll a worktree parent outside the primary checkout"
        );
        path_text(&parent_path)?;
        vet_config(&root.descriptor_path()).await?;
        Ok(Self {
            parent,
            parent_path,
            repo_path,
            git_dir,
            home: home.into(),
        })
    }

    fn checked_repo(&self, root: &workspace::Root) -> Result<PathBuf> {
        let repo = root.descriptor_path();
        ensure!(
            repo.canonicalize()? == self.repo_path
                && self.parent.descriptor_path().canonicalize()? == self.parent_path,
            "worktree enrollment paths changed; restart the worker"
        );
        let current = root.git_directory()?.metadata()?;
        let enrolled = self.git_dir.metadata()?;
        ensure!(
            current.dev() == enrolled.dev() && current.ino() == enrolled.ino(),
            "primary Git directory changed; restart the worker"
        );
        Ok(repo)
    }

    pub async fn handle(&self, root: &workspace::Root, op: &Op) -> Result<String> {
        let repo = self.checked_repo(root)?;
        match op {
            Op::WorktreeList => {
                vet_config(&repo).await?;
                let mut registered = entries(&repo).await?;
                registered.retain(|entry| {
                    entry.path == self.repo_path
                        || entry.path.parent() == Some(self.parent_path.as_path())
                            && entry
                                .branch
                                .as_ref()
                                .is_some_and(|branch| branch.starts_with("meowfik/"))
                });
                Ok(serde_json::to_string(&registered)?)
            }
            Op::WorktreePreview { name, base } => {
                vet_config(&repo).await?;
                let path = destination(&self.repo_path, &self.parent_path, name)?;
                require_absent(&path)?;
                let branch = format!("meowfik/{name}");
                git(
                    &repo,
                    &["check-ref-format", &format!("refs/heads/{branch}")],
                )
                .await
                .context("invalid Git worktree branch name")?;
                let plan = Provision {
                    name: name.clone(),
                    path,
                    branch,
                    commit: resolve_commit(&repo, base).await?,
                };
                Ok(serde_json::to_string(&plan)?)
            }
            Op::WorktreeCreate { plan } => {
                let _lock = lock_lifecycle(&self.git_dir)?;
                vet_config(&repo).await?;
                self.checked_repo(root)?;
                ensure!(
                    plan.path == destination(&self.repo_path, &self.parent_path, &plan.name)?
                        && plan.branch == format!("meowfik/{}", plan.name)
                        && is_object_id(&plan.commit),
                    "worktree plan does not match this enrollment"
                );
                require_absent(&plan.path)?;
                let entry = create(&repo, &self.repo_path, plan, &self.home).await?;
                Ok(serde_json::to_string(&entry)?)
            }
            Op::WorktreeResolve { scope, checkout } => {
                vet_config(&repo).await?;
                Ok(serde_json::to_string(
                    &self.resolve(&repo, scope, checkout).await?,
                )?)
            }
            Op::WorktreeCandidates { scopes } => {
                ensure!(
                    scopes.len() <= DISCOVERY_LIMIT,
                    "too many worktrees to discover"
                );
                vet_config(&repo).await?;
                let candidates = entries(&repo)
                    .await?
                    .into_iter()
                    .filter(|entry| entry.path.parent() == Some(self.parent_path.as_path()))
                    .filter_map(|entry| {
                        let scope = workspace_scope(&entry.path);
                        if !scopes.contains(&scope) {
                            return None;
                        }
                        self.candidate(entry, &scope).ok()
                    })
                    .collect::<Vec<_>>();
                let report = serde_json::to_string(&candidates)?;
                ensure!(
                    report.len() <= 64 * 1024,
                    "linked worktree inventory exceeds 64 KiB"
                );
                Ok(report)
            }
            Op::WorktreeMerge { input } => {
                vet_config(&repo).await?;
                let result = self.merge_preview(root, &repo, input).await?;
                Ok(serde_json::to_string(&result)?)
            }
            Op::WorktreeBranchPreview { request } => {
                vet_config(&repo).await?;
                Ok(serde_json::to_string(
                    &self.preview_branch(&repo, request).await?,
                )?)
            }
            Op::WorktreeBranchApply { plan } => {
                self.apply_branch(root, &repo, plan).await?;
                Ok(plan.result.clone())
            }
            _ => bail!("invalid worktree operation"),
        }
    }

    async fn resolve(&self, repo: &Path, scope: &str, checkout: &str) -> Result<Target> {
        let entry = entries(repo)
            .await?
            .into_iter()
            .find(|entry| {
                entry.path.parent() == Some(self.parent_path.as_path())
                    && workspace_scope(&entry.path) == scope
            })
            .context("child checkout is outside the enrolled worktree parent or is unregistered")?;
        let candidate = self.candidate(entry, scope)?;
        ensure!(
            candidate.checkout == checkout,
            "child worker is pinned to a different checkout"
        );
        Ok(candidate.target)
    }

    fn candidate(&self, entry: Entry, scope: &str) -> Result<Candidate> {
        let name = entry
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .context("invalid worktree name")?;
        validate_name(name)?;
        let branch = format!("meowfik/{name}");
        let child = check_entry(&entry, &branch, &self.repo_path, &self.home)?;
        let target = Target {
            path: entry.path,
            branch,
            commit: entry.head.context("worktree has no commit")?,
        };
        target.validate(scope)?;
        Ok(Candidate {
            target,
            checkout: checkout_scope(&self.git_dir, &child)?,
        })
    }

    async fn merge_preview(
        &self,
        root: &workspace::Root,
        repo: &Path,
        input: &MergeInput,
    ) -> Result<MergeResult> {
        ensure!(is_object_id(&input.commit), "invalid child launch commit");
        let primary = root.handle(Op::Read {
            path: input.path.clone(),
        })?;
        ensure!(
            hash(&primary) == input.primary_sha256,
            "primary file changed during merge preview"
        );
        let committed;
        let base = if let Some(checkpoint) = &input.checkpoint {
            checkpoint.as_str()
        } else {
            committed = approved_blob(repo, input).await?;
            let Some(contents) = committed.as_deref() else {
                return Ok(MergeResult::BaseUnavailable);
            };
            contents
        };
        ensure!(
            hash(base) == input.base_sha256,
            "merge base does not match the approved child version"
        );
        ensure!(
            [&primary, base, &input.contents]
                .iter()
                .all(|data| { data.len() <= workspace::LIMIT && clean(data) == *data }),
            "merge preview requires bounded text that can be displayed safely"
        );
        let scratch = tempfile::tempdir_in(&self.home)?;
        for (name, data) in [
            ("primary", primary.as_str()),
            ("base", base),
            ("child", input.contents.as_str()),
        ] {
            std::fs::write(scratch.path().join(name), data)?;
        }
        let (status, out, _) = git_output(
            scratch.path(),
            &[
                "merge-file",
                "--stdout",
                "--quiet",
                "--",
                "primary",
                "base",
                "child",
            ],
        )
        .await?;
        if status.code().is_some_and(|code| (1..=127).contains(&code)) {
            return Ok(MergeResult::Conflict);
        }
        ensure!(status.success(), "Git could not prepare the merge preview");
        let contents = String::from_utf8(out).context("Git returned non-UTF-8 merge output")?;
        ensure!(
            contents.len() <= workspace::LIMIT,
            "merged file exceeds the workspace text limit"
        );
        Ok(MergeResult::Merged { contents })
    }
}

async fn approved_blob(repo: &Path, input: &MergeInput) -> Result<Option<String>> {
    let raw = git(
        repo,
        &[
            "--literal-pathspecs",
            "ls-tree",
            "--full-tree",
            "-z",
            &input.commit,
            "--",
            &input.path,
        ],
    )
    .await?;
    let Some((header, path)) = raw.strip_suffix('\0').and_then(|row| row.split_once('\t')) else {
        return Ok(None);
    };
    let fields: Vec<_> = header.split_whitespace().collect();
    let ["100644" | "100755", "blob", oid] = fields.as_slice() else {
        return Ok(None);
    };
    if path != input.path || !is_object_id(oid) {
        return Ok(None);
    }
    let blob = git(repo, &["cat-file", "blob", oid]).await?;
    Ok((hash(&blob) == input.base_sha256).then_some(blob))
}

fn checkout_scope(common: &File, root: &workspace::Root) -> Result<String> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let boot = uuid::Uuid::parse_str(boot.trim())?;
    let common = common.metadata()?;
    Ok(hash(&format!(
        "{boot}:{}:{}:{}",
        common.dev(),
        common.ino(),
        root.identity()?
    )))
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

    pub fn checkout_scope(&self, root: &workspace::Root) -> Result<String> {
        self.check(root)?;
        checkout_scope(&self.common, root)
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
    let _lock = lock_lifecycle(&git_dir)?;
    vet_config(&repo).await?;

    match action {
        Action::Add {
            name, under, base, ..
        } => {
            let path = location(&repo, &under, &name, home)?;
            let branch = format!("meowfik/{name}");
            if let Some(entry) = entries(&repo)
                .await?
                .into_iter()
                .find(|entry| entry.path == path)
            {
                check_entry(&entry, &branch, &repo, home)?;
                return Ok(json!(entry));
            }
            require_absent(&path)?;
            let plan = Provision {
                name,
                path,
                branch,
                commit: resolve_commit(&repo, &base).await?,
            };
            Ok(json!(create(&repo, &repo, &plan, home).await?))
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

fn lock_lifecycle(git_dir: &File) -> Result<File> {
    let lock = File::from(openat(
        git_dir,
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
    Ok(lock)
}

fn require_absent(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
        Ok(_) => bail!("worktree destination already exists"),
    }
}

fn is_object_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn resolve_commit(repo: &Path, base: &str) -> Result<String> {
    ensure!(
        base.len() <= 256 && !base.is_empty() && !base.chars().any(char::is_control),
        "invalid base revision"
    );
    let rev = format!("{base}^{{commit}}");
    let oid = git(repo, &["rev-parse", "--verify", "--end-of-options", &rev]).await?;
    let commit = oid.trim_end_matches('\n');
    ensure!(is_object_id(commit), "Git did not resolve a commit");
    Ok(commit.into())
}

async fn create(repo: &Path, repo_path: &Path, plan: &Provision, home: &Path) -> Result<Entry> {
    git(
        repo,
        &[
            "worktree",
            "add",
            "--no-track",
            "-b",
            &plan.branch,
            path_text(&plan.path)?,
            &plan.commit,
        ],
    )
    .await?;
    let entry = entries(repo)
        .await?
        .into_iter()
        .find(|entry| entry.path == plan.path)
        .context("Git did not register the new worktree")?;
    ensure!(
        entry.head.as_deref() == Some(&plan.commit),
        "new worktree HEAD changed"
    );
    check_entry(&entry, &plan.branch, repo_path, home)?;
    Ok(entry)
}

fn location(repo: &Path, under: &Path, name: &str, home: &Path) -> Result<PathBuf> {
    let parent = workspace::Root::open(under, false, home)?;
    destination(repo, &parent.descriptor_path().canonicalize()?, name)
}

pub(super) fn validate_name(name: &str) -> Result<()> {
    ensure!(
        valid(name) && !name.starts_with('.'),
        "use a visible worktree name of letters, numbers, dashes, dots or underscores"
    );
    Ok(())
}

fn destination(repo: &Path, parent: &Path, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    let destination = parent.join(name);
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
    git_command(root, args, &[], None).await
}

async fn git_command(
    root: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    input: Option<&str>,
) -> Result<String> {
    let (status, out, err) = git_process(root, args, env, input).await?;
    ensure!(
        status.success(),
        "Git worktree operation failed: {}",
        clean(String::from_utf8_lossy(&err).trim())
    );
    String::from_utf8(out).context("Git returned non-UTF-8 worktree data")
}

async fn git_output(root: &Path, args: &[&str]) -> Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    git_process(root, args, &[], None).await
}

async fn git_process(
    root: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    input: Option<&str>,
) -> Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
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
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .envs(env.iter().copied())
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
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take().context("Git stdout")?;
    let stderr = child.stderr.take().context("Git stderr")?;
    let stdin = child.stdin.take();
    timeout(Duration::from_secs(30), async {
        let (status, out, err, ()) = tokio::try_join!(
            async { Ok::<_, anyhow::Error>(child.wait().await?) },
            read_output(stdout),
            read_output(stderr),
            async {
                if let Some((mut stdin, input)) = stdin.zip(input) {
                    stdin.write_all(input.as_bytes()).await?;
                }
                Ok(())
            }
        )?;
        Ok((status, out, err))
    })
    .await
    .context("Git worktree operation timed out; inspect the checkout before retrying")?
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
