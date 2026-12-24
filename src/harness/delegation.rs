use super::*;
use gateway::{Server, Worker};

pub async fn command(s: &Server, run: &str, primary: &Worker, arguments: &str) -> Result<String> {
    ensure!(
        primary.delegation_parent,
        "selected primary worker needs delegation support and --worktree-parent"
    );
    let arguments = arguments.trim();
    if arguments == "list" {
        let candidates = discover(s, primary).await?;
        return Ok(if candidates.is_empty() {
            "No verified linked workers are online for this primary checkout.".into()
        } else {
            display(&candidates)
        });
    }
    let (selection, task) = arguments
        .split_once(char::is_whitespace)
        .context("use /delegate list or /delegate auto|worktree:NAME|CHILD_WORKER TASK")?;
    let branch = selection
        .strip_prefix("worktree:")
        .map(|name| {
            worktree::validate_name(name)?;
            Ok::<_, anyhow::Error>(format!("meowfik/{name}"))
        })
        .transpose()?;
    let task = task.trim();
    ensure!(
        (branch.is_some() || valid(selection))
            && !task.is_empty()
            && task.len() <= 4096
            && !task.starts_with('/')
            && clean(task) == task,
        "provide a linked worker selection and a plain coding task of up to 4096 bytes"
    );
    let config = &s
        .provider
        .as_ref()
        .context("delegation requires a configured inference provider")?
        .config;
    let (worker, discovered) = if selection == "auto" || branch.is_some() {
        let mut candidates = discover(s, primary).await?;
        candidates.retain(|candidate| {
            branch
                .as_ref()
                .is_none_or(|branch| *branch == candidate.target.branch)
        });
        let mut ready = candidates.iter().filter(|candidate| candidate.ready);
        let selected = ready.next().with_context(|| {
            if candidates.is_empty() {
                "no verified linked worker matches; use /delegate list".into()
            } else {
                format!(
                    "matching child checkouts are busy\n\n{}",
                    display(&candidates)
                )
            }
        })?;
        ensure!(
            ready.next().is_none(),
            "multiple linked workers are ready; choose worktree:NAME or a worker ID\n\n{}",
            display(&candidates)
        );
        (selected.worker.clone(), Some(selected.target.clone()))
    } else {
        ensure!(
            primary.device != selection,
            "choose a separate linked worker for the child"
        );
        (
            s.find_worker(selection)
                .context("child worker is offline")?,
            None,
        )
    };
    let worker_id = &worker.device;
    let scope = worker
        .registered_workspace()
        .context("child worker needs a registered workspace")?;
    let checkout = worker
        .linked_checkout()
        .context("child worker needs --git-inspect and --git-common-dir")?;
    let target = resolve(primary, scope, checkout).await?;
    ensure!(
        discovered.is_none_or(|discovered| discovered == target),
        "child worktree changed during selection; try again"
    );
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
            return if writes.is_empty() {
                Ok(report)
            } else {
                Ok(format!(
                    "{report}\n\nReview changes with /integrate {child_run}"
                ))
            };
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

struct Match {
    worker: Worker,
    target: worktree::Target,
    ready: bool,
}

async fn discover(s: &Server, primary: &Worker) -> Result<Vec<Match>> {
    ensure!(
        primary.delegation_discovery,
        "update the primary worker for linked worker discovery, or use /delegate CHILD_WORKER TASK"
    );
    let workers = s.linked_workers();
    let scopes = workers
        .iter()
        .filter(|worker| worker.device != primary.device)
        .filter_map(Worker::registered_workspace)
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>();
    if scopes.is_empty() {
        return Ok(Vec::new());
    }
    ensure!(
        scopes.len() <= worktree::DISCOVERY_LIMIT,
        "too many linked workspaces to discover; use /delegate CHILD_WORKER TASK"
    );
    let raw = primary.call(Op::WorktreeCandidates { scopes }).await?;
    let candidates: Vec<worktree::Candidate> =
        serde_json::from_str(&raw).context("invalid linked worktree inventory")?;
    let mut seen = std::collections::BTreeSet::new();
    let mut matches = Vec::new();
    for worktree::Candidate { target, checkout } in candidates {
        let scope = workspace_scope(&target.path);
        target.validate(&scope)?;
        ensure!(
            seen.insert(scope.clone()),
            "duplicate linked checkout in worker inventory"
        );
        for worker in workers.iter().filter(|worker| {
            worker.device != primary.device
                && worker.registered_workspace() == Some(scope.as_str())
                && worker.linked_checkout() == Some(checkout.as_str())
        }) {
            if let Some(ready) = s.db.child_checkout_status(&worker.device, &scope)? {
                matches.push(Match {
                    worker: worker.clone(),
                    target: target.clone(),
                    ready,
                });
            }
        }
    }
    matches.sort_unstable_by(|a, b| {
        (&a.target.branch, &a.worker.device).cmp(&(&b.target.branch, &b.worker.device))
    });
    Ok(matches)
}

fn display(candidates: &[Match]) -> String {
    candidates
        .iter()
        .map(|candidate| {
            format!(
                "{} · {} · {} · {}\n{}",
                candidate.target.branch,
                if candidate.ready { "ready" } else { "busy" },
                if candidate.worker.edits {
                    "reviewed edits"
                } else {
                    "read-only"
                },
                candidate.worker.device,
                candidate.target.path.display()
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) async fn integrate(
    s: &Server,
    run: &str,
    primary: &Worker,
    arguments: &str,
) -> Result<String> {
    let mut args = arguments.split_whitespace();
    let (child, branch) = match (args.next(), args.next(), args.next(), args.next()) {
        (Some(child), None, None, None) => (child, None),
        (Some(child), Some("--branch"), Some(name), None) => {
            worktree::validate_name(name)?;
            ensure!(
                primary.branch_integration,
                "select an editable primary worker with branch integration support"
            );
            (child, Some(name))
        }
        _ => bail!("use /integrate CHILD_RUN [--branch NAME]"),
    };
    ensure!(
        uuid::Uuid::parse_str(child).is_ok(),
        "use /integrate CHILD_RUN [--branch NAME]"
    );
    ensure!(
        primary.delegation_parent && primary.edits,
        "select an editable primary worker with --worktree-parent"
    );
    let workspace = primary
        .registered_workspace()
        .context("primary workspace is unavailable")?;
    let plan =
        s.db.child_integration(run, child, &primary.device, workspace)?;
    if branch.is_none() && plan.files.is_empty() {
        return Ok("This child has no net confirmed edits to integrate.".into());
    }
    ensure!(
        branch.is_some() || plan.files.len() <= edits::MAX_FILES,
        "automatic integration reviews up to {} files per child run",
        edits::MAX_FILES
    );
    let source = s
        .find_worker(&plan.worker)
        .context("child worker is offline")?;
    ensure!(
        source.registered_workspace() == Some(plan.scope.as_str()),
        "child worker workspace changed since launch"
    );
    let checkout = source
        .linked_checkout()
        .context("child worker needs its linked checkout grant")?;
    if let Some(name) = branch {
        return review_branch(
            s,
            run,
            primary,
            &source,
            child,
            worktree::integration::Request {
                name: name.into(),
                scope: plan.scope,
                checkout: checkout.into(),
                source_branch: plan.branch,
                launch_commit: plan.launch_commit,
            },
        )
        .await;
    }
    let target = resolve(primary, &plan.scope, checkout).await?;
    ensure!(
        target.branch == plan.branch,
        "child branch changed since launch"
    );
    let mut files = Vec::with_capacity(plan.files.len());
    for edit in plan.files {
        let contents = source
            .call(Op::Read {
                path: edit.path.clone(),
            })
            .await
            .with_context(|| format!("could not verify child file {}", clean(&edit.path)))?;
        ensure!(
            hash(&contents) == edit.target,
            "child file {} changed since its last confirmed edit",
            clean(&edit.path)
        );
        files.push((edit, contents));
    }
    edits::integrate(
        &s.db,
        run,
        primary,
        &source,
        child,
        &plan.launch_commit,
        files,
    )
    .await
}

async fn review_branch(
    s: &Server,
    run: &str,
    primary: &Worker,
    source: &Worker,
    child: &str,
    request: worktree::integration::Request,
) -> Result<String> {
    use worktree::integration::{Preview, validate_review};
    let raw = primary
        .call(Op::WorktreeBranchPreview {
            request: request.clone(),
        })
        .await?;
    let Preview { plan, review } =
        serde_json::from_str(&raw).context("invalid branch integration preview")?;
    plan.validate()?;
    ensure!(
        plan.request == request,
        "branch integration plan does not match the request"
    );
    validate_review(&review)?;
    let reference = request.reference();
    let result = plan.result.clone();
    s.db.request(
        run,
        json!({
            "worker":primary.device,"path":reference,"child_run":child,
            "diff":format!("Create local branch {reference} at {result}.\n\n{review}"),
        }),
    )?;
    while !s.db.approval_ready(run)? {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for worker in [primary, source] {
        ensure!(
            s.find_worker(&worker.device)
                .is_some_and(|latest| worker.same_connection(&latest)),
            "a worker reconnected during review; request a fresh approval"
        );
    }
    let operation =
        s.db.claim(
            run,
            store::Claim::ChildBranch {
                primary: &primary.device,
                child_worker: &source.device,
                child_scope: &request.scope,
            },
        )?
        .context("branch integration approval changed")?;
    let receipt = primary
        .call_named(operation.clone(), Op::WorktreeBranchApply { plan })
        .await
        .map_err(|error| anyhow::anyhow!("{error}. Inspect {reference} before retrying"))?;
    ensure!(
        receipt == result,
        "receipt differs from review; inspect {reference} before retrying"
    );
    s.db.applied(
        run,
        json!({"operation": operation,"tool":"worktree_branch_integration",
        "worker":primary.device,"child_run":child,"ref":reference,"commit":result}),
    )?;
    Ok(format!(
        "Created local branch meowfik-integrated/{} at {result}",
        request.name
    ))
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
