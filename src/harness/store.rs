use super::*;
pub mod attachments;
mod children;
mod forks;
mod goals;
pub mod lifecycle;
mod models;
pub mod notifications;
mod queue;
pub mod schedules;
mod scoped;
pub use children::Child;
pub(super) use children::ChildEdit;
pub use goals::Goal;
pub use models::ModelSelection;
pub use queue::retire_restored;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

fn operator_active(db: &Connection, device: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM devices WHERE id=?1 AND role='operator' AND revoked=0)",
        [device],
        |row| row.get(0),
    )
}

fn worker_active(db: &Connection, device: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM devices WHERE id=?1 AND role='worker' AND revoked=0)",
        [device],
        |row| row.get(0),
    )
}

fn slot_available(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT count(*) < 4 FROM runs WHERE phase NOT IN ('failed','completed','cancelled','denied','queued')",
        [],
        |row| row.get(0),
    )
}

pub struct InferenceReservation {
    id: String,
    pub output: u32,
    pricing: Option<pricing::Pricing>,
}

struct Spend {
    estimated: u64,
    reserved: u64,
    unpriced: u64,
    exceeded: u64,
}

impl Spend {
    fn for_day(db: &Connection, day: u64) -> Result<Self> {
        Ok(db.query_row(
            "SELECT coalesce(sum(c.estimated),0),
                    coalesce(sum(CASE WHEN c.estimated IS NULL THEN c.reserved ELSE 0 END),0),
                    count(*)-count(c.request),coalesce(sum(c.exceeded),0)
             FROM inference_requests r LEFT JOIN inference_costs c ON c.request=r.id WHERE r.day=?1",
            [day],
            |row| Ok(Self {
                estimated: row.get(0)?, reserved: row.get(1)?,
                unpriced: row.get(2)?, exceeded: row.get(3)?,
            }),
        )?)
    }

    fn remaining(&self, limit: u64) -> u64 {
        if self.unpriced > 0 || self.exceeded > 0 {
            return 0;
        }
        limit.saturating_sub(self.estimated.saturating_add(self.reserved))
    }
}

pub fn private_state(home: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)?;
    use std::os::unix::fs::MetadataExt;
    let meta = home.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.mode() & 0o077 == 0,
        "use a private 0700 MEOWFIK_HOME directory"
    );
    Ok(())
}

pub struct EditIntent<'a> {
    pub path: &'a str,
    pub sha256: &'a str,
}
pub enum Claim<'a> {
    Edits {
        worker: &'a str,
        edits: &'a [EditIntent<'a>],
    },
    ChildBranch {
        primary: &'a str,
        child_worker: &'a str,
        child_scope: &'a str,
    },
    Interruptible,
    External,
}

pub fn edit_operation(approval: &str, index: usize) -> String {
    if index == 0 {
        approval.to_owned()
    } else {
        format!("{approval}-{index}")
    }
}

#[derive(serde::Serialize)]
pub struct FileEffect {
    pub operation: String,
    pub worker: String,
    pub path: String,
    pub sha256: String,
    pub received: bool,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Event {
    pub seq: u64,
    pub run: String,
    pub kind: String,
    pub data: Value,
    pub at: u64,
}
impl Event {
    pub fn terminal(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "completed" | "failed" | "cancelled" | "denied"
        )
    }
    pub fn line(&self) -> String {
        let body = self
            .data
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| self.data.to_string());
        match self.kind.as_str() {
            "approval" => format!(
                "Review {} on {} · {}\n{}\n/approve {}  or  /deny {}",
                self.data["path"],
                self.data["worker"],
                self.run,
                self.data["diff"].as_str().unwrap_or_default(),
                self.data["id"].as_str().unwrap_or_default(),
                self.data["id"].as_str().unwrap_or_default()
            ),
            "user" => format!("You · {body}"),
            "queued" => format!("Follow-up queued · {}", self.run),
            "child_started" => format!(
                "Child started · {} · use meowfik attach {} to follow its run",
                self.data["worker"].as_str().unwrap_or_default(),
                self.data["thread"].as_str().unwrap_or_default()
            ),
            "child_finished" => format!(
                "Child {} · {}",
                self.data["state"].as_str().unwrap_or_default(),
                self.data["thread"].as_str().unwrap_or_default()
            ),
            "completed" => format!("Meowfik · {body}"),
            "delta" => body,
            _ => format!("{} · {}", self.kind, body),
        }
    }
}

