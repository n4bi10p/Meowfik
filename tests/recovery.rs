use meowfik::{Attach, Command, State, Store, WorkerResult};
use std::sync::{Arc, Barrier};
use tempfile::tempdir;

fn start() -> Command {
    Command::StartTurn
}
fn approve(run: &str) -> Command {
    Command::Approve {
        run_id: run.into(),
        allow: true,
    }
}

#[test]
fn replay_after_worker_commit_does_not_repeat_write() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("demo.db");
    let mut first = Store::open(&path)?;
    let run = first.send("cli", "1", start(), 100)?;
    let command = approve(&run.id);
    let queued = first.send("phone", "2", command.clone(), 101)?;
    assert_eq!(queued.state, State::Queued);
    let result = first.perform(&run.id, 102)?;
    drop(first); // lost worker reply
    let mut restarted = Store::open(&path)?;
    assert_eq!(run, restarted.send("cli", "1", start(), 500)?);
    assert_eq!(queued, restarted.send("phone", "2", command, 500)?);
    assert!(restarted.send("phone", "2", start(), 500).is_err());
    assert_eq!(result, restarted.perform(&run.id, 501)?);
    restarted.recover(501)?;
    restarted.recover(502)?;
    assert_eq!(restarted.current()?.unwrap().state, State::Completed);
    assert_eq!(restarted.timeout_ms()?, 5000);
    assert_eq!(restarted.attach(Attach { after: 0 })?.len(), 4);
    Ok(())
}

#[test]
fn simultaneous_decisions_have_one_winner() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let p = dir.path().join("demo.db");
    let mut db = Store::open(&p)?;
    let run = db.send("cli", "start", start(), 10)?;
    let gate = Arc::new(Barrier::new(2));
    let handles = [true, false].map(|allow| {
        let mut client = Store::open(&p).unwrap();
        let run_id = run.id.clone();
        let gate = gate.clone();
        std::thread::spawn(move || {
            gate.wait();
            client.send(
                if allow { "cli" } else { "phone" },
                "vote",
                Command::Approve { run_id, allow },
                11,
            )
        })
    });
    let results = handles.map(|h| h.join().unwrap());
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let state = db.current()?.unwrap().state;
    assert!(matches!(state, State::Queued | State::Denied));
    db.recover(12)?;
    assert_eq!(
        db.timeout_ms()?,
        if state == State::Denied { 3000 } else { 5000 }
    );
    Ok(())
}

#[test]
fn expired_cancelled_or_superseded_proposals_cannot_run() -> anyhow::Result<()> {
    let mut db = Store::open(":memory:")?;
    let one = db.send("a", "1", start(), 0)?;
    assert!(db.send("a", "2", start(), 1).is_err());
    let expired = db.send("a", "3", approve(&one.id), one.expires)?;
    assert_eq!(expired.state, State::Expired);
    let two = db.send("a", "4", start(), 200)?;
    assert!(db.send("a", "5", approve(&one.id), 201).is_err());
    assert!(db.perform(&two.id, 201).is_err());
    db.send("a", "6", approve(&two.id), 201)?;
    db.send(
        "b",
        "7",
        Command::Cancel {
            run_id: two.id.clone(),
        },
        202,
    )?;
    assert!(db.perform(&two.id, 203).is_err());
    assert_eq!(db.timeout_ms()?, 3000);
    Ok(())
}

#[test]
fn detect_cursor_gaps_and_reject_forged_result() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("demo.db");
    let mut db = Store::open(&path)?;
    let run = db.send("cli", "1", start(), 1)?;
    db.send("cli", "2", approve(&run.id), 2)?;
    assert!(
        db.finish(
            WorkerResult {
                run_id: run.id,
                timeout_ms: 5000
            },
            3
        )
        .is_err()
    );
    assert_eq!(db.attach(Attach { after: 1 })?.len(), 1);
    assert!(db.attach(Attach { after: 3 }).is_err());
    rusqlite::Connection::open(path)?.execute("DELETE FROM events WHERE seq = 1", [])?;
    assert!(db.attach(Attach { after: 0 }).is_err());
    Ok(())
}

#[test]
fn denial_and_timeout_do_not_change_fixture() -> anyhow::Result<()> {
    let mut db = Store::open(":memory:")?;
    let a = db.send("phone", "1", start(), 20)?;
    let denied = db.send(
        "phone",
        "2",
        Command::Approve {
            run_id: a.id,
            allow: false,
        },
        21,
    )?;
    assert_eq!(denied.state, State::Denied);
    let b = db.send("phone", "3", start(), 22)?;
    db.send("phone", "4", approve(&b.id), 23)?;
    db.recover(b.expires)?;
    assert_eq!(db.current()?.unwrap().state, State::Expired);
    assert_eq!(db.timeout_ms()?, 3000);
    Ok(())
}

#[test]
fn stale_base_rolls_back_and_can_be_cancelled() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("demo.db");
    let mut db = Store::open(&path)?;
    let run = db.send("cli", "1", start(), 1)?;
    db.send("cli", "2", approve(&run.id), 2)?;
    rusqlite::Connection::open(path)?.execute("UPDATE fixture SET timeout_ms=42", [])?;
    assert!(db.recover(3).is_err());
    db.send("cli", "3", Command::Cancel { run_id: run.id }, 4)?;
    assert_eq!(db.timeout_ms()?, 42);
    assert_eq!(db.attach(Attach { after: 2 })?.len(), 1);
    Ok(())
}

#[test]
fn desktop_can_propose_a_specific_timeout_without_bypassing_review() -> anyhow::Result<()> {
    let mut db = Store::open(":memory:")?;
    let set = |timeout_ms| Command::SetTimeout { timeout_ms };
    for invalid in [0, 3000, 600_001] {
        assert!(db.send("desktop", "1", set(invalid), 1).is_err());
    }
    let run = db.send("desktop", "1", set(1250), 2)?;
    assert_eq!(run.state, State::Pending);
    assert_eq!(db.timeout_ms()?, 3000);
    assert!(db.send("desktop", "2", set(5000), 3).is_err());
    db.send("cli", "vote", approve(&run.id), 4)?;
    db.recover(5)?;
    assert_eq!(db.timeout_ms()?, 1250);
    assert_eq!(db.attach(Attach { after: 0 })?[0].run, run);
    Ok(())
}
