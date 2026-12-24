use super::*;
use rusqlite::{Connection, OptionalExtension, params};

/// The worker commits an intent before writing a file and a receipt after the
/// rename and directory sync. A started intent without a receipt stays unknown.
fn fingerprint(root: &workspace::Root, op: &Op) -> Result<String> {
    Ok(hash(&serde_json::to_string(&(root.identity()?, op))?))
}

pub struct Journal {
    db: Connection,
    scope: String,
    checkpoints: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Checkpoint {
    pub path: String,
    pub before: String,
    pub after_sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Lookup {
    Applied { sha256: String },
    Unknown,
}

impl Journal {
    pub fn open(home: &Path, scope: String, checkpoints: bool) -> Result<Self> {
        let db = Connection::open(home.join("worker-receipts.sqlite3"))?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "secure_delete", true)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS edits (
               scope TEXT NOT NULL, operation TEXT NOT NULL, fingerprint TEXT NOT NULL,
               result TEXT, PRIMARY KEY(scope, operation)
             );
             CREATE TABLE IF NOT EXISTS checkpoints (
               scope TEXT NOT NULL, operation TEXT NOT NULL, root TEXT NOT NULL,
               path TEXT NOT NULL, before TEXT NOT NULL, PRIMARY KEY(scope,operation)
             );",
        )?;
        Ok(Self {
            db,
            scope,
            checkpoints,
        })
    }

