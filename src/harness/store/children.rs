use super::*;

pub struct Child {
    pub run: String,
    pub device: String,
    pub turn: Turn,
}

pub(in crate::harness) struct ChildEdit {
    pub path: String,
    pub base: String,
    pub target: String,
    pub first_operation: String,
    pub first_target: String,
}

pub(in crate::harness) struct ChildIntegration {
    pub worker: String,
    pub scope: String,
    pub branch: String,
    pub launch_commit: String,
    pub files: Vec<ChildEdit>,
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
    pub(in crate::harness) fn child_checkout_status(
        &self,
        worker: &str,
        scope: &str,
    ) -> Result<Option<bool>> {
        self.with(|db| {
            if !worker_active(db, worker)? {
                return Ok(None);
            }
            Ok(Some(!checkout_busy(db, scope, false)?))
        })
    }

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

    pub(in crate::harness) fn child_integration(
        &self,
        run: &str,
        child: &str,
        primary: &str,
        workspace: &str,
    ) -> Result<ChildIntegration> {
        self.with(|db| {
            let (worker, scope, branch, launch_commit): (String, String, String, String) = db
                .query_row(
                    "SELECT source.worker, sw.workspace, json_extract(launch.data,'$.branch'),
                        json_extract(launch.data,'$.commit')
                 FROM child_runs link
                 JOIN runs source ON source.id=link.run
                 JOIN runs parent ON parent.id=link.parent
                 JOIN runs current ON current.id=?1
                 JOIN run_workspaces sw ON sw.run=source.id
                 JOIN run_workspaces pw ON pw.run=parent.id
                 JOIN run_workspaces cw ON cw.run=current.id
                 JOIN events launch ON launch.run=parent.id AND launch.kind='child_started'
                   AND json_extract(launch.data,'$.run')=source.id
                 WHERE source.id=?2 AND source.phase='completed' AND parent.phase='completed'
                   AND current.phase='running' AND current.thread=parent.thread
                   AND current.worker=?3 AND parent.worker=current.worker
                   AND cw.workspace=?4 AND pw.workspace=cw.workspace
                   AND sw.workspace<>cw.workspace",
                    params![run, child, primary, workspace],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .context(
                    "select the original parent thread and primary worker of a completed child run",
                )?;
            ensure!(
                worker_active(db, &worker)?,
                "child worker grant is unavailable"
            );
            ensure!(
                !checkout_busy(db, &scope, false)?,
                "wait for the active run in the child checkout"
            );
            // Patch receipts use the approval ID, with a suffix for each file after the first.
            let mut receipts = db.prepare(
                "SELECT f.path,f.sha256,f.received,f.worker,f.operation,
                   (SELECT json_extract(file.value,'$.base')
                    FROM events e, json_each(e.data,'$.files') file
                    WHERE e.run=f.run AND e.kind='approval'
                      AND f.operation = CASE file.key WHEN 0 THEN json_extract(e.data,'$.id')
                          ELSE json_extract(e.data,'$.id') || '-' || file.key END
                      AND json_extract(file.value,'$.path')=f.path
                      AND json_extract(file.value,'$.target')=f.sha256)
                 FROM file_effects f WHERE f.run=?1 ORDER BY f.rowid",
            )?;
            let rows = receipts.query_map([child], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })?;
            let digest =
                |value: &str| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit());
            let mut files = std::collections::BTreeMap::<String, ChildEdit>::new();
            for row in rows {
                let (path, target, received, actor, operation, base) = row?;
                let base = base
                    .filter(|base| base == "absent" || digest(base))
                    .context("child edit is missing its reviewed base")?;
                ensure!(
                    received && actor == worker && digest(&target),
                    "child edit is missing a confirmed receipt"
                );
                if let Some(previous) = files.get_mut(&path) {
                    ensure!(
                        previous.target == base,
                        "child file {} changed between approved edits",
                        clean(&path)
                    );
                    previous.target = target;
                } else {
                    files.insert(
                        path.clone(),
                        ChildEdit {
                            path,
                            base,
                            first_target: target.clone(),
                            target,
                            first_operation: operation,
                        },
                    );
                }
            }
            let files = files
                .into_values()
                .filter(|edit| edit.base != edit.target)
                .collect();
            Ok(ChildIntegration {
                worker,
                scope,
                branch,
                launch_commit,
                files,
            })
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
