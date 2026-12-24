use super::*;

const HOURLY_WATCH_LIMIT: u32 = 16;

pub(in crate::harness) struct CiOccurrence {
    pub operation: String,
    pub target: github_ci::Target,
}

impl Db {
    pub fn enroll_ci_watch(
        &self,
        run: &str,
        draft: &Draft,
        target: &github_ci::Target,
        binding: &str,
        now: u64,
    ) -> Result<String> {
        draft.validate()?;
        target.validate()?;
        ensure!(
            draft.every_minutes >= 5,
            "CI watches run at intervals of at least five minutes"
        );
        self.write(|db| {
            let (state, operation) = approval_state(db, run)?;
            ensure!(state == "approved", "CI watch approval is unavailable");
            let owner: String = db.query_row(
                "SELECT device FROM runs WHERE id=?1 AND thread=?2", params![run,draft.thread],
                |row| row.get(0),
            )?;
            ensure!(operator_active(db, &owner)?, "operator grant is unavailable");
            ensure!(read_schedule(db, &owner, &draft.name)?.is_none(), "a schedule already uses that name");
            insert_schedule(db, &owner, draft, now)?;
            db.execute(
                "INSERT INTO scheduled_ci_bindings(owner,name,repository,ref,binding) VALUES(?1,?2,?3,?4,?5)",
                params![owner,draft.name,target.repository,target.reference,binding],
            )?;
            emit(db, run, "receipt", &json!({"operation":operation,"tool":"schedule_ci",
                "path":draft.name,"repository":target.repository,"ref":target.reference}))?;
            let message = format!("Scheduled GitHub CI watch {} · every {} min", draft.name, draft.every_minutes);
            transition(db, run, "completed", json!(message))?;
            Ok(message)
        })
    }

