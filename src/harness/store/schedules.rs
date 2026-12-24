use super::*;

mod checks;
pub(in crate::harness) use checks::CheckOccurrence;

const REVIEW_BATCH: u32 = 16;
const PAGE: u32 = 25;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub name: String,
    pub thread: String,
    pub every_minutes: u32,
    pub starts_at: Option<u64>,
}

impl Draft {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid(&self.name)
                && valid(&self.thread)
                && (1..=525_600).contains(&self.every_minutes)
                && self.starts_at.is_none_or(|at| at <= 253_402_300_799),
            "use a valid name and thread, an interval of 1–525600 minutes, and a UTC timestamp"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Pause,
    Resume,
    Cancel,
}

#[derive(Deserialize, Serialize)]
pub struct Schedule {
    pub name: String,
    pub thread: String,
    pub every_minutes: u32,
    starts_at: Option<u64>,
    pub next_at: u64,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_name: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct Review {
    pub occurrence: u64,
    pub reviewed_at: u64,
    pub coalesced: u64,
    pub notifications: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<CheckReport>,
}

#[derive(Deserialize, Serialize)]
pub struct CheckReport {
    pub operation: String,
    pub state: String,
    pub output: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct Notice {
    pub id: u64,
    pub thread: String,
    pub schedule: String,
    pub goal: u64,
    pub revision: u64,
    pub created_at: u64,
    pub read_at: Option<u64>,
    pub checkpoint: Option<String>,
}

fn schedule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
    Ok(Schedule {
        name: row.get(0)?,
        thread: row.get(1)?,
        every_minutes: row.get(2)?,
        starts_at: row.get(3)?,
        next_at: row.get(4)?,
        state: row.get(5)?,
        check_worker: row.get(6)?,
        check_name: row.get(7)?,
    })
}

fn read_schedule(db: &Connection, owner: &str, name: &str) -> Result<Option<Schedule>> {
    Ok(db
        .query_row(
            "SELECT s.name,s.thread,s.every_minutes,s.requested_start,s.next_at,s.state,c.worker,c.check_name
         FROM goal_schedules s LEFT JOIN scheduled_check_bindings c USING (owner,name)
         WHERE s.owner=?1 AND s.name=?2",
            params![owner, name],
            schedule_row,
        )
        .optional()?)
}

pub(super) fn retire_device(db: &Connection, owner: &str) -> Result<()> {
    db.execute(
        "UPDATE goal_schedules SET state='cancelled' WHERE state!='cancelled'
          AND (owner=?1 OR EXISTS(SELECT 1 FROM scheduled_check_bindings c
            WHERE c.owner=goal_schedules.owner AND c.name=goal_schedules.name AND c.worker=?1))",
        [owner],
    )?;
    Ok(())
}

fn insert_schedule(db: &Connection, owner: &str, draft: &Draft, now: u64) -> Result<()> {
    let count: u32 = db.query_row(
        "SELECT count(*) FROM goal_schedules WHERE state!='cancelled'",
        [],
        |row| row.get(0),
    )?;
    ensure!(count < 64, "gateway schedule limit reached");
    db.execute(
        "INSERT INTO goal_schedules(owner,name,thread,every_minutes,requested_start,next_at) VALUES(?1,?2,?3,?4,?5,?6)",
        params![owner,draft.name,draft.thread,draft.every_minutes,draft.starts_at,draft.starts_at.unwrap_or(now)],
    )?;
    Ok(())
}

fn occurrence(next_at: u64, minutes: u64, now: u64) -> (u64, u64, u64) {
    let interval = minutes * 60;
    let missed = (now - next_at) / interval;
    let current = next_at + missed * interval;
    (current, current + interval, missed)
}

pub fn pause_restored(db: &Connection) -> Result<()> {
    db.execute(
        "UPDATE goal_schedules SET state='paused' WHERE state='active'",
        [],
    )?;
    Ok(())
}

impl Db {
    pub fn add_schedule(&self, owner: &str, draft: Draft, now: u64) -> Result<Schedule> {
        draft.validate()?;
        self.write(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            if let Some(existing) = read_schedule(db, owner, &draft.name)? {
                ensure!(
                    existing.check_worker.is_none()
                        && existing.thread == draft.thread
                        && existing.every_minutes == draft.every_minutes
                        && existing.starts_at == draft.starts_at,
                    "a different schedule already uses that name"
                );
                return Ok(existing);
            }
            insert_schedule(db, owner, &draft, now)?;
            read_schedule(db, owner, &draft.name)?.context("schedule was not saved")
        })
    }

