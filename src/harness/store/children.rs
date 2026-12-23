use super::*;

pub struct Child {
    pub run: String,
    pub device: String,
    pub turn: Turn,
}

pub(super) fn terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled" | "denied")
}

pub(super) fn require_independent_thread(db: &Connection, thread: &str) -> Result<()> {
    let managed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM child_runs c JOIN runs r ON c.run=r.id WHERE r.thread=?1)",
        [thread],
        |row| row.get(0),
    )?;
    ensure!(
        !managed,
        "this thread belongs to a managed child run; start an independent thread for follow-ups"
    );
    Ok(())
}

pub(super) fn checkout_busy(db: &Connection, scope: &str, managed_only: bool) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM run_workspaces w JOIN runs r ON r.id=w.run
         WHERE w.workspace=?1 AND r.phase IN ('running','approval','approved','executing')
         AND (NOT ?2 OR EXISTS(SELECT 1 FROM child_runs WHERE run=w.run)))",
        params![scope, managed_only],
        |row| row.get(0),
    )?)
}

pub(super) fn inference_usage(db: &Connection, run: &str) -> Result<(u64, u64)> {
    Ok(db.query_row(
        "WITH owner AS (SELECT coalesce((SELECT parent FROM child_runs WHERE run=?1),?1) AS id)
         SELECT count(*),coalesce(sum(coalesce(output,reserved)),0) FROM inference_requests
         WHERE run=(SELECT id FROM owner) OR run=(SELECT run FROM child_runs WHERE parent=(SELECT id FROM owner))",
        [run], |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

pub(super) fn interruptible(db: &Connection, run: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT coalesce(json_extract(data,'$.cancellable'),0) FROM events
         WHERE run=?1 AND kind='executing' ORDER BY seq DESC LIMIT 1",
        [run],
        |row| row.get(0),
    )?)
}

pub(super) fn stop_with_parent(db: &Connection, parent: &str, reason: &str) -> Result<()> {
    let child = db
        .query_row(
            "SELECT r.id,r.phase FROM child_runs c JOIN runs r ON r.id=c.run WHERE c.parent=?1",
            [parent],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((run, state)) = child.filter(|(_, state)| !terminal(state)) else {
        return Ok(());
    };
    let uncertain = state == "executing" && !interruptible(db, &run)?;
    ensure!(
        !uncertain || reason != "cancelled",
        "wait for the child's approved operation to finish before cancelling or steering the parent"
    );
    let message = if uncertain {
        "parent stopped during approved child execution; inspect the child checkout before retrying"
    } else {
        "parent run stopped"
    };
    transition(
        db,
        &run,
        if uncertain { "failed" } else { "cancelled" },
        json!(message),
    )
}

impl Db {
    pub fn is_child(&self, run: &str) -> Result<bool> {
        self.with(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM child_runs WHERE run=?1)",
                [run],
                |row| row.get(0),
            )?)
        })
    }

    pub fn begin_child(
        &self,
        parent: &str,
        worker: &str,
        scope: &str,
        text: &str,
        target: &worktree::Target,
    ) -> Result<Child> {
        self.write(|db| {
            let (state, approval) = approval_state(db, parent)?;
            ensure!(state == "approved", "child launch approval changed");
            let (device, parent_worker, thread): (String, String, String) = db.query_row(
                "SELECT device,worker,thread FROM runs WHERE id=?1", [parent],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            ensure!(parent_worker != worker && worker_active(db, worker)? && worker_active(db, &parent_worker)?, "a required worker grant is unavailable");
            ensure!(slot_available(db)?, "gateway busy");
            ensure!(!checkout_busy(db, scope, false)?, "child checkout already has an active run");
            ensure!(
                !db.query_row("SELECT EXISTS(SELECT 1 FROM child_runs WHERE run=?1 OR parent=?1)",
                    [parent], |row| row.get::<_, bool>(0))?,
                "each root run can start one child at depth one"
            );
            let run = uuid();
            let turn = Turn {
                thread: format!("child-{run}"), id: run.clone(), text: text.into(),
                worker: Some(worker.into()), worker_scope: Some(scope.into()), model_revision: None, steer: None, enqueue: false,
            };
            let digest = hash(&serde_json::to_string(&turn)?);
            db.execute(
                "INSERT INTO runs(id,thread,device,request,digest,worker,cursor,phase)
                 VALUES(?1,?2,?3,?1,?4,?5,0,'running')",
                params![run, turn.thread, device, digest, worker],
            )?;
            db.execute("INSERT INTO child_runs VALUES (?1,?2)", params![run, parent])?;
            db.execute("INSERT INTO run_workspaces VALUES (?1,?2)", params![run, scope])?;
            scoped::register(db, &run, Some(worker), Some(scope))?;
            emit(db, &run, "user", &json!(text))?;
            emit(db, &run, "child_context", &json!({"thread":thread,"parent":parent}))?;
            db.execute("UPDATE runs SET phase='running', approval=NULL, expiry=NULL WHERE id=?1", [parent])?;
            emit(db, parent, "child_started", &json!({"run":run,"thread":turn.thread,"worker":worker,
                "approval":approval,"path":target.path,"branch":target.branch,"commit":target.commit}))?;
            Ok(Child { run, device, turn })
        })
    }

    pub fn child_result(&self, parent: &str, run: &str) -> Result<Option<(String, Value)>> {
        self.with(|db| {
            let phase: String = db.query_row(
                "SELECT r.phase FROM child_runs c JOIN runs r ON r.id=c.run WHERE c.run=?1 AND c.parent=?2",
                [run, parent], |row| row.get(0),
            )?;
            if !terminal(&phase) {
                return Ok(None);
            }
            let data: String = db.query_row(
                "SELECT data FROM events WHERE run=?1 AND kind=?2 ORDER BY seq DESC LIMIT 1",
                params![run, phase], |row| row.get(0),
            )?;
            Ok(Some((phase, serde_json::from_str(&data)?)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        options: providers::Options,
    }

    #[test]
    fn reserves_inference_across_parent_and_child_and_keeps_independent_limits() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let db = Db::open(&directory.path().join("state"))?;
        let model = Args::try_parse_from([
            "test",
            "--provider",
            "custom",
            "--model",
            "test",
            "--no-api-key",
            "--endpoint",
            "http://127.0.0.1:8877/chat/completions",
            "--max-steps",
            "3",
            "--max-output-tokens",
            "40",
        ])?
        .options
        .load()?
        .context("missing test provider")?;
        db.write(|db| {
            for id in ["parent", "child", "independent"] {
                db.execute(
                    "INSERT INTO runs(id,thread,device,request,digest,cursor,phase)
                    VALUES(?1,?1,'fixture',?1,'fixture',0,'running')",
                    [id],
                )?;
            }
            db.execute("INSERT INTO child_runs VALUES ('child','parent')", [])?;
            Ok(())
        })?;
        // Keep the root's incomplete request reserved. Charge actual reported output for the child.
        assert_eq!(db.reserve_inference("parent", &model)?.output, 40);
        let child = db.reserve_inference("child", &model)?;
        assert_eq!(child.output, 40);
        db.settle_inference("child", &child, Some(100), Some(57))?;
        assert_eq!(db.reserve_inference("parent", &model)?.output, 23);
        assert!(
            db.reserve_inference("child", &model)
                .err()
                .unwrap()
                .to_string()
                .contains("parent model step budget")
        );
        assert_eq!(db.reserve_inference("independent", &model)?.output, 40);
        Ok(())
    }

    #[test]
    fn parent_can_cancel_only_after_dispatched_child_write_leaves_execution() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let db = Db::open(&directory.path().join("state"))?;
        db.write(|db| {
            db.execute(
                "INSERT INTO runs(id,thread,device,request,digest,cursor,phase)
                VALUES('parent','main','operator','root','fixture',0,'running'),
                      ('child','child','operator','child','fixture',0,'executing')",
                [],
            )?;
            db.execute("INSERT INTO child_runs VALUES ('child','parent')", [])?;
            emit(db, "child", "executing", &json!({"cancellable":false}))?;
            Ok(())
        })?;
        assert!(db.decide("cancel", "parent", "operator").is_err());
        assert_eq!(db.state("parent")?, "running");
        assert_eq!(db.state("child")?, "executing");
        db.applied("child", json!({"path":"doc"}))?;
        db.decide("cancel", "parent", "operator")?;
        assert_eq!(db.state("parent")?, "cancelled");
        assert_eq!(db.state("child")?, "cancelled");
        Ok(())
    }
}
