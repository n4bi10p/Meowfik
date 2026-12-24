use super::*;
use gateway::Server;
use store::schedules::Draft;

pub(super) async fn enroll(server: &Server, run: &str, thread: &str, args: &str) -> Result<String> {
    let github = server
        .github_ci
        .as_ref()
        .context("start the gateway with --run-schedules --github-ci to enroll a CI watch")?;
    let words = args.split_whitespace().take(7).collect::<Vec<_>>();
    let (["ci", name, minutes, repository, reference]
    | ["ci", name, minutes, repository, reference, _]) = words.as_slice()
    else {
        bail!("use /schedule ci NAME MINUTES OWNER/REPO COMMIT_OR_HEADS_BRANCH [START_AT]");
    };
    let target = github_ci::Target {
        repository: (*repository).into(),
        reference: (*reference).into(),
    };
    target.validate()?;
    let draft = Draft {
        name: (*name).into(),
        thread: thread.into(),
        every_minutes: minutes.parse().context("use an interval in minutes")?,
        starts_at: words
            .get(5)
            .map(|at| at.parse())
            .transpose()
            .context("use UTC Unix seconds for the first observation")?,
    };
    draft.validate()?;
    ensure!(
        draft.every_minutes >= 5,
        "CI watches run at intervals of at least five minutes"
    );
    let start = draft
        .starts_at
        .map_or_else(|| "when approved".into(), |at| format!("{at} UTC seconds"));
    server.db.request(run, json!({
        "path":draft.name,"repository":target.repository,"ref":target.reference,
        "diff":format!("Watch GitHub CI every {} min\n{} {}\nFirst observation {start}\nGET {} with {}\nObserve check runs and commit statuses.\nWrite changes to this device's private inbox until paused or cancelled.",
            draft.every_minutes,target.repository,target.reference,github.origin(),github.access()),
    }))?;
    while !server.db.approval_ready(run)? {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let message =
        server
            .db
            .enroll_ci_watch(run, &draft, &target, &github.binding(), crate::now())?;
    server.wake_schedules();
    Ok(message)
}

pub(super) fn dispatch(server: &Server) -> Result<()> {
    let Some(github) = server.github_ci.clone() else {
        return Ok(());
    };
    let binding = github.binding();
    let Some(job) = server.db.claim_due_ci(crate::now(), &binding)? else {
        return Ok(());
    };
    let server = server.clone();
    tokio::spawn(async move {
        let stopped = async {
            while server.db.ci_active(&job.operation).unwrap_or(false) {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        let observation = tokio::select! {
            biased;
            _ = stopped => return,
            observation = github.observe(&job.target, || server.db.ci_active(&job.operation)) => observation,
        };
        if let Err(error) = server
            .db
            .finish_ci(&job.operation, &binding, observation, crate::now())
        {
            eprintln!(
                "Could not record GitHub CI observation {}: {error}",
                job.operation
            );
        }
        server.wake_schedules();
        server.wake_notifications();
    });
    Ok(())
}
