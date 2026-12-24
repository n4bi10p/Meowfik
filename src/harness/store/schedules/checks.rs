use super::*;

pub(in crate::harness) struct CheckOccurrence {
    pub operation: String,
    pub worker: String,
    pub workspace: String,
    pub fingerprint: String,
    pub check_name: Option<String>,
}

impl Db {
    pub fn enroll_check_schedule(
        &self,
        run: &str,
        draft: &Draft,
        worker: &str,
        workspace: &str,
        check: &sandbox::RegisteredCheck,
        now: u64,
    ) -> Result<String> {
        draft.validate()?;
        self.write(|db| {
            let (state, operation) = approval_state(db, run)?;
            ensure!(
                state == "approved",
                "check schedule approval is unavailable"
            );
            let owner: String = db
                .query_row(
                    "SELECT r.device FROM runs r JOIN run_workspaces w ON w.run=r.id
                 WHERE r.id=?1 AND r.thread=?2 AND r.worker=?3 AND w.workspace=?4",
                    params![run, draft.thread, worker, workspace],
                    |row| row.get(0),
                )
                .context("check schedule workspace changed since review")?;
            ensure!(
                operator_active(db, &owner)? && worker_active(db, worker)?,
                "check schedule device grant is unavailable"
            );
            ensure!(
                read_schedule(db, &owner, &draft.name)?.is_none(),
                "a schedule already uses that name"
            );
            insert_schedule(db, &owner, draft, now)?;
            db.execute(
                "INSERT INTO scheduled_check_bindings (owner,name,worker,workspace,fingerprint,check_name)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![owner, draft.name, worker, workspace, check.fingerprint, check.name],
            )?;
            emit(
                db,
                run,
                "receipt",
                &json!({"operation":operation,"tool":"schedule_check",
                "path":draft.name,"worker":worker,"fingerprint":check.fingerprint,"check":check.name}),
            )?;
            let message = format!(
                "Scheduled registered check {} · every {} min",
                draft.name, draft.every_minutes
            );
            transition(db, run, "completed", json!(message))?;
            Ok(message)
        })
    }

    pub fn claim_due_check(&self, now: u64) -> Result<Option<CheckOccurrence>> {
        self.write(|db| {
            let pending: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM scheduled_check_reviews WHERE state='running')",
                [], |row| row.get(0),
            )?;
            if pending {
                return Ok(None);
            }
            let due = db.query_row(
                "SELECT s.owner,s.name,s.every_minutes,s.next_at,c.worker,c.workspace,c.fingerprint,c.check_name
                 FROM goal_schedules s JOIN scheduled_check_bindings c USING(owner,name)
                 JOIN devices d ON d.id=s.owner
                 WHERE s.state='active' AND s.next_at<=?1 AND d.revoked=0 AND d.role='operator'
                 ORDER BY s.next_at,s.owner,s.name LIMIT 1",
                [now], |row| Ok((
                    row.get::<_,String>(0)?, row.get::<_,String>(1)?, row.get::<_,u64>(2)?, row.get::<_,u64>(3)?,
                    row.get::<_,String>(4)?, row.get::<_,String>(5)?, row.get::<_,String>(6)?,
                    row.get::<_,Option<String>>(7)?,
                )),
            ).optional()?;
            let Some((owner, name, minutes, next_at, worker, workspace, fingerprint, check_name)) = due else {
                return Ok(None);
            };
            let (tick, next, missed) = occurrence(next_at, minutes, now);
            let operation = uuid();
            db.execute(
                "INSERT INTO schedule_reviews(owner,name,occurrence,reviewed_at,coalesced,notifications)
                 VALUES(?1,?2,?3,?4,?5,0)",
                params![owner,name,tick,now,missed],
            )?;
            db.execute(
                "INSERT INTO scheduled_check_reviews(owner,name,occurrence,operation,state)
                 VALUES(?1,?2,?3,?4,'running')",
                params![owner,name,tick,operation],
            )?;
            db.execute("UPDATE goal_schedules SET next_at=?3 WHERE owner=?1 AND name=?2", params![owner,name,next])?;
            db.execute(
                "DELETE FROM schedule_reviews WHERE owner=?1 AND name=?2 AND occurrence<=(
                   SELECT occurrence FROM schedule_reviews WHERE owner=?1 AND name=?2
                     ORDER BY occurrence DESC LIMIT 1 OFFSET 128)",
                params![owner,name],
            )?;
            db.execute(
                "DELETE FROM scheduled_check_reviews WHERE owner=?1 AND name=?2 AND NOT EXISTS(
                   SELECT 1 FROM schedule_reviews r WHERE r.owner=?1 AND r.name=?2
                     AND r.occurrence=scheduled_check_reviews.occurrence)",
                params![owner,name],
            )?;
            Ok(Some(CheckOccurrence { operation, worker, workspace, fingerprint, check_name }))
        })
    }

    pub fn scheduled_check_active(&self, operation: &str) -> Result<bool> {
        self.with(|db| Ok(db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM scheduled_check_reviews r
                JOIN goal_schedules s USING(owner,name)
                JOIN scheduled_check_bindings c USING(owner,name)
                JOIN devices owner ON owner.id=s.owner
                JOIN devices worker ON worker.id=c.worker
                WHERE r.operation=?1 AND r.state='running' AND s.state='active'
                   AND owner.role='operator' AND owner.revoked=0 AND worker.role='worker' AND worker.revoked=0
            )",
            [operation], |row| row.get(0),
        )?))
    }

    pub fn finish_scheduled_check(
        &self,
        operation: &str,
        state: &str,
        output: &str,
        pause: bool,
    ) -> Result<()> {
        let mut output = clean(output);
        const LIMIT: usize = 8 * 1024;
        const TRUNCATED: &str = "\n[Check output truncated]";
        if output.len() > LIMIT {
            output.truncate(output.floor_char_boundary(LIMIT - TRUNCATED.len()));
            output.push_str(TRUNCATED);
        }
        self.write(|db| {
            let (owner, name): (String,String) = db.query_row(
                "UPDATE scheduled_check_reviews SET state=?2,output=?3 WHERE operation=?1 AND state='running'
                 RETURNING owner,name",
                params![operation,state,output], |row| Ok((row.get(0)?,row.get(1)?)),
            ).context("scheduled check occurrence is unavailable")?;
            if pause {
                db.execute("UPDATE goal_schedules SET state='paused' WHERE owner=?1 AND name=?2 AND state='active'",
                    params![owner,name])?;
            }
            Ok(())
        })
    }
}