fn emit(db: &Connection, id: &str, kind: &str, data: &Value) -> Result<()> {
    ensure!(db.execute("INSERT INTO events SELECT thread, (SELECT coalesce(max(seq),0)+1 FROM events e WHERE e.thread=r.thread),id,?2,?3,?4 FROM runs r WHERE id=?1",params![id,kind,data.to_string(),crate::now()])?==1,"unknown run");
    Ok(())
}
fn phase(db: &Connection, id: &str) -> Result<String> {
    Ok(db.query_row("SELECT phase FROM runs WHERE id=?1", [id], |r| r.get(0))?)
}
fn approval_state(db: &Connection, id: &str) -> Result<(String, String)> {
    let (state, expires, operation): (String, u64, String) = db.query_row(
        "SELECT phase,expiry,approval FROM runs JOIN devices ON devices.id=runs.device
         WHERE runs.id=?1 AND devices.revoked=0 AND approval IS NOT NULL",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    ensure!(crate::now() < expires, "approval expired");
    ensure!(
        matches!(state.as_str(), "approval" | "approved"),
        "run stopped"
    );
    Ok((state, operation))
}

fn transition(db: &Connection, id: &str, next: &str, data: Value) -> Result<()> {
    if children::terminal(next) {
        children::stop_with_parent(db, id, next)?;
    }
    set_phase(db, id, next, data)
}

fn set_phase(db: &Connection, id: &str, next: &str, data: Value) -> Result<()> {
    db.execute("UPDATE runs SET phase=?2 WHERE id=?1", params![id, next])?;
    emit(db, id, next, &data)
}

fn reserve_inference(
    db: &Connection,
    run: &str,
    config: &providers::Config,
    day: u64,
    mut output: u32,
) -> Result<InferenceReservation> {
    if let Some(limit) = config.daily_output_tokens {
        let used = db.query_row(
            "SELECT coalesce(sum(coalesce(output,reserved)),0) FROM inference_requests WHERE day=?1",
            [day], |row| row.get::<_, u64>(0),
        )?;
        output = u64::from(limit).saturating_sub(used).min(output.into()) as u32;
        ensure!(output > 0, "gateway daily output token budget exhausted");
    }
    if let Some(limit) = config.daily_spend_microusd {
        let price = config
            .pricing
            .context("daily spend limit requires pricing")?;
        let spend = Spend::for_day(db, day)?;
        ensure!(
            spend.unpriced == 0,
            "unpriced inference already ran today; spend limit starts next UTC day"
        );
        ensure!(
            spend.exceeded == 0,
            "provider exceeded a pricing bound; spend limit paused for this UTC day"
        );
        output = price.fit(output, spend.remaining(limit));
        ensure!(output > 0, "gateway daily inference spend budget exhausted");
    }
    let id = uuid();
    db.execute(
        "INSERT INTO inference_requests (id,run,day,reserved) VALUES (?1,?2,?3,?4)",
        params![id, run, day, output],
    )?;
    if let Some(price) = config.pricing {
        db.execute(
            "INSERT INTO inference_costs (request,reserved) VALUES (?1,?2)",
            params![id, price.reserve(output)],
        )?;
    }
    Ok(InferenceReservation {
        id,
        output,
        pricing: config.pricing,
    })
}

impl Db {
    pub fn open(home: &Path) -> Result<Self> {
        private_state(home)?;
        let mut db = Connection::open(home.join("gateway.sqlite3"))?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        let pre_version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let pre_app: u32 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        ensure!(
            pre_version <= backup::SCHEMA_VERSION,
            "unsupported gateway schema"
        );
        ensure!(
            pre_app == 0 || pre_app == backup::APPLICATION_ID,
            "not a Meowfik gateway database"
        );
        if pre_app == backup::APPLICATION_ID {
            backup::snapshot_before_migration(home, &db, pre_version)?;
        }
        let migration = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version = migration.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?;
        ensure!(
            version <= backup::SCHEMA_VERSION,
            "unsupported gateway schema"
        );
        let application =
            migration.query_row("PRAGMA application_id", [], |r| r.get::<_, u32>(0))?;
        ensure!(
            application == 0 || application == backup::APPLICATION_ID,
            "not a Meowfik gateway database"
        );
        if version < 9 {
            migration.execute("DROP INDEX IF EXISTS active_thread", [])?;
        }
        let legacy_inbox: bool = version < 18 && migration.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='inbox_notices')
                 AND NOT EXISTS(SELECT 1 FROM pragma_table_info('inbox_notices') WHERE name='ci_message')",
            [], |row| row.get(0),
        )?;
        if legacy_inbox {
            migration.execute_batch(
                "ALTER TABLE inbox_notices RENAME TO inbox_notices_v17;
                 DROP INDEX IF EXISTS inbox_by_owner;",
            )?;
        }
        migration.execute_batch(include_str!("schema.sql"))?;
        if legacy_inbox {
            migration.execute_batch("INSERT INTO inbox_notices(id,owner,thread,schedule,goal,revision,created_at,read_at)
                SELECT id,owner,thread,schedule,goal,revision,created_at,read_at FROM inbox_notices_v17;
                UPDATE sqlite_sequence SET seq=max(seq,coalesce((SELECT seq FROM sqlite_sequence
                  WHERE name='inbox_notices_v17'),seq)) WHERE name='inbox_notices';
                DROP TABLE inbox_notices_v17;")?;
        }
        if (15..17).contains(&version) {
            migration.execute(
                "ALTER TABLE scheduled_check_bindings ADD COLUMN check_name TEXT",
                [],
            )?;
        }
        migration.pragma_update(None, "application_id", backup::APPLICATION_ID)?;
        if version < 5 {
            migration.execute(
                "INSERT INTO memory_versions(id) SELECT rowid FROM memory",
                [],
            )?;
        }
        if version < 10 {
            scoped::migrate(&migration)?;
        }
        migration.commit()?;
        Ok(Self(Arc::new(Mutex::new(db))))
    }
    pub fn vacuum_into(&self, path: &Path) -> Result<()> {
        let path = path.to_str().context("backup path must be UTF-8")?;
        self.with(|db| {
            db.execute("VACUUM INTO ?1", [path])?;
            Ok(())
        })
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("database unavailable"))?;
        f(&db)
    }
    fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("database unavailable"))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }
    pub fn pair(&self, role: &str, path: &Path) -> Result<Value> {
        let id = uuid();
        let token = format!("{}{}", uuid(), uuid());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        writeln!(file, "{token}")?;
        file.sync_all()?;
        self.write(|db| {
            db.execute(
                "INSERT INTO devices(id,role,digest) VALUES(?1,?2,?3)",
                params![id, role, hash(&token)],
            )?;
            Ok(json!({"device":id,"role":role}))
        })
    }
    pub fn revoke(&self, id: &str) -> Result<Value> {
        self.write(|db| {
            ensure!(
                db.execute("UPDATE devices SET revoked=1 WHERE id=?1", [id])? == 1,
                "unknown device"
            );
            queue::retire_device(db, id)?;
            schedules::retire_device(db, id)?;
            notifications::retire_device(db, id, crate::now())?;
            Ok(json!({"revoked":id}))
        })
    }
    pub fn operator_active(&self, device: &str) -> Result<bool> {
        self.with(|db| Ok(operator_active(db, device)?))
    }
    pub fn auth(&self, digest: &str) -> Result<(String, String)> {
        self.with(|db| {
            Ok(db.query_row(
                "SELECT id,role FROM devices WHERE digest=?1 AND revoked=0",
                [digest],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
    }
    fn rows(&self, sql: &str) -> Result<Value> {
        self.with(|db| {
            let mut stmt = db.prepare(sql)?;
            let vals = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .map(|v| Ok(serde_json::from_str::<Value>(&v?)?))
                .collect::<Result<Vec<_>>>()?;
            Ok(json!(vals))
        })
    }
    pub fn devices(&self) -> Result<Value> {
        self.rows("SELECT json_object('device',id,'role',role,'revoked',revoked) FROM devices")
    }
    pub fn threads(&self) -> Result<Value> {
        self.rows(
            "WITH recent AS (SELECT thread,max(rowid) AS latest FROM runs GROUP BY thread
                             ORDER BY latest DESC LIMIT 200),
             waiting AS (SELECT r.thread,count(*) AS count,min(q.seq) AS first FROM queued_turns q
                         JOIN runs r ON q.run=r.id GROUP BY r.thread)
             SELECT json_object('thread',recent.thread,'run',r.id,'state',r.phase,'worker',r.worker,
                    'approval',CASE WHEN r.phase='approval' THEN r.approval END,'queued',coalesce(waiting.count,0),
                    'forked_from',f.source,'fork_basis',f.basis,
                    'parent_run',(SELECT parent FROM child_runs WHERE run=r.id))
             FROM recent LEFT JOIN waiting USING (thread) JOIN runs r ON r.id=coalesce(
                (SELECT id FROM runs a WHERE a.thread=recent.thread
                 AND a.phase NOT IN ('failed','completed','cancelled','denied','queued')),
                (SELECT run FROM queued_turns WHERE seq=waiting.first),
                (SELECT run FROM events e WHERE e.thread=recent.thread
                 AND kind IN ('failed','completed','cancelled','denied') ORDER BY seq DESC LIMIT 1),
                (SELECT id FROM runs WHERE rowid=recent.latest))
             LEFT JOIN thread_forks f ON f.thread=recent.thread ORDER BY recent.latest DESC",
        )
    }
    pub fn recover(&self) -> Result<()> {
        self.write(|db| {
            db.execute(
                "UPDATE scheduled_check_reviews SET state='interrupted',
                    output='Gateway restarted before the check result was recorded.'
                 WHERE state='running'",
                [],
            )?;
            db.execute(
                "UPDATE scheduled_ci_reviews SET state='interrupted',
                    output='Gateway restarted before the CI observation was recorded.'
                 WHERE state='running'",
                [],
            )?;
            db.execute(
                "UPDATE notification_deliveries SET state='failed',
                    output='Gateway restarted before webhook delivery was acknowledged; outcome unknown.'
                 WHERE state='sending'",
                [],
            )?;
            let mut stmt = db.prepare(
                "SELECT id FROM runs WHERE phase NOT IN ('failed','completed','cancelled','denied','queued')"
            )?;
            let ids = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for id in ids {
                let state = phase(db, &id)?;
                if children::terminal(&state) { continue; }
                let why = if state == "executing" {
                    "gateway restarted during execution, inspect target before retrying"
                } else {
                    "gateway restarted, no automatic retry"
                };
                transition(db, &id, "failed", json!(why))?;
            }
            Ok(())
        })
    }

    pub fn begin(
        &self,
        device: &str,
        cmd: &Turn,
        workspace: Option<&str>,
        registry: &model_routes::Registry,
    ) -> Result<(Value, Option<String>)> {
        ensure!(
            !cmd.text.trim().is_empty()
                && cmd.text.len() <= 16384
                && valid(&cmd.thread)
                && valid(&cmd.id)
                && !(cmd.enqueue && cmd.steer.is_some())
                && cmd
                    .steer
                    .as_deref()
                    .is_none_or(|id| uuid::Uuid::parse_str(id).is_ok())
                && cmd.worker.as_deref().is_none_or(valid)
                && cmd
                    .model_revision
                    .as_deref()
                    .is_none_or(|id| uuid::Uuid::parse_str(id).is_ok())
                && cmd
                    .worker_scope
                    .as_deref()
                    .is_none_or(|scope| cmd.worker.is_some()
                        && scope.len() == 64
                        && scope.bytes().all(|b| b.is_ascii_hexdigit())),
            "invalid turn"
        );
        ensure!(
            cmd.text.split_whitespace().next() != Some("/compare")
                || (!cmd.enqueue && cmd.steer.is_none()),
            "model comparisons must start as an explicit new turn"
        );
        let digest = hash(&serde_json::to_string(cmd)?);
        self.write(|db| {
            ensure!(
                operator_active(db, device)?,
                "operator grant is unavailable"
            );
            let old = db
                .query_row(
                    "SELECT id,cursor,digest FROM runs WHERE device=?1 AND request=?2",
                    params![device, cmd.id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, u64>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((id, cursor, saved)) = old {
                ensure!(saved == digest, "id reused with different input");
                return Ok((json!({"run":id,"after":cursor}), None));
            }
            let route = models::for_turn(db, cmd, workspace, registry)?;
            ensure!(
                cmd.model_revision.as_deref().is_none_or(|revision| registry
                    .route(&route)
                    .is_some_and(|route| route.revision == revision)),
                model_routes::CHANGED
            );
            children::require_independent_thread(db, &cmd.thread)?;
            forks::require_workspace(db, &cmd.thread, cmd.worker.as_deref(), workspace)?;
            if let Some(scope) = workspace.filter(|_| !cmd.enqueue) {
                ensure!(
                    !children::checkout_busy(db, scope, true)?,
                    "workspace is reserved by a managed child run"
                );
            }
            let id = uuid();
            if let Some(previous) = &cmd.steer {
                let state = db
                    .query_row(
                        "SELECT r.phase FROM runs r LEFT JOIN run_workspaces w ON w.run=r.id
                     WHERE r.id=?1 AND r.thread=?2 AND r.worker IS ?3 AND w.workspace IS ?4",
                        params![previous, cmd.thread, cmd.worker, workspace],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                    .context("steering target does not match this thread and worker workspace")?;
                ensure!(
                    cmd.worker.is_none() || workspace.is_some(),
                    "the original worker workspace must be online to steer this run"
                );
                ensure!(
                    state != "executing",
                    "wait for the approved operation to finish before steering"
                );
                ensure!(
                    matches!(state.as_str(), "running" | "approval" | "approved"),
                    "steering target is no longer active"
                );
                transition(
                    db,
                    previous,
                    "cancelled",
                    json!({"reason":"steered","replacement":id,"device":device}),
                )?;
            }
            if cmd.enqueue {
                queue::check_admission(db, cmd, workspace)?;
            } else {
                if cmd.steer.is_none() {
                    ensure!(
                        !queue::has_waiting(db, &cmd.thread)?,
                        "thread has queued turns; enqueue the follow-up"
                    );
                }
                ensure!(slot_available(db)?, "gateway busy");
            }
            let cursor = db.query_row(
                "SELECT coalesce(max(seq),0) FROM events WHERE thread=?1",
                [&cmd.thread],
                |r| r.get::<_, u64>(0),
            )?;
            db.execute(
                "INSERT INTO runs(id,thread,device,request,digest,worker,cursor,phase)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    id,
                    cmd.thread,
                    device,
                    cmd.id,
                    digest,
                    cmd.worker,
                    cursor,
                    if cmd.enqueue { "queued" } else { "running" }
                ],
            )
            .context("thread already busy or storage unavailable")?;
            if let Some(workspace) = workspace {
                db.execute(
                    "INSERT INTO run_workspaces (run,workspace) VALUES (?1,?2)",
                    params![id, workspace],
                )?;
            }
            scoped::register(db, &id, cmd.worker.as_deref(), workspace)?;
            if cmd.enqueue {
                queue::admit(db, &id, &route, cmd)?;
            } else {
                emit(db, &id, "user", &json!(cmd.text))?;
            }
            Ok((
                json!({"run":id,"after":cursor}),
                (!cmd.enqueue).then_some(route),
            ))
        })
    }

    pub fn events(&self, thread: &str, after: u64) -> Result<Vec<Event>> {
        self.with(|db| {
            let mut stmt = db.prepare(
                "SELECT seq,run,kind,data,at FROM events WHERE thread=?1 AND seq>?2 ORDER BY seq LIMIT 128"
            )?;
            let mut rows = stmt.query(params![thread,after])?;
            let mut out = vec![];
            while let Some(row) = rows.next()? {
                out.push(Event {
                    seq:row.get(0)?,run:row.get(1)?,kind:row.get(2)?,
                    data:serde_json::from_str(&row.get::<_,String>(3)?)?,at:row.get(4)?
                });
            }
            Ok(out)
        })
    }

    pub fn state(&self, id: &str) -> Result<String> {
        self.with(|db| phase(db, id))
    }
    pub fn event(&self, id: &str, kind: &str, data: Value) -> Result<()> {
        self.write(|db| {
            ensure!(phase(db, id)? == "running", "run stopped");
            emit(db, id, kind, &data)
        })
    }
    pub fn finish(&self, id: &str, ok: bool, data: Value) -> Result<()> {
        self.write(|db| {
            if matches!(
                phase(db, id)?.as_str(),
                "running" | "approval" | "approved" | "executing"
            ) {
                transition(db, id, if ok { "completed" } else { "failed" }, data)?
            }
            Ok(())
        })
    }
    pub fn request(&self, id: &str, mut data: Value) -> Result<()> {
        self.write(|db| {
            let expiry = crate::now() + 120;
            let approval = uuid();
            ensure!(
                db.execute(
                    "UPDATE runs SET approval=?2,expiry=?3 WHERE id=?1 AND phase='running'",
                    params![id, approval, expiry]
                )? == 1,
                "run stopped"
            );
            data["id"] = json!(approval);
            data["expires"] = json!(expiry);
            transition(db, id, "approval", data)
        })
    }
    pub fn decide(&self, action: &str, target: &str, device: &str) -> Result<Value> {
        self.write(|db| {
            let (run, next) = if action == "cancel" {
                let state = phase(db, target)?;
                let cancellable = match state.as_str() {
                    "queued" => {
                        queue::delete(db, target)?;
                        true
                    }
                    "running" | "approval" | "approved" => true,
                    "executing" => children::interruptible(db, target)?,
                    _ => false,
                };
                ensure!(cancellable, "run cannot be cancelled in its current state");
                (target.to_owned(), "cancelled")
            } else {
                ensure!(matches!(action, "approve" | "deny"), "invalid decision");
                let run = db
                    .query_row(
                        "SELECT id FROM runs WHERE approval=?1 AND phase='approval' AND expiry>?2",
                        params![target, crate::now()],
                        |r| r.get::<_, String>(0),
                    )
                    .context("expired or decided approval")?;
                (
                    run,
                    if action == "approve" {
                        "approved"
                    } else {
                        "denied"
                    },
                )
            };
            transition(db, &run, next, json!({"device":device,"target":target}))?;
            Ok(json!({"run":run,"state":next}))
        })
    }
    pub fn approval_ready(&self, id: &str) -> Result<bool> {
        self.with(|db| Ok(approval_state(db, id)?.0 == "approved"))
    }

    pub fn browser_actor(&self, run: &str) -> Result<(String, String)> {
        self.with(|db| {
            db.query_row(
                "SELECT r.device,r.thread FROM runs r JOIN devices d ON d.id=r.device
             WHERE r.id=?1 AND r.phase='running' AND d.revoked=0 AND d.role='operator'",
                [run],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .context("browser turn stopped or device revoked")
        })
    }

    pub fn invalidate_browser_approvals(
        &self,
        thread: &str,
        session: &str,
        before: Option<u64>,
        reason: &str,
    ) -> Result<()> {
        self.write(|db| {
            let mut query = db.prepare(
                "SELECT r.id FROM runs r JOIN events e ON e.run=r.id
                 WHERE r.thread=?1 AND r.phase IN ('approval','approved') AND e.kind='approval'
                 AND json_extract(e.data,'$.id')=r.approval AND json_extract(e.data,'$.browser_session')=?2
                 AND (?3 IS NULL OR json_extract(e.data,'$.browser_epoch')<?3)",
            )?;
            let runs = query.query_map(params![thread,session,before], |row| row.get::<_,String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for run in runs {
                transition(db,&run,"cancelled",json!({"reason":reason,"session":session}))?;
            }
            Ok(())
        })
    }

    pub fn claim(&self, id: &str, claim: Claim<'_>) -> Result<Option<String>> {
        self.write(|db| {
            let (state,operation)=approval_state(db,id)?;
            if state=="approval" {return Ok(None)}
            match claim {
                Claim::Edits { worker, edits } => {
                    for (index, edit) in edits.iter().enumerate() {
                        db.execute(
                            "INSERT INTO file_effects (operation,run,worker,path,sha256) VALUES (?1,?2,?3,?4,?5)",
                            params![edit_operation(&operation, index), id, worker, edit.path, edit.sha256],
                        )?;
                    }
                }
                Claim::ChildBranch { primary, child_worker, child_scope } => {
                    ensure!(worker_active(db, primary)? && worker_active(db, child_worker)?, "a required worker grant is unavailable");
                    ensure!(!children::checkout_busy(db, child_scope, false)?, "wait for the active run in the child checkout");
                }
                Claim::External | Claim::Interruptible => (),
            }
            transition(db,id,"executing",json!({"operation":operation,"cancellable":matches!(claim,Claim::Interruptible)}))?;
            Ok(Some(operation))
        })
    }
    pub fn edit_applied(
        &self,
        id: &str,
        operation: &str,
        finished: bool,
        receipt: Value,
    ) -> Result<()> {
        self.write(|db| {
            ensure!(phase(db,id)?=="executing","not executing");
            ensure!(db.execute("UPDATE file_effects SET received=1 WHERE run=?1 AND operation=?2 AND received=0",
                params![id,operation])?==1,"file operation missing");
            emit(db,id,"receipt",&receipt)?;
            if finished {
                db.execute("UPDATE runs SET phase='running' WHERE id=?1",[id])?;
            }
            Ok(())
        })
    }

    pub fn applied(&self, id: &str, receipt: Value) -> Result<()> {
        self.write(|db| {
            ensure!(phase(db, id)? == "executing", "not executing");
            emit(db, id, "receipt", &receipt)?;
            db.execute("UPDATE runs SET phase='running' WHERE id=?1", [id])?;
            Ok(())
        })
    }
    pub fn acp_new(&self, device: &str, scope: &AcpScope) -> Result<String> {
        scope.validate()?;
        let id = format!("acp-{}", uuid());
        self.write(|db| {
            db.execute(
                "INSERT INTO acp_sessions (id,device,workspace,worker) VALUES (?1,?2,?3,?4)",
                params![id, device, scope.workspace, scope.worker],
            )?;
            Ok(id)
        })
    }

    pub fn acp_resume(&self, device: &str, id: &str, scope: &AcpScope) -> Result<u64> {
        scope.validate()?;
        self.with(|db| {
            db.query_row(
                "SELECT coalesce((SELECT max(seq) FROM events WHERE thread=s.id),0)
                 FROM acp_sessions s WHERE id=?1 AND device=?2 AND workspace=?3 AND worker IS ?4",
                params![id, device, scope.workspace, scope.worker],
                |r| r.get::<_, u64>(0),
            )
            .context("ACP session is unknown in this workspace")
        })
    }

    pub fn acp_list(&self, device: &str, scope: &AcpScope, cursor: Option<&str>) -> Result<Value> {
        scope.validate()?;
        ensure!(
            cursor.is_none_or(|id| id.starts_with("acp-") && valid(id)),
            "invalid ACP session cursor"
        );
        self.with(|db| {
            let mut stmt=db.prepare(
                "SELECT id, (SELECT substr(json_extract(data,'$'),1,72) FROM events
                             WHERE thread=s.id AND kind='user' ORDER BY seq LIMIT 1)
                 FROM acp_sessions s WHERE device=?1 AND workspace=?2 AND worker IS ?3
                   AND id>?4 ORDER BY id LIMIT 41",
            )?;
            let mut rows=stmt.query(params![device,scope.workspace,scope.worker,cursor.unwrap_or_default()])?;
            let mut sessions=Vec::<Value>::new();
            let mut next=None;
            while let Some(row)=rows.next()? {
                if sessions.len()==40 {
                    next=sessions.last().and_then(|s|s["sessionId"].as_str()).map(str::to_owned);
                    break
                }
                sessions.push(json!({"sessionId":row.get::<_,String>(0)?,
                    "title":row.get::<_,Option<String>>(1)?.map(|s|clean(&s).replace(['\t','\n']," "))
                }));
            }
            let mut result=json!({"sessions":sessions});
            if let Some(cursor)=next {result["nextCursor"]=json!(cursor);}
            Ok(result)
        })
    }

    pub fn effects(&self, run: &str) -> Result<Vec<FileEffect>> {
        self.with(|db| {
            let mut stmt = db.prepare(
                "SELECT operation,worker,path,sha256,received FROM file_effects WHERE run=?1 ORDER BY rowid",
            )?;
            let rows=stmt.query_map([run],|row|Ok(FileEffect {
                operation:row.get(0)?, worker:row.get(1)?, path:row.get(2)?,
                sha256:row.get(3)?, received:row.get(4)?
            }))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
    pub fn confirmed_effect(&self, thread: &str, operation: &str) -> Result<FileEffect> {
        self.with(|db| db.query_row(
            "SELECT f.operation,f.worker,f.path,f.sha256 FROM file_effects f JOIN runs r ON r.id=f.run
             WHERE r.thread=?1 AND f.operation=?2 AND f.received=1",
            params![thread,operation],|row|Ok(FileEffect{operation:row.get(0)?,worker:row.get(1)?,path:row.get(2)?,
                sha256:row.get(3)?,received:true})
        ).context("no confirmed edit with that operation ID in this thread"))
    }

    pub fn recover_effect(&self, run: &str, effect: &FileEffect) -> Result<()> {
        self.write(|db| {
            ensure!(phase(db, run)?=="failed","reconciliation requires a failed run");
            let updated=db.execute(
                "UPDATE file_effects SET received=1 WHERE run=?1 AND operation=?2 AND worker=?3 AND sha256=?4 AND received=0",
                params![run,effect.operation,effect.worker,effect.sha256],
            )?;
            if updated==1 {
                emit(db,run,"recovered_receipt",&json!({
                    "operation":effect.operation,"path":effect.path,"worker":effect.worker,"sha256":effect.sha256
                }))?;
            }
            Ok(())
        })
    }
    pub fn reserve_inference(
        &self,
        run: &str,
        config: &providers::Config,
    ) -> Result<InferenceReservation> {
        let day = crate::now() / 86400;
        self.write(|db| {
            ensure!(phase(db, run)? == "running", "run stopped");
            let (requests, used) = children::inference_usage(db, run)?;
            ensure!(
                requests < u64::from(config.max_steps),
                "parent model step budget exhausted"
            );
            let limit = u64::from(config.max_steps) * u64::from(config.max_output_tokens);
            let output = limit
                .saturating_sub(used)
                .min(config.max_output_tokens.into()) as u32;
            ensure!(output > 0, "parent output token budget exhausted");
            reserve_inference(db, run, config, day, output)
        })
    }

    pub(super) fn reserve_comparison(
        &self,
        run: &str,
        configs: [&providers::Config; 2],
        limit: u32,
    ) -> Result<[InferenceReservation; 2]> {
        let day = crate::now() / 86400;
        self.write(|db| {
            ensure!(phase(db, run)? == "running", "run stopped");
            let owner = db.query_row("SELECT device FROM runs WHERE id=?1", [run], |row| {
                row.get::<_, String>(0)
            })?;
            ensure!(
                operator_active(db, &owner)?,
                "operator grant is unavailable"
            );
            ensure!(
                children::inference_usage(db, run)? == (0, 0),
                "comparison already dispatched"
            );
            let [left, right] = configs;
            let first = reserve_inference(db, run, left, day, limit)?;
            let second = reserve_inference(db, run, right, day, limit)?;
            ensure!(
                first.output == limit && second.output == limit,
                "insufficient remaining budget for two equal comparison requests"
            );
            Ok([first, second])
        })
    }

    pub fn settle_inference(
        &self,
        run: &str,
        request: &InferenceReservation,
        input: Option<u64>,
        output: Option<u64>,
    ) -> Result<()> {
        self.write(|db| {
            let exceeded = request
                .pricing
                .is_some_and(|price| price.exceeded(input, output, request.output));
            let output = output.filter(|value| *value <= 1_000_000_000);
            let input = input.filter(|value| *value <= 1_000_000_000);
            db.execute(
                "UPDATE inference_requests SET input=?3,output=?4 WHERE id=?1 AND run=?2",
                params![request.id, run, input, output],
            )?;
            let estimated = request
                .pricing
                .zip(input.zip(output))
                .map(|(price, (i, o))| price.cost(i, o));
            if request.pricing.is_some() {
                db.execute(
                    "UPDATE inference_costs SET estimated=?2,exceeded=?3 WHERE request=?1",
                    params![request.id, estimated, exceeded],
                )?;
            }
            if (input.is_some() || output.is_some()) && phase(db, run)? == "running" {
                let mut usage = json!({"input":input,"output":output});
                if request.pricing.is_some() {
                    usage["cost_estimated_microusd"] = json!(estimated);
                    usage["cost_bound_exceeded"] = json!(exceeded);
                }
                emit(db, run, "usage", &usage)?;
            }
            Ok(())
        })
    }

    pub fn usage(&self, output_limit: Option<u32>, spend_limit: Option<u64>) -> Result<Value> {
        let day = crate::now() / 86400;
        self.with(|db| {
            let (count, input, output, reserved): (u64, u64, u64, u64) = db.query_row(
                "SELECT count(*),coalesce(sum(input),0),coalesce(sum(output),0),
                        coalesce(sum(CASE WHEN output IS NULL THEN reserved ELSE 0 END),0)
                 FROM inference_requests WHERE day=?1",
                [day],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let remaining =
                output_limit.map(|limit| u64::from(limit).saturating_sub(output.saturating_add(reserved)));
            let spend = Spend::for_day(db, day)?;
            Ok(json!({
                "utc_day":day,"requests":count,"input_reported":input,"output_reported":output,
                "output_reserved":reserved,"output_limit":output_limit,"output_remaining":remaining,
                "cost_estimated_microusd":spend.estimated,"cost_reserved_microusd":spend.reserved,
                "cost_unpriced_requests":spend.unpriced,"cost_bound_exceeded_requests":spend.exceeded,
                "cost_limit_microusd":spend_limit,"cost_remaining_microusd":spend_limit.map(|limit| spend.remaining(limit))
            }))
        })
    }
}
