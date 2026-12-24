use super::*;
use std::os::fd::AsRawFd;

const MAX_REVIEW_BYTES: usize = 64 * 1024;
const MAX_COMMITS: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub name: String,
    pub scope: String,
    pub checkout: String,
    pub source_branch: String,
    pub launch_commit: String,
}

impl Request {
    pub fn reference(&self) -> String {
        format!("refs/heads/meowfik-integrated/{}", self.name)
    }

    fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        ensure!(
            self.source_branch
                .strip_prefix("meowfik/")
                .is_some_and(valid)
                && is_object_id(&self.launch_commit),
            "invalid child branch or launch commit"
        );
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub request: Request,
    pub primary: String,
    pub source: String,
    pub result: String,
    timestamp: u64,
}

impl Plan {
    pub fn validate(&self) -> Result<()> {
        self.request.validate()?;
        ensure!(
            [&self.primary, &self.source, &self.result]
                .into_iter()
                .all(|id| { is_object_id(id) && id.len() == self.request.launch_commit.len() }),
            "invalid branch integration commit"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preview {
    pub plan: Plan,
    pub review: String,
}

impl Enrollment {
    pub(super) async fn preview_branch(&self, repo: &Path, request: &Request) -> Result<Preview> {
        let (primary, source) = self.branch_heads(repo, request).await?;
        let objects = self.objects()?;
        let scratch = self.scratch(&objects, &primary).await?;
        let timestamp = crate::now();
        let result = compose(scratch.path(), &primary, &source, timestamp, &[]).await?;
        let incoming = format!("{primary}..{source}");
        let commits = git(
            scratch.path(),
            &[
                "log",
                "--no-color",
                "--no-notes",
                "--no-show-signature",
                "--no-decorate",
                "--format=%H %s",
                &format!("--max-count={}", MAX_COMMITS + 1),
                &incoming,
                "--",
            ],
        )
        .await?;
        ensure!(
            commits.lines().count() <= MAX_COMMITS,
            "review at most {MAX_COMMITS} incoming commits together"
        );
        let diff = git(
            scratch.path(),
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--full-index",
                "--text",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                &primary,
                &result,
                "--",
            ],
        )
        .await?;
        let review = format!(
            "Primary HEAD {primary}\nChild {} at {source}\nResult {result}\n\nIncoming commits\n{}\n\nResulting patch\n{}",
            request.source_branch,
            commits.trim_end_matches('\n'),
            if diff.is_empty() {
                "No file changes. The branch joins commit history."
            } else {
                &diff
            },
        );
        validate_review(&review)?;
        Ok(Preview {
            plan: Plan {
                request: request.clone(),
                primary,
                source,
                result,
                timestamp,
            },
            review,
        })
    }

    pub(super) async fn apply_branch(
        &self,
        root: &workspace::Root,
        repo: &Path,
        plan: &Plan,
    ) -> Result<()> {
        plan.validate()?;
        let _lock = lock_lifecycle(&self.git_dir)?;
        vet_config(repo).await?;
        self.checked_repo(root)?;
        let (primary, source) = self.branch_heads(repo, &plan.request).await?;
        ensure!(
            primary == plan.primary && source == plan.source,
            "primary or child commit changed since review"
        );
        let objects = self.objects()?;
        let scratch = self.scratch(&objects, &primary).await?;
        let result = compose(
            scratch.path(),
            &primary,
            &source,
            plan.timestamp,
            &[("GIT_OBJECT_DIRECTORY", &object_path(&objects))],
        )
        .await?;
        ensure!(
            result == plan.result,
            "integration result changed since review"
        );
        self.checked_repo(root)?;
        let transaction = format!(
            "verify HEAD {primary}\nverify refs/heads/{} {source}\noption no-deref\ncreate {} {result}\n",
            plan.request.source_branch,
            plan.request.reference(),
        );
        git_command(repo, &["update-ref", "--stdin"], &[], Some(&transaction)).await?;
        Ok(())
    }

    async fn branch_heads(&self, repo: &Path, request: &Request) -> Result<(String, String)> {
        request.validate()?;
        let reference = request.reference();
        git(repo, &["check-ref-format", &reference]).await?;
        let (status, _, _) =
            git_output(repo, &["show-ref", "--verify", "--quiet", &reference]).await?;
        ensure!(
            status.code() == Some(1),
            "integration branch exists or could not be checked"
        );
        let target = self
            .resolve(repo, &request.scope, &request.checkout)
            .await?;
        ensure!(
            target.branch == request.source_branch,
            "child branch changed since launch"
        );
        let primary = resolve_commit(repo, "HEAD").await?;
        ensure!(
            is_ancestor(repo, &request.launch_commit, &target.commit, &[]).await?,
            "child branch no longer descends from the launch commit"
        );
        Ok((primary, target.commit))
    }

    fn objects(&self) -> Result<File> {
        Ok(openat(
            &self.git_dir,
            "objects",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?
        .into())
    }

    async fn scratch(&self, objects: &File, primary: &str) -> Result<tempfile::TempDir> {
        let scratch = tempfile::tempdir_in(&self.home)?;
        let format = if primary.len() == 64 {
            "--object-format=sha256"
        } else {
            "--object-format=sha1"
        };
        git(scratch.path(), &["init", "--bare", "--template=", format]).await?;
        std::fs::write(
            scratch.path().join("objects/info/alternates"),
            format!("{}\n", object_path(objects)),
        )?;
        Ok(scratch)
    }
}

pub fn validate_review(review: &str) -> Result<()> {
    ensure!(
        !review.is_empty() && review.len() <= MAX_REVIEW_BYTES && clean(review) == review,
        "branch integration requires a reviewable text patch and commit list under 64 KiB"
    );
    Ok(())
}

fn object_path(objects: &File) -> String {
    format!("/proc/{}/fd/{}", std::process::id(), objects.as_raw_fd())
}

async fn is_ancestor(root: &Path, ancestor: &str, tip: &str, env: &[(&str, &str)]) -> Result<bool> {
    let (status, _, _) = git_process(
        root,
        &["merge-base", "--is-ancestor", ancestor, tip],
        env,
        None,
    )
    .await?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("Git could not compare branch ancestry"),
    }
}

async fn compose(
    root: &Path,
    primary: &str,
    source: &str,
    time: u64,
    env: &[(&str, &str)],
) -> Result<String> {
    ensure!(
        !is_ancestor(root, source, primary, env).await?,
        "the primary already contains the child branch commits. Commit any remaining child edits first."
    );
    if is_ancestor(root, primary, source, env).await? {
        return Ok(source.into());
    }
    let (status, output, _) = git_process(
        root,
        &["merge-tree", "--write-tree", "--name-only", primary, source],
        env,
        None,
    )
    .await?;
    let output = String::from_utf8(output).context("invalid Git merge output")?;
    if status.code() == Some(1) {
        let details = clean(
            output
                .lines()
                .skip(1)
                .take(16)
                .collect::<Vec<_>>()
                .join("\n")
                .trim(),
        );
        bail!("Branch integration stopped before review because the commits conflict.\n{details}");
    }
    ensure!(
        status.success(),
        "Git could not produce a merge tree; Git 2.38 or later is required for a diverged branch"
    );
    let tree = output
        .lines()
        .next()
        .filter(|id| is_object_id(id))
        .context("invalid merge tree ID")?;
    let date = format!("@{time} +0000");
    let mut commit_env = env.to_vec();
    commit_env.extend([
        ("GIT_AUTHOR_DATE", date.as_str()),
        ("GIT_COMMITTER_DATE", date.as_str()),
    ]);
    let output = git_command(
        root,
        &[
            "-c",
            "user.name=Meowfik",
            "-c",
            "user.email=meowfik@localhost",
            "-c",
            "commit.gpgSign=false",
            "commit-tree",
            tree,
            "-p",
            primary,
            "-p",
            source,
            "-m",
            "Integrate reviewed Meowfik child branch",
        ],
        &commit_env,
        None,
    )
    .await?;
    let commit = output.trim_end_matches('\n');
    ensure!(is_object_id(commit), "invalid integration commit ID");
    Ok(commit.into())
}
