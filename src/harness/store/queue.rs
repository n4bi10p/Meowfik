use super::*;

pub struct QueuedTurn {
    pub run: String,
    pub device: String,
    pub route: String,
    pub turn: Turn,
}

pub(super) fn check_admission(db: &Connection, turn: &Turn, workspace: Option<&str>) -> Result<()> {
    if let Some(worker) = &turn.worker {
        ensure!(
            workspace.is_some(),
            "the selected worker workspace must be online to queue a turn"
        );
        ensure!(worker_active(db, worker)?, "worker grant is unavailable");
    }
    let count: u64 = db.query_row("SELECT count(*) FROM queued_turns", [], |row| row.get(0))?;
    ensure!(count < 64, "follow-up queue is full");
    Ok(())
}

pub(super) fn has_waiting(db: &Connection, thread: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM queued_turns q JOIN runs r ON q.run=r.id WHERE r.thread=?1)",
        [thread],
        |row| row.get(0),
    )?)
}

pub(super) fn admit(db: &Connection, run: &str, route: &str, turn: &Turn) -> Result<()> {
    db.execute(
        "INSERT INTO queued_turns(run,route,text) VALUES(?1,?2,?3)",
        params![run, route, turn.text],
    )?;
    emit(db, run, "queued", &json!({"worker":turn.worker}))
}

pub(super) fn delete(db: &Connection, run: &str) -> Result<()> {
    db.execute("DELETE FROM queued_turns WHERE run=?1", [run])?;
    Ok(())
}

fn retire(db: &Connection, run: &str, reason: &str) -> Result<()> {
    delete(db, run)?;
    // Queued runs have no children. Snapshots can predate the child ledger.
    set_phase(db, run, "cancelled", json!({"reason":reason}))
}

pub fn retire_restored(db: &Connection) -> Result<()> {
    let mut stmt = db.prepare("SELECT run FROM queued_turns ORDER BY seq")?;
    let turns = stmt.query_map([], |row| row.get::<_, String>(0))?;
    for run in turns.collect::<rusqlite::Result<Vec<_>>>()? {
        retire(db, &run, "restored from backup; submit again to run")?;
    }
    Ok(())
}

pub(super) fn retire_device(db: &Connection, device: &str) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT r.id,r.device FROM queued_turns q JOIN runs r ON q.run=r.id
         WHERE r.device=?1 OR r.worker=?1 ORDER BY q.seq",
    )?;
    let turns = stmt.query_map([device], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for (run, owner) in turns.collect::<rusqlite::Result<Vec<_>>>()? {
        let reason = if owner == device {
            "device revoked"
        } else {
            "worker revoked"
        };
        retire(db, &run, reason)?;
    }
    Ok(())
}

impl Db {
    pub fn ready_queue(&self) -> Result<Vec<QueuedTurn>> {
        self.with(|db| {
            if !slot_available(db)? {
                return Ok(Vec::new());
            }
            let mut stmt = db.prepare(
                "SELECT r.id,r.device,r.thread,r.request,q.text,r.worker,w.workspace,q.route
                 FROM queued_turns q JOIN runs r ON q.run=r.id
                 LEFT JOIN run_workspaces w ON w.run=r.id
                 WHERE NOT EXISTS(SELECT 1 FROM runs a WHERE a.thread=r.thread
                                AND a.phase NOT IN ('failed','completed','cancelled','denied','queued'))
                 AND NOT EXISTS(SELECT 1 FROM queued_turns older JOIN runs previous ON older.run=previous.id
                                WHERE previous.thread=r.thread AND older.seq<q.seq)
                 ORDER BY q.seq",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(QueuedTurn {
                    run: row.get(0)?,
                    device: row.get(1)?,
                    route: row.get(7)?,
                    turn: Turn {
                        thread: row.get(2)?,
                        id: row.get(3)?,
                        text: row.get(4)?,
                        worker: row.get(5)?,
                        worker_scope: row.get(6)?,
                        model_revision: None,
                        steer: None,
                        enqueue: false,
                    },
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn claim_queued(&self, pending: &QueuedTurn) -> Result<bool> {
        self.write(|db| {
            if !operator_active(db, &pending.device)? || !slot_available(db)? {
                return Ok(false);
            }
            if let Some(scope) = &pending.turn.worker_scope
                && children::checkout_busy(db, scope, true)?
            {
                return Ok(false);
            }
            let started = db.execute(
                "UPDATE runs SET phase='running' WHERE id=?1 AND phase='queued'
                 AND NOT EXISTS(SELECT 1 FROM runs a WHERE a.thread=?2
                                AND a.phase NOT IN ('failed','completed','cancelled','denied','queued'))",
                params![pending.run, pending.turn.thread],
            )? == 1;
            if started {
                delete(db, &pending.run)?;
                emit(db, &pending.run, "user", &json!(pending.turn.text))?;
            }
            Ok(started)
        })
    }
}
