//! Local M0 protocol rehearsal. One thread, one proposed edit per run.
//! A principal here is a local label, not a network authentication mechanism.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub enum Command {
    #[serde(rename = "turns.start")]
    StartTurn,
    #[serde(rename = "demo.timeout")]
    SetTimeout { timeout_ms: u64 },
    #[serde(rename = "approvals.decide")]
    Approve { run_id: String, allow: bool },
    #[serde(rename = "runs.cancel")]
    Cancel { run_id: String },
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Attach {
    pub after: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerResult {
    pub run_id: String,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Pending,
    Queued,
    Applied,
    Completed,
    Denied,
    Cancelled,
    Expired,
}

impl State {
    pub fn active(self) -> bool {
        matches!(self, Self::Pending | Self::Queued | Self::Applied)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub seq: u64,
    pub state: State,
    pub before: u64,
    pub after: u64,
    pub expires: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Event {
    pub at: u64,
    pub run: Run,
}

pub struct Store(Connection);

fn current(db: &Connection) -> Result<Option<Run>> {
    let raw: Option<String> =
        db.query_row("SELECT current_run FROM thread WHERE id=1", [], |r| {
            r.get(0)
        })?;
    Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
}

fn timeout(db: &Connection) -> Result<u64> {
    Ok(
        db.query_row("SELECT timeout_ms FROM fixture WHERE id=1", [], |r| {
            r.get(0)
        })?,
    )
}

fn record(tx: &rusqlite::Transaction, mut run: Run, state: State, now: u64) -> Result<Run> {
    run.state = state;
    run.seq = tx.query_row(
        "UPDATE thread SET seq=seq+1 WHERE id=1 RETURNING seq",
        [],
        |r| r.get(0),
    )?;
    let data = serde_json::to_string(&run)?;
    tx.execute("UPDATE thread SET current_run=?1 WHERE id=1", [&data])?;
    tx.execute(
        "INSERT INTO events(seq,at,snapshot) VALUES(?1,?2,?3)",
        params![run.seq, now, data],
    )?;
    Ok(run)
}

fn journal(db: &Connection, id: &str) -> Result<Option<WorkerResult>> {
    Ok(db
        .query_row(
            "SELECT timeout_ms FROM worker_journal WHERE run_id=?1",
            [id],
            |r| {
                Ok(WorkerResult {
                    run_id: id.into(),
                    timeout_ms: r.get(0)?,
                })
            },
        )
        .optional()?)
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let app: u32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        if version == 0 && app == 0 {
            let empty: bool =
                tx.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get(0)
                })?;
            ensure!(empty, "refusing to initialize an unrelated database");
            tx.execute_batch(include_str!("schema.sql"))?;
        } else {
            ensure!(
                app == 1296389975 && version == 1,
                "unknown database or schema version"
            );
        }
        tx.commit()?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        Ok(Self(db))
    }

    pub fn current(&self) -> Result<Option<Run>> {
        current(&self.0)
    }
    pub fn timeout_ms(&self) -> Result<u64> {
        timeout(&self.0)
    }

    pub fn send(&mut self, principal: &str, id: &str, cmd: Command, now: u64) -> Result<Run> {
        for value in [principal, id] {
            ensure!(
                !value.trim().is_empty() && value.len() <= 128,
                "invalid principal or command ID"
            );
        }
        let digest = Sha256::digest(serde_json::to_vec(&cmd)?);
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<(Vec<u8>, String)> = tx
            .query_row(
                "SELECT digest,snapshot FROM receipts WHERE principal=?1 AND command_id=?2",
                params![principal, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((saved, snapshot)) = existing {
            ensure!(
                saved == digest[..],
                "command ID reused with different payload"
            );
            return Ok(serde_json::from_str(&snapshot)?);
        }
        let mut active = current(&tx)?;
        if matches!(cmd, Command::StartTurn | Command::SetTimeout { .. })
            && let Some(run) = &active
            && matches!(run.state, State::Pending | State::Queued)
            && now >= run.expires
        {
            active = Some(record(&tx, run.clone(), State::Expired, now)?);
        }
        let (run, state) = match cmd {
            Command::StartTurn | Command::SetTimeout { .. } => {
                ensure!(
                    !active.is_some_and(|r| r.state.active()),
                    "run already active"
                );
                let before = timeout(&tx)?;
                let after = match cmd {
                    Command::SetTimeout { timeout_ms } => {
                        ensure!((1..=600_000).contains(&timeout_ms), "use 1–600000 ms");
                        ensure!(timeout_ms != before, "timeout already set to {before} ms");
                        timeout_ms
                    }
                    _ => before.checked_add(2000).context("timeout overflow")?,
                };
                (
                    Run {
                        id: Uuid::new_v4().to_string(),
                        seq: 0,
                        state: State::Pending,
                        before,
                        after,
                        expires: now.checked_add(120).context("timestamp overflow")?,
                    },
                    State::Pending,
                )
            }
            Command::Approve { run_id, allow } => {
                let run = active.context("no proposal")?;
                ensure!(
                    run.id == run_id && run.state == State::Pending,
                    "stale or decided proposal"
                );
                let next = if now >= run.expires {
                    State::Expired
                } else if allow {
                    State::Queued
                } else {
                    State::Denied
                };
                (run, next)
            }
            Command::Cancel { run_id } => {
                let run = active.context("no run")?;
                ensure!(
                    run.id == run_id && matches!(run.state, State::Pending | State::Queued),
                    "cannot cancel this run"
                );
                (run, State::Cancelled)
            }
        };
        let receipt = record(&tx, run, state, now)?;
        tx.execute(
            "INSERT INTO receipts VALUES(?1,?2,?3,?4)",
            params![principal, id, &digest[..], serde_json::to_string(&receipt)?],
        )?;
        tx.commit()?;
        Ok(receipt)
    }

    // Commit the simulated edit and its worker receipt together. A lost reply
    // can then be recovered even when the gateway hasn't seen the result.
    pub fn perform(&mut self, id: &str, now: u64) -> Result<WorkerResult> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(done) = journal(&tx, id)? {
            return Ok(done);
        }
        let run = current(&tx)?.context("no active run")?;
        ensure!(
            run.id == id && run.state == State::Queued,
            "operation not queued"
        );
        ensure!(now < run.expires, "approval expired");
        let result = Self::apply(&tx, run, now)?;
        tx.commit()?;
        Ok(result)
    }

    fn apply(tx: &rusqlite::Transaction, run: Run, now: u64) -> Result<WorkerResult> {
        let changed = tx.execute(
            "UPDATE fixture SET timeout_ms=?1 WHERE id=1 AND timeout_ms=?2",
            params![run.after, run.before],
        )?;
        ensure!(changed == 1, "fixture changed since proposal");
        let result = WorkerResult {
            run_id: run.id.clone(),
            timeout_ms: run.after,
        };
        tx.execute(
            "INSERT INTO worker_journal VALUES(?1,?2)",
            params![run.id, run.after],
        )?;
        record(tx, run, State::Applied, now)?;
        Ok(result)
    }

    pub fn finish(&mut self, result: WorkerResult, now: u64) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            journal(&tx, &result.run_id)?.as_ref() == Some(&result),
            "unknown worker result"
        );
        let run = current(&tx)?.context("no current run")?;
        if run.id == result.run_id && run.state == State::Applied {
            record(&tx, run, State::Completed, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn recover(&mut self, now: u64) -> Result<()> {
        // Idle viewers should not acquire a writer lock on every refresh.
        if !self.current()?.is_some_and(|r| {
            matches!(r.state, State::Queued | State::Applied)
                || (r.state == State::Pending && now >= r.expires)
        }) {
            return Ok(());
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(run) = current(&tx)? else {
            return Ok(());
        };
        if matches!(run.state, State::Pending | State::Queued) && now >= run.expires {
            record(&tx, run, State::Expired, now)?;
            tx.commit()?;
            return Ok(());
        }
        // Recheck under the write lock. A competing cancel may have won.
        let result = match run.state {
            State::Queued => Self::apply(&tx, run, now)?,
            State::Applied => journal(&tx, &run.id)?.context("missing worker receipt")?,
            _ => return Ok(()),
        };
        tx.commit()?;
        self.finish(result, now)
    }

    pub fn attach(&mut self, cursor: Attach) -> Result<Vec<Event>> {
        let tx = self.0.transaction()?;
        let high: u64 = tx.query_row("SELECT seq FROM thread WHERE id=1", [], |r| r.get(0))?;
        ensure!(cursor.after <= high, "cursor ahead of thread");
        let mut stmt =
            tx.prepare("SELECT seq,at,snapshot FROM events WHERE seq>?1 ORDER BY seq")?;
        let mut rows = stmt.query([cursor.after])?;
        let mut events = Vec::new();
        let mut seen = cursor.after;
        while let Some(row) = rows.next()? {
            let run: Run = serde_json::from_str(&row.get::<_, String>(2)?)?;
            ensure!(
                run.seq == seen + 1 && row.get::<_, u64>(0)? == run.seq,
                "sequence gap, reload snapshot"
            );
            seen = run.seq;
            events.push(Event {
                at: row.get(1)?,
                run,
            });
        }
        ensure!(seen == high, "missing tail, reload snapshot");
        Ok(events)
    }
}