    pub fn schedules(&self, owner: &str) -> Result<Vec<Schedule>> {
        self.with(|db| {
            let mut stmt = db.prepare_cached(
                "SELECT s.name,s.thread,s.every_minutes,s.requested_start,s.next_at,s.state,c.worker,c.check_name
                 FROM goal_schedules s LEFT JOIN scheduled_check_bindings c USING (owner,name)
                 WHERE s.owner=?1 AND s.state!='cancelled' ORDER BY s.name LIMIT 64",
            )?;
            Ok(stmt
                .query_map([owner], schedule_row)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn change_schedule(
        &self,
        owner: &str,
        name: &str,
        change: Change,
        now: u64,
    ) -> Result<Schedule> {
        self.write(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            let old = read_schedule(db, owner, name)?
                .context("no schedule with that name for this device")?;
            let state = match change {
                Change::Pause => "paused",
                Change::Resume => "active",
                Change::Cancel => "cancelled",
            };
            if old.state == state {
                return Ok(old);
            }
            ensure!(
                old.state != "cancelled",
                "use a new name after cancelling a schedule"
            );
            let next_at = if state == "active" {
                old.next_at.max(now)
            } else {
                old.next_at
            };
            db.execute(
                "UPDATE goal_schedules SET state=?3,next_at=?4 WHERE owner=?1 AND name=?2",
                params![owner, name, state, next_at],
            )?;
            Ok(Schedule {
                state: state.into(),
                next_at,
                ..old
            })
        })
    }

    pub fn review_schedule_runs(
        &self,
        owner: &str,
        name: &str,
        before: Option<u64>,
    ) -> Result<Vec<Review>> {
        ensure!(valid(name), "invalid schedule name");
        self.with(|db| {
            ensure!(read_schedule(db, owner, name)?.is_some(), "no schedule with that name for this device");
            let mut stmt = db.prepare_cached(
                "SELECT r.occurrence,r.reviewed_at,r.coalesced,r.notifications,c.operation,c.state,c.output
                 FROM schedule_reviews r LEFT JOIN scheduled_check_reviews c USING (owner,name,occurrence)
                 WHERE r.owner=?1 AND r.name=?2 AND (?3 IS NULL OR r.occurrence<?3) ORDER BY r.occurrence DESC LIMIT ?4",
            )?;
            Ok(stmt.query_map(params![owner,name,before,PAGE], |row| {
                let check = if let Some(operation) = row.get::<_, Option<String>>(4)? {
                    Some(CheckReport { operation, state: row.get(5)?, output: row.get(6)? })
                } else { None };
                Ok(Review {
                occurrence:row.get(0)?, reviewed_at:row.get(1)?, coalesced:row.get(2)?, notifications:row.get(3)?,
                check,
            })})?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn review_due_schedules(&self, now: u64) -> Result<usize> {
        self.write(|db| {
            let mut stmt = db.prepare_cached(
                "SELECT s.owner,s.name,s.thread,s.every_minutes,s.next_at FROM goal_schedules s
                 JOIN devices d ON d.id=s.owner WHERE s.state='active' AND s.next_at<=?1 AND d.revoked=0 AND d.role='operator'
                   AND NOT EXISTS(SELECT 1 FROM scheduled_check_bindings c WHERE c.owner=s.owner AND c.name=s.name)
                 ORDER BY s.next_at,s.owner,s.name LIMIT ?2",
            )?;
            let due = stmt.query_map(params![now,REVIEW_BATCH], |row| Ok((
                row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,u64>(3)?,row.get::<_,u64>(4)?,
            )))?.collect::<rusqlite::Result<Vec<_>>>()?;
            for (owner, name, thread, minutes, next_at) in &due {
                let (occurrence, next, missed) = occurrence(*next_at, *minutes, now);
                let added = notice_due(db, owner, name, thread, now)?;
                db.execute(
                    "INSERT INTO schedule_reviews(owner,name,occurrence,reviewed_at,coalesced,notifications)
                     VALUES(?1,?2,?3,?4,?5,?6)",params![owner,name,occurrence,now,missed,added],
                )?;
                db.execute("UPDATE goal_schedules SET next_at=?3 WHERE owner=?1 AND name=?2",
                    params![owner,name,next])?;
                db.execute(
                    "DELETE FROM schedule_reviews WHERE owner=?1 AND name=?2 AND occurrence<= (
                         SELECT occurrence FROM schedule_reviews WHERE owner=?1 AND name=?2 ORDER BY occurrence DESC LIMIT 1 OFFSET 128)",
                    params![owner,name],
                )?;
            }
            Ok(due.len())
        })
    }

    pub fn inbox(
        &self,
        owner: &str,
        after: Option<u64>,
        before: Option<u64>,
        unread: bool,
    ) -> Result<Vec<Notice>> {
        ensure!(
            after.is_none() || before.is_none(),
            "choose an after or before cursor"
        );
        self.with(|db| {
            let direction = if after.is_some() { "ASC" } else { "DESC" };
            let mut stmt = db.prepare_cached(&format!(
                "SELECT n.id,n.thread,n.schedule,n.goal,n.revision,n.created_at,n.read_at,g.checkpoint
                 FROM inbox_notices n LEFT JOIN goals g ON g.id=n.goal AND g.revision=n.revision AND g.state='open'
                 WHERE n.owner=?1 AND (?2 IS NULL OR n.id>?2) AND (?3 IS NULL OR n.id<?3) AND (NOT ?4 OR n.read_at IS NULL)
                 ORDER BY n.id {direction} LIMIT ?5"
            ))?;
            Ok(stmt.query_map(params![owner,after,before,unread,PAGE], |row| Ok(Notice {
                id:row.get(0)?,thread:row.get(1)?,schedule:row.get(2)?,goal:row.get(3)?,revision:row.get(4)?,
                created_at:row.get(5)?,read_at:row.get(6)?,checkpoint:row.get(7)?,
            }))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn read_notice(&self, owner: &str, id: u64, now: u64) -> Result<Value> {
        self.write(|db| {
            ensure!(operator_active(db,owner)?, "operator grant is unavailable");
            let read = db.query_row(
                "UPDATE inbox_notices SET read_at=coalesce(read_at,?3) WHERE owner=?1 AND id=?2 RETURNING read_at",
                params![owner,id,now], |row| row.get::<_,u64>(0),
            ).context("no inbox item for this device")?;
            Ok(json!({"id":id,"read_at":read}))
        })
    }
}

fn notice_due(
    db: &Connection,
    owner: &str,
    schedule: &str,
    thread: &str,
    now: u64,
) -> Result<usize> {
    let added = db.execute(
        "INSERT OR IGNORE INTO inbox_notices(owner,thread,schedule,goal,revision,created_at)
         SELECT g.owner,g.thread,?3,g.id,g.revision,?4 FROM goals g
         WHERE g.owner=?1 AND g.thread=?2 AND g.state='open' AND g.due_at<=?4
           AND NOT EXISTS(SELECT 1 FROM inbox_notices n WHERE n.owner=g.owner AND n.goal=g.id AND n.revision=g.revision)
         ORDER BY g.due_at,g.id LIMIT 64", params![owner,thread,schedule,now],
    )?;
    if added > 0 {
        db.execute(
            "INSERT OR IGNORE INTO goal_checkpoints(goal,revision,noticed_at)
             SELECT goal,revision,created_at FROM inbox_notices WHERE owner=?1 AND schedule=?2 AND created_at=?3",
            params![owner,schedule,now],
        )?;
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missed_ticks_coalesce_and_overlapping_schedules_notify_once_per_goal_revision() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let db = Db::open(&home)?;
        let user = db.pair("operator", &home.join("operator.token"))?;
        let owner = user["device"].as_str().unwrap();
        db.write(|conn| {
            conn.execute(
                "INSERT INTO goals(thread,owner,objective,acceptance,checkpoint,due_at)
                 VALUES('work',?1,'Goal','Evidence','Review',900)",
                [owner],
            )?;
            Ok(())
        })?;
        let schedule = |name: &str, starts_at| Draft {
            name: name.into(),
            thread: "work".into(),
            every_minutes: 1,
            starts_at: Some(starts_at),
        };
        db.add_schedule(owner, schedule("review", 1000), 999)?;
        assert_eq!(db.review_due_schedules(999)?, 0);
        assert_eq!(db.review_due_schedules(1151)?, 1);
        let reviews = db.review_schedule_runs(owner, "review", None)?;
        assert_eq!(
            (
                reviews[0].occurrence,
                reviews[0].coalesced,
                reviews[0].notifications
            ),
            (1120, 2, 1)
        );
        assert_eq!(db.review_due_schedules(1151)?, 0);
        db.add_schedule(owner, schedule("overlap", 1170), 1170)?;
        assert_eq!(db.review_due_schedules(1180)?, 2);
        assert_eq!(db.inbox(owner, None, None, false)?.len(), 1);
        assert!(db.inbox("another-device", None, None, false)?.is_empty());
        db.change_schedule(owner, "overlap", Change::Cancel, 1181)?;
        db.change_schedule(owner, "review", Change::Pause, 1181)?;
        assert_eq!(db.review_due_schedules(1500)?, 0);
        db.change_schedule(owner, "review", Change::Resume, 1500)?;
        assert_eq!(db.review_due_schedules(1500)?, 1);
        assert_eq!(db.inbox(owner, None, None, false)?.len(), 1);
        db.write(|conn| {
            conn.execute(
                "UPDATE goals SET revision=2,checkpoint='New review',due_at=1501",
                [],
            )?;
            Ok(())
        })?;
        assert_eq!(db.review_due_schedules(1560)?, 1);
        let newer = db.inbox(owner, Some(1), None, true)?;
        assert_eq!(newer.len(), 1);
        assert_eq!(newer[0].checkpoint.as_deref(), Some("New review"));
        assert_eq!(newer[0].revision, 2);
        assert_eq!(
            db.read_notice(owner, newer[0].id, 1561)?,
            db.read_notice(owner, newer[0].id, 1562)?
        );
        assert!(db.inbox(owner, Some(1), None, true)?.is_empty());
        db.revoke(owner)?;
        assert_eq!(db.review_due_schedules(2000)?, 0);
        assert!(db.schedules(owner)?.is_empty());
        Ok(())
    }
}