    pub fn claim_due_ci(&self, now: u64, binding: &str) -> Result<Option<CiOccurrence>> {
        self.write(|db| {
            let available: bool = db.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM scheduled_ci_reviews WHERE state='running')
                  AND NOT EXISTS(SELECT 1 FROM scheduled_ci_cooldowns WHERE binding=?1 AND retry_at>?2)
                  AND (SELECT count(*) FROM scheduled_ci_reviews JOIN schedule_reviews USING(owner,name,occurrence)
                        WHERE reviewed_at>?3)<?4",
                params![binding,now,now.saturating_sub(3600),HOURLY_WATCH_LIMIT], |row| row.get(0),
            )?;
            if !available { return Ok(None); }
            let due = db.query_row(
                "SELECT s.owner,s.name,s.every_minutes,s.next_at,i.repository,i.ref
                 FROM goal_schedules s JOIN scheduled_ci_bindings i USING(owner,name) JOIN devices d ON d.id=s.owner
                 WHERE i.binding=?1 AND s.state='active' AND s.next_at<=?2 AND d.revoked=0 AND d.role='operator'
                 ORDER BY s.next_at,s.owner,s.name LIMIT 1",
                params![binding,now], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,
                    row.get::<_,u64>(2)?,row.get::<_,u64>(3)?,github_ci::Target { repository:row.get(4)?, reference:row.get(5)? })),
            ).optional()?;
            let Some((owner, name, minutes, next_at, target)) = due else { return Ok(None); };
            let (tick, next, missed) = occurrence(next_at, minutes, now);
            let operation = uuid();
            db.execute(
                "INSERT INTO schedule_reviews(owner,name,occurrence,reviewed_at,coalesced,notifications) VALUES(?1,?2,?3,?4,?5,0)",
                params![owner,name,tick,now,missed],
            )?;
            db.execute(
                "INSERT INTO scheduled_ci_reviews(owner,name,occurrence,operation,state) VALUES(?1,?2,?3,?4,'running')",
                params![owner,name,tick,operation],
            )?;
            db.execute("UPDATE goal_schedules SET next_at=?3 WHERE owner=?1 AND name=?2", params![owner,name,next])?;
            db.execute(
                "DELETE FROM schedule_reviews WHERE owner=?1 AND name=?2 AND occurrence<=(
                    SELECT occurrence FROM schedule_reviews WHERE owner=?1 AND name=?2 ORDER BY occurrence DESC LIMIT 1 OFFSET 128)",
                params![owner,name],
            )?;
            db.execute(
                "DELETE FROM scheduled_ci_reviews WHERE owner=?1 AND name=?2 AND NOT EXISTS(
                    SELECT 1 FROM schedule_reviews r WHERE r.owner=?1 AND r.name=?2 AND r.occurrence=scheduled_ci_reviews.occurrence)",
                params![owner,name],
            )?;
            Ok(Some(CiOccurrence { operation, target }))
        })
    }

    pub fn ci_active(&self, operation: &str) -> Result<bool> {
        self.with(|db| Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM scheduled_ci_reviews WHERE operation=?1 AND state='running')",
            [operation], |row| row.get(0),
        )?))
    }

    pub fn finish_ci(
        &self,
        operation: &str,
        binding: &str,
        result: Result<github_ci::Observation>,
        now: u64,
    ) -> Result<()> {
        self.write(|db| {
            let (state, output, signature) = match &result {
                Ok(evidence) => ("completed", clean(&evidence.report), Some(evidence.signature.as_str())),
                Err(error) => ("failed", clean(&error.to_string()), None),
            };
            let mut output = output;
            output.truncate(output.floor_char_boundary(output.len().min(4096)));
            if let Err(error) = &result && let Some(github_ci::Cooldown(retry_at)) = error.downcast_ref() {
                db.execute(
                    "INSERT INTO scheduled_ci_cooldowns(binding,retry_at) VALUES(?1,?2)
                     ON CONFLICT(binding) DO UPDATE SET retry_at=max(retry_at,excluded.retry_at)",
                    params![binding,retry_at],
                )?;
            }
            let finished = db.query_row(
                "UPDATE scheduled_ci_reviews SET state=?2,output=?3 WHERE operation=?1 AND state='running'
                   RETURNING owner,name,occurrence",
                params![operation,state,output], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,u64>(2)?)),
            ).optional()?;
            if let (Some((owner, name, occurrence)), Some(signature)) = (finished, signature) {
                let changed = db.execute(
                    "UPDATE scheduled_ci_bindings SET last_signature=?3 WHERE owner=?1 AND name=?2 AND last_signature IS NOT ?3",
                    params![owner,name,signature],
                )?;
                if changed == 1 {
                    db.execute(
                        "INSERT INTO inbox_notices(owner,thread,schedule,ci_message,created_at)
                         SELECT owner,thread,name,?3,?4 FROM goal_schedules WHERE owner=?1 AND name=?2",
                        params![owner,name,output,now],
                    )?;
                    let notice_id = db.last_insert_rowid() as u64;
                    notifications::enqueue_for_notice(db, &owner, &name, notice_id, now)?;
                    db.execute(
                        "UPDATE schedule_reviews SET notifications=1 WHERE owner=?1 AND name=?2 AND occurrence=?3",
                        params![owner,name,occurrence],
                    )?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_watch_discards_late_evidence_and_recovery_does_not_replay_an_occurrence()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let db = Db::open(&home)?;
        let device = db.pair("operator", &home.join("operator.token"))?;
        let owner = device["device"].as_str().unwrap();
        db.write(|conn| {
            let draft = Draft {
                name: "watch".into(),
                thread: "project".into(),
                every_minutes: 5,
                starts_at: Some(1000),
            };
            insert_schedule(conn, owner, &draft, 1000)?;
            conn.execute(
                "INSERT INTO scheduled_ci_bindings(owner,name,repository,ref,binding)
                VALUES(?1,'watch','fixture/repo','heads/main','fixture-origin')",
                [owner],
            )?;
            Ok(())
        })?;
        let first = db.claim_due_ci(1000, "fixture-origin")?.unwrap();
        db.change_schedule(owner, "watch", Change::Pause, 1001)?;
        db.change_schedule(owner, "watch", Change::Resume, 1002)?;
        assert!(!db.ci_active(&first.operation)?);
        db.finish_ci(
            &first.operation,
            "fixture-origin",
            Ok(github_ci::Observation {
                signature: "late".into(),
                report: "Late evidence".into(),
            }),
            1002,
        )?;
        assert!(db.inbox(owner, None, None, false)?.is_empty());
        assert_eq!(
            db.review_schedule_runs(owner, "watch", None)?[0]
                .ci
                .as_ref()
                .unwrap()
                .state,
            "stopped"
        );
        let second = db.claim_due_ci(1310, "fixture-origin")?.unwrap();
        db.recover()?;
        assert!(!db.ci_active(&second.operation)?);
        assert!(db.claim_due_ci(1310, "fixture-origin")?.is_none());
        assert_eq!(
            db.review_schedule_runs(owner, "watch", None)?[0]
                .ci
                .as_ref()
                .unwrap()
                .state,
            "interrupted"
        );
        Ok(())
    }
}
