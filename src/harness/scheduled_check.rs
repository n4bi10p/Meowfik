use super::*;
use gateway::{Server, Worker};
use store::schedules::{CheckOccurrence, Draft};

pub(super) async fn enroll(
    server: &Server,
    run: &str,
    thread: &str,
    worker: &Worker,
    args: &str,
) -> Result<String> {
    ensure!(
        server.schedules_enabled(),
        "start the gateway with --run-schedules to enroll a check"
    );
    let words = args.split_whitespace().take(7).collect::<Vec<_>>();
    let (positional, check_name) = match words.as_slice() {
        [positional @ .., "--using", check] => (positional, Some(*check)),
        positional => (positional, None),
    };
    let (["check", name, minutes] | ["check", name, minutes, _]) = positional else {
        bail!("use /schedule check NAME MINUTES [START_AT] [--using CHECK]");
    };
    let draft = Draft {
        name: (*name).into(),
        thread: thread.into(),
        every_minutes: minutes.parse().context("use an interval in minutes")?,
        starts_at: positional
            .get(3)
            .map(|at| at.parse())
            .transpose()
            .context("use UTC Unix seconds for the first check")?,
    };
    draft.validate()?;
    let workspace = worker
        .registered_workspace()
        .context("worker needs a registered workspace")?;
    let check = sandbox::registered_check(worker, check_name)
        .await?
        .context("no such registered check. Use /check list")?;
    let start = draft
        .starts_at
        .map_or_else(|| "when approved".into(), |at| format!("{at} UTC seconds"));
    server.db.request(run, json!({
        "worker":worker.device, "path":draft.name, "workspace":workspace,
        "fingerprint":check.fingerprint,
        "diff":format!("Schedule the registered check every {} min\nFirst run {start}\nRun automatically until paused or cancelled.\nResults stay in the schedule owner's review history.\n\n{}",
            draft.every_minutes, check.review),
    }))?;
    while !server.db.approval_ready(run)? {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    ensure!(
        server
            .find_worker(&worker.device)
            .is_some_and(|latest| worker.same_connection(&latest)),
        "worker connection changed since review"
    );
    let current = sandbox::registered_check(worker, check_name)
        .await?
        .context("worker check was removed since review")?;
    ensure!(
        current.fingerprint == check.fingerprint,
        "worker check changed since review"
    );
    let result = server.db.enroll_check_schedule(
        run,
        &draft,
        &worker.device,
        workspace,
        &check,
        crate::now(),
    )?;
    server.wake_schedules();
    Ok(result)
}

pub(super) fn dispatch(server: &Server) -> Result<()> {
    let Some(job) = server.db.claim_due_check(crate::now())? else {
        return Ok(());
    };
    let server = server.clone();
    tokio::spawn(async move {
        let stopped = async {
            loop {
                if !server
                    .db
                    .scheduled_check_active(&job.operation)
                    .unwrap_or(false)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        let (state, output, pause) = tokio::select! {
            biased;
            _ = stopped => ("stopped", "The schedule or a device grant is inactive.".into(), false),
            result = execute(&server, &job) => result.unwrap_or_else(|error| (
                "failed", format!("{error:#} · occurrence retired"), false
            )),
        };
        if let Err(error) = server
            .db
            .finish_scheduled_check(&job.operation, state, &output, pause)
        {
            eprintln!(
                "Could not record scheduled check {}: {error}",
                job.operation
            );
        }
        server.wake_schedules();
    });
    Ok(())
}

async fn execute(server: &Server, job: &CheckOccurrence) -> Result<(&'static str, String, bool)> {
    let Some(worker) = server.find_worker(&job.worker) else {
        return Ok(("skipped", "The enrolled worker was offline.".into(), false));
    };
    if worker.registered_workspace() != Some(job.workspace.as_str())
        || !worker.check
        || (job.check_name.is_some() && !worker.check_catalog)
    {
        return Ok(("paused", "The enrolled worker workspace or check grant changed. Enroll a new schedule after review.".into(), true));
    }
    let check = sandbox::registered_check(&worker, job.check_name.as_deref()).await?;
    let Some(check) = check.filter(|check| check.fingerprint == job.fingerprint) else {
        return Ok((
            "paused",
            "The registered command changed. Enroll a new schedule after review.".into(),
            true,
        ));
    };
    if !server.db.scheduled_check_active(&job.operation)? {
        return Ok((
            "stopped",
            "The schedule or a device grant is inactive.".into(),
            false,
        ));
    }
    let output = worker
        .call_named(job.operation.clone(), check.operation())
        .await
        .context("scheduled check result unavailable")?;
    Ok(("completed", output, false))
}