    pub fn handle(&self, root: &workspace::Root, job: Job) -> Result<String> {
        match job.op {
            Op::Receipt { operation } => {
                ensure!(valid(&operation), "invalid operation id");
                let receipt = self
                    .db
                    .query_row(
                        "SELECT result FROM edits WHERE scope=?1 AND operation=?2",
                        params![self.scope, operation],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .flatten();
                Ok(serde_json::to_string(&match receipt {
                    Some(sha256) => Lookup::Applied { sha256 },
                    None => Lookup::Unknown,
                })?)
            }
            Op::Checkpoint { operation } => {
                ensure!(self.checkpoints, "worker checkpoints are disabled");
                ensure!(valid(&operation), "invalid operation id");
                let saved = self
                    .db
                    .query_row(
                        "SELECT c.path,c.before,e.result FROM checkpoints c
                     JOIN edits e ON e.scope=c.scope AND e.operation=c.operation
                     WHERE c.scope=?1 AND c.operation=?2 AND c.root=?3",
                        params![self.scope, operation, root.identity()?],
                        |row| {
                            Ok(Checkpoint {
                                path: row.get(0)?,
                                before: row.get(1)?,
                                after_sha256: row.get(2)?,
                            })
                        },
                    )
                    .context("no checkpoint for this workspace and operation")?;
                Ok(serde_json::to_string(&saved)?)
            }
            Op::Apply { .. } | Op::Create { .. } => self.apply(root, job),
            _ => root.handle(job.op),
        }
    }

    fn apply(&self, root: &workspace::Root, job: Job) -> Result<String> {
        ensure!(valid(&job.id), "invalid operation id");
        let fingerprint = fingerprint(root, &job.op)?;
        let created = self.db.execute(
            "INSERT OR IGNORE INTO edits(scope,operation,fingerprint) VALUES (?1,?2,?3)",
            params![self.scope, job.id, fingerprint],
        )?;
        if created == 0 {
            let (saved, result) = self.db.query_row(
                "SELECT fingerprint,result FROM edits WHERE scope=?1 AND operation=?2",
                params![self.scope, job.id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )?;
            ensure!(
                saved == fingerprint,
                "operation id already used for a different edit"
            );
            return result
                .context("operation outcome unknown; inspect target before issuing a new edit");
        }
        let snapshot = if self.checkpoints
            && let Op::Apply { path, expected, .. } = &job.op
        {
            let before = root.handle(Op::Read { path: path.clone() })?;
            ensure!(hash(&before) == *expected, "file changed since review");
            Some((path.clone(), before, root.identity()?))
        } else {
            None
        };
        let sha = root.handle(job.op)?;
        let receipt = self
            .db
            .unchecked_transaction()
            .context("edit applied but could not start receipt transaction")?;
        receipt.execute(
            "UPDATE edits SET result=?3 WHERE scope=?1 AND operation=?2",
            params![self.scope, job.id, sha],
        )?;
        if let Some((path, before, root)) = snapshot {
            receipt.execute(
                "INSERT INTO checkpoints(scope,operation,root,path,before) VALUES (?1,?2,?3,?4,?5)",
                params![self.scope, job.id, root, path, before],
            )?;
            receipt.execute(
                "DELETE FROM checkpoints WHERE rowid IN (
                    SELECT rowid FROM checkpoints WHERE scope=?1 ORDER BY rowid DESC LIMIT -1 OFFSET 20
                 )",[&self.scope],
            )?;
        }
        receipt
            .commit()
            .context("edit applied but could not commit receipt")?;
        Ok(sha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creation_receipt_survives_restart_and_never_recreates_a_removed_file() -> Result<()> {
        let home = tempfile::tempdir()?;
        let project = tempfile::Builder::new()
            .prefix("create-receipt-")
            .tempdir()?;
        let root = workspace::Root::open(project.path(), true, home.path())?;
        let job = || Job {
            id: "create-once".into(),
            op: Op::Create {
                path: "new".into(),
                contents: "hello".into(),
            },
        };
        let journal = Journal::open(home.path(), "create-scope".into(), true)?;
        assert_eq!(journal.handle(&root, job())?, hash("hello"));
        drop(journal);
        std::fs::remove_file(project.path().join("new"))?;
        let journal = Journal::open(home.path(), "create-scope".into(), true)?;
        assert_eq!(journal.handle(&root, job())?, hash("hello"));
        assert!(!project.path().join("new").exists());
        Ok(())
    }

    #[test]
    fn retries_use_completed_receipts_and_never_replay_unknown_writes() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = tempfile::Builder::new()
            .prefix("receipt-fixture-")
            .tempdir()?;
        let file = dir.path().join("doc.txt");
        std::fs::write(&file, "original")?;
        let root = workspace::Root::open(dir.path(), true, home.path())?;
        let job = |id: &str, replacement: &str| Job {
            id: id.into(),
            op: Op::Apply {
                path: "doc.txt".into(),
                expected: hash("original"),
                contents: replacement.into(),
            },
        };
        let journal = Journal::open(home.path(), "fixture-scope".into(), false)?;
        assert_eq!(
            journal.handle(&root, job("done", "edited"))?,
            hash("edited")
        );
        // An interruption before the result commit must never permit a second write.
        journal.db.execute(
            "INSERT INTO edits VALUES (?1,?2,?3,NULL)",
            params![
                journal.scope,
                "inflight",
                fingerprint(&root, &job("inflight", "duplicate").op)?
            ],
        )?;
        drop(journal);
        let journal = Journal::open(home.path(), "fixture-scope".into(), false)?;
        std::fs::write(&file, "original")?;
        assert_eq!(
            journal.handle(&root, job("done", "edited"))?,
            hash("edited")
        );
        assert!(journal.handle(&root, job("done", "other")).is_err());
        assert!(journal.handle(&root, job("inflight", "duplicate")).is_err());
        assert_eq!(std::fs::read_to_string(file)?, "original");
        let lookup = |id: &str| {
            journal.handle(
                &root,
                Job {
                    id: "lookup".into(),
                    op: Op::Receipt {
                        operation: id.into(),
                    },
                },
            )
        };
        assert!(
            matches!(serde_json::from_str::<Lookup>(&lookup("done")?)?,Lookup::Applied{sha256} if sha256==hash("edited"))
        );
        assert!(matches!(
            serde_json::from_str::<Lookup>(&lookup("inflight")?)?,
            Lookup::Unknown
        ));
        Ok(())
    }
}
