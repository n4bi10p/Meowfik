use super::*;
use gateway::{Server, Worker};

pub async fn command(s: &Server, run: &str, primary: &Worker, arguments: &str) -> Result<String> {
    let (worker_id, task) = arguments
        .trim()
        .split_once(char::is_whitespace)
        .context("use /delegate CHILD_WORKER TASK")?;
    let task = task.trim();
    ensure!(
        valid(worker_id)
            && !task.is_empty()
            && task.len() <= 4096
            && !task.starts_with('/')
            && clean(task) == task,
        "provide a linked worker ID and a plain coding task of up to 4096 bytes"
    );
    ensure!(
        primary.delegation_parent,
        "selected primary worker needs delegation support and --worktree-parent"
    );
    ensure!(
        primary.device != worker_id,
        "choose a separate linked worker for the child"
    );
    let config = &s
        .provider
        .as_ref()
        .context("delegation requires a configured inference provider")?
        .config;
    let worker = s
        .find_worker(worker_id)
        .context("child worker is offline")?;
    let scope = worker
        .registered_workspace()
        .context("child worker needs a registered workspace")?;
    let checkout = worker
        .linked_checkout()
        .context("child worker needs --git-inspect and --git-common-dir")?;
    let target = resolve(primary, scope, checkout).await?;
    let access = if worker.edits {
        "Reviewed edits enabled"
    } else {
        "Read-only workspace"
    };
    s.db.request(run, json!({"worker":worker_id,"path":target.path,"diff":format!(
        "Start one child run on {}.\nBranch {}\nCommit {}\n{} model requests and up to {} output tokens shared with the parent.\n{access}\n\nTask\n{task}",
        config.model, target.branch, target.commit, config.max_steps,
        u32::from(config.max_steps) * config.max_output_tokens,
    )}))?;
    while !s.db.approval_ready(run)? {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    ensure!(
        target == resolve(primary, scope, checkout).await?,
        "child worktree changed since review"
    );
    ensure!(
        s.find_worker(worker_id)
            .is_some_and(|latest| worker.same_connection(&latest))
            && s.find_worker(&primary.device)
                .is_some_and(|latest| primary.same_connection(&latest)),
        "a worker reconnected during review; request a fresh approval"
    );
    let child = s.db.begin_child(run, worker_id, scope, task, &target)?;
    let child_run = child.run.clone();
    let thread = child.turn.thread.clone();
    gateway::spawn_child(s.clone(), child, worker);
    loop {
        if let Some((phase, data)) = s.db.child_result(run, &child_run)? {
            let body = clean(data.as_str().unwrap_or_default());
            let end = body.floor_char_boundary(body.len().min(8192));
            let writes =
                s.db.effects(&child_run)?
                    .into_iter()
                    .filter(|effect| effect.received)
                    .map(|effect| json!({"path":effect.path,"sha256":effect.sha256}))
                    .collect::<Vec<_>>();
            let report = if writes.is_empty() {
                format!("Child {thread} {phase}\n\n{}", &body[..end])
            } else {
                let paths = writes
                    .iter()
                    .map(|entry| clean(entry["path"].as_str().unwrap_or_default()))
                    .collect::<Vec<_>>()
                    .join("\n");
                format!(
                    "Child {thread} {phase}\n\nConfirmed writes\n{paths}\n\nChild report\n{}",
                    &body[..end]
                )
            };
            s.db.event(
                run,
                "child_finished",
                json!({"run":child_run,"thread":thread,"state":phase,"writes":writes}),
            )?;
            ensure!(phase == "completed", "{report}");
            return Ok(report);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn resolve(primary: &Worker, scope: &str, checkout: &str) -> Result<worktree::Target> {
    let raw = primary
        .call(Op::WorktreeResolve {
            scope: scope.into(),
            checkout: checkout.into(),
        })
        .await?;
    let target: worktree::Target =
        serde_json::from_str(&raw).context("invalid worker worktree target")?;
    target.validate(scope)?;
    Ok(target)
}
