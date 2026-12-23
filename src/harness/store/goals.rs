use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    objective: String,
    acceptance: String,
    checkpoint: Option<Checkpoint>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    summary: String,
    due_in_minutes: u32,
}

#[derive(Serialize)]
pub struct Goal {
    pub id: u64,
    revision: u64,
    state: String,
    objective: String,
    acceptance: String,
    checkpoint: Option<String>,
    due_at: Option<u64>,
    noticed_at: Option<u64>,
}

impl Goal {
    pub fn display(&self) -> String {
        let mut text = format!(
            "#{} · revision {} · {}\n{}\nAcceptance · {}",
            self.id, self.revision, self.state, self.objective, self.acceptance
        );
        if let Some(checkpoint) = &self.checkpoint {
            text.push_str(&format!("\nCheckpoint · {checkpoint}"));
        }
        if self.noticed_at.is_some() && self.state == "open" {
            text.push_str(" · Due");
        } else if let Some(due) = self.due_at.filter(|_| self.state == "open") {
            let minutes = due.saturating_sub(crate::now()).div_ceil(60);
            text.push_str(&format!(" · due in {minutes} min"));
        }
        text
    }
}

fn check_draft(draft: &Draft, now: u64) -> Result<(Option<&str>, Option<u64>)> {
    let text = |s: &str| {
        !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control) && clean(s) == s
    };
    ensure!(
        text(&draft.objective) && text(&draft.acceptance),
        "use a one-line objective and acceptance condition of at most 512 bytes each"
    );
    let Some(checkpoint) = &draft.checkpoint else {
        return Ok((None, None));
    };
    ensure!(
        text(&checkpoint.summary) && checkpoint.due_in_minutes <= 525_600,
        "use a short checkpoint due within 365 days"
    );
    let due = now + u64::from(checkpoint.due_in_minutes) * 60;
    Ok((Some(checkpoint.summary.trim()), Some(due)))
}

fn authorized(db: &Connection, run: &str, thread: &str) -> Result<String> {
    db.query_row(
        "SELECT r.device FROM runs r JOIN devices d ON d.id=r.device
         WHERE r.id=?1 AND r.thread=?2 AND r.phase='running' AND d.revoked=0 AND d.role='operator'",
        params![run, thread],
        |row| row.get(0),
    )
    .context("run stopped or goal scope unavailable")
}

impl Db {
    pub fn goals(&self, thread: &str, before: Option<u64>) -> Result<Vec<Goal>> {
        ensure!(valid(thread), "invalid thread");
        self.with(|db| {
            let mut stmt = db.prepare(
                "SELECT g.id,g.revision,g.state,g.objective,g.acceptance,g.checkpoint,g.due_at,c.noticed_at
                 FROM goals g LEFT JOIN goal_checkpoints c ON c.goal=g.id AND c.revision=g.revision
                 WHERE g.thread=?1 AND g.state!='archived' AND (?2 IS NULL OR g.id<?2)
                 ORDER BY g.id DESC LIMIT 25",
            )?;
            let rows = stmt.query_map(params![thread,before], |row| Ok(Goal {
                id:row.get(0)?, revision:row.get(1)?, state:row.get(2)?, objective:row.get(3)?,
                acceptance:row.get(4)?, checkpoint:row.get(5)?, due_at:row.get(6)?, noticed_at:row.get(7)?,
            }))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn add_goal(&self, run: &str, thread: &str, draft: Draft) -> Result<String> {
        let (checkpoint, due) = check_draft(&draft, crate::now())?;
        self.write(|db| {
            let actor = authorized(db, run, thread)?;
            db.execute(
                "INSERT INTO goals (thread,owner,objective,acceptance,checkpoint,due_at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![thread,actor,draft.objective.trim(),draft.acceptance.trim(),checkpoint,due],
            )?;
            let id = db.last_insert_rowid();
            emit(db, run, "goal", &json!({"id":id,"revision":1,"state":"open"}))?;
            Ok(format!("Created goal #{id} · revision 1"))
        })
    }

    pub fn revise_goal(
        &self,
        run: &str,
        thread: &str,
        id: u64,
        revision: u64,
        draft: Draft,
    ) -> Result<String> {
        let (checkpoint, due) = check_draft(&draft, crate::now())?;
        self.write(|db| {
            authorized(db, run, thread)?;
            let changed = db.execute(
                "UPDATE goals SET revision=revision+1,objective=?4,acceptance=?5,checkpoint=?6,due_at=?7
                 WHERE thread=?1 AND id=?2 AND revision=?3 AND state='open'",
                params![thread,id,revision,draft.objective.trim(),draft.acceptance.trim(),checkpoint,due],
            )?;
            ensure!(changed == 1, "goal is closed, missing from this thread or has a newer revision; use /goals");
            emit(db, run, "goal", &json!({"id":id,"revision":revision+1,"state":"open"}))?;
            Ok(format!("Updated goal #{id} · revision {}", revision + 1))
        })
    }

    pub fn close_goal(
        &self,
        run: &str,
        thread: &str,
        id: u64,
        revision: u64,
        archive: bool,
    ) -> Result<String> {
        let state = if archive { "archived" } else { "completed" };
        self.write(|db| {
            authorized(db, run, thread)?;
            let changed = db.execute(
                "UPDATE goals SET revision=revision+1,state=?4,due_at=NULL
                 WHERE thread=?1 AND id=?2 AND revision=?3 AND (state='open' OR (?4='archived' AND state='completed'))",
                params![thread,id,revision,state],
            )?;
            ensure!(changed == 1, "goal is closed, missing from this thread or has a newer revision; use /goals");
            emit(db, run, "goal", &json!({"id":id,"revision":revision+1,"state":state}))?;
            Ok(format!("Goal #{id} {state} · revision {}", revision + 1))
        })
    }

    pub fn notice_due_goals(&self, now: u64) -> Result<usize> {
        self.write(|db| {
            Ok(db.execute(
                "INSERT INTO goal_checkpoints (goal,revision,noticed_at)
             SELECT g.id,g.revision,?1 FROM goals g
             WHERE g.state='open' AND g.due_at<=?1 AND NOT EXISTS (
                 SELECT 1 FROM goal_checkpoints c WHERE c.goal=g.id AND c.revision=g.revision
             ) ORDER BY g.due_at,g.id LIMIT 64",
                [now],
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_due_checkpoints_once_per_revision() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("state");
        let db = Db::open(&home)?;
        db.write(|conn| {
            conn.execute(
                "INSERT INTO goals (thread,owner,objective,acceptance,checkpoint,due_at)
                 VALUES ('main','operator','Delivery','Verified check','Run a review',1000)",
                [],
            )?;
            Ok(())
        })?;
        assert_eq!(db.notice_due_goals(999)?, 0);
        assert_eq!(db.notice_due_goals(1000)?, 1);
        assert_eq!(db.notice_due_goals(2000)?, 0);
        assert_eq!(db.goals("main", None)?[0].noticed_at, Some(1000));
        assert!(db.goals("other", None)?.is_empty());
        drop(db);
        let db = Db::open(&home)?;
        assert_eq!(db.notice_due_goals(3000)?, 0);
        db.write(|conn| {
            conn.execute("UPDATE goals SET revision=2,due_at=4000", [])?;
            Ok(())
        })?;
        assert_eq!(db.goals("main", None)?[0].noticed_at, None);
        assert_eq!(db.notice_due_goals(3999)?, 0);
        assert_eq!(db.notice_due_goals(4000)?, 1);
        assert_eq!(db.goals("main", None)?[0].noticed_at, Some(4000));
        Ok(())
    }
}
