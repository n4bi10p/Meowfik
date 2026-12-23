use super::*;

pub(super) fn require_workspace(
    db: &Connection,
    thread: &str,
    worker: Option<&str>,
    workspace: Option<&str>,
) -> Result<()> {
    let expected = db
        .query_row(
            "SELECT scope FROM thread_forks WHERE thread=?1",
            [thread],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(expected) = expected {
        ensure!(
            scoped::scope_key(worker, workspace).as_ref() == Some(&expected),
            "select the fork's original workspace to submit a turn"
        );
        if let Some(worker) = worker {
            ensure!(worker_active(db, worker)?, "worker grant is unavailable");
        }
    }
    Ok(())
}

impl Db {
    pub fn fork(&self, device: &str, request: &Fork, workspace: Option<&str>) -> Result<Value> {
        ensure!(
            valid(&request.source)
                && valid(&request.thread)
                && request.source != request.thread
                && request.worker.as_deref().is_none_or(valid)
                && request
                    .at
                    .as_deref()
                    .is_none_or(|id| uuid::Uuid::parse_str(id).is_ok()),
            "invalid fork request"
        );
        let worker = request.worker.as_deref();
        let scope = scoped::scope_key(worker, workspace)
            .context("select the original online worker workspace to fork")?;
        self.write(|db| {
            ensure!(operator_active(db,device)?, "operator grant is unavailable");
            if let Some(worker) = worker {
                ensure!(worker_active(db,worker)?, "worker grant is unavailable");
            }
            if let Some((source, basis, prior_scope, at, turns)) = db.query_row(
                "SELECT source,basis,scope,requested_run,(SELECT count(*) FROM fork_turns p WHERE p.thread=f.thread)
                 FROM thread_forks f WHERE f.thread=?1", [&request.thread],
                |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,
                    row.get::<_,Option<String>>(3)?,row.get::<_,usize>(4)?)),
            ).optional()? {
                ensure!(source == request.source && prior_scope == scope && at == request.at, "fork destination already exists");
                return Ok(receipt(request,basis,turns));
            }
            ensure!(!db.query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE thread=?1 UNION ALL SELECT 1 FROM acp_sessions WHERE id=?1)",
                [&request.thread], |row| row.get::<_,bool>(0),
            )?, "fork destination already exists");
            require_workspace(db, &request.source, worker, workspace)?;
            let cutoff = request.at.as_ref().map(|at| stable_point(db, &request.source, &scope, at)).transpose()?;
            let context = scoped::recent_context(db,&request.source,&scope,cutoff)?;
            let basis = context.first().context("no completed model exchange fits in this workspace's fork context")?;
            ensure!(request.at.as_ref().is_none_or(|at| at == &basis.run), "selected exchange exceeds the fork context limit");
            db.execute(
                "INSERT INTO thread_forks(thread,source,basis,scope,requested_run) VALUES(?1,?2,?3,?4,?5)",
                params![request.thread,request.source,basis.run,scope,request.at],
            )?;
            for (position, turn) in context.iter().enumerate() {
                db.execute("INSERT INTO fork_turns(thread,position,run) VALUES(?1,?2,?3)",params![request.thread,position,turn.run])?;
            }
            // The marker makes a new branch discoverable in the thread picker.
            let marker = uuid();
            db.execute(
                "INSERT INTO runs(id,thread,device,request,digest,worker,cursor,phase) VALUES(?1,?2,?3,?4,?5,?6,0,'completed')",
                params![marker,request.thread,device,uuid(),hash(&serde_json::to_string(request)?),worker],
            )?;
            let result = receipt(request, basis.run.clone(), context.len());
            emit(db,&marker,"forked",&result)?;
            Ok(result)
        })
    }
}

fn stable_point(db: &Connection, thread: &str, scope: &str, run: &str) -> Result<u64> {
    db.query_row(
        "SELECT e.seq FROM events e JOIN runs r ON r.id=e.run JOIN run_contexts c ON c.run=r.id
         WHERE e.thread=?1 AND c.scope=?2 AND e.run=?3 AND r.phase='completed' AND e.kind='completed'
           AND EXISTS(SELECT 1 FROM events model WHERE model.run=r.id AND model.kind='model')",
        params![thread,scope,run], |row| row.get(0),
    ).context("fork point must be a completed model exchange in the selected thread and workspace")
}

fn receipt(request: &Fork, basis: String, turns: usize) -> Value {
    json!({"thread":request.thread,"source":request.source,"basis":basis,"turns":turns,"worker":request.worker})
}
