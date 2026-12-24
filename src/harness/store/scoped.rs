use super::*;
use crate::now;

pub struct TurnContext {
    thread: String,
    scope: Option<String>,
    child: bool,
}

impl TurnContext {
    fn require_scope(&self) -> Result<&str> {
        self.scope
            .as_deref()
            .context("select an online registered workspace to manage its memory")
    }

    fn preference_scope(&self) -> Option<&str> {
        self.scope
            .as_deref()
            .filter(|scope| !self.child && scope.starts_with("workspace:"))
    }
}

pub(super) fn register(
    db: &Connection,
    run: &str,
    worker: Option<&str>,
    workspace: Option<&str>,
) -> Result<()> {
    if let Some(scope) = scope_key(worker, workspace) {
        db.execute(
            "INSERT INTO run_contexts(run,scope) VALUES(?1,?2)",
            params![run, scope],
        )?;
    }
    Ok(())
}

pub(super) fn scope_key(worker: Option<&str>, workspace: Option<&str>) -> Option<String> {
    match worker {
        None => Some("thread".into()),
        Some(worker) => workspace.map(|scope| format!("workspace:{worker}:{scope}")),
    }
}

pub(super) struct Exchange {
    pub run: String,
    user: String,
    answer: String,
}

pub(super) fn recent_context(
    db: &Connection,
    thread: &str,
    scope: &str,
    through: Option<u64>,
) -> Result<Vec<Exchange>> {
    const MAX_TURNS: usize = 6;
    let mut local = db.prepare_cached(
        "SELECT e.run FROM events e JOIN runs r ON r.id=e.run JOIN run_contexts c ON c.run=r.id
         WHERE e.thread=?1 AND e.seq<=?2 AND e.kind='completed' AND r.phase='completed' AND c.scope=?3
           AND EXISTS(SELECT 1 FROM events u WHERE u.run=e.run AND u.kind='model')
         ORDER BY e.seq DESC LIMIT ?4",
    )?;
    let mut runs = local
        .query_map(
            params![thread, through.unwrap_or(i64::MAX as u64), scope, MAX_TURNS],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if runs.len() < MAX_TURNS {
        let mut origins = db.prepare_cached(
            "SELECT p.run FROM fork_turns p JOIN thread_forks f USING (thread)
             WHERE f.thread=?1 AND f.scope=?2 ORDER BY p.position LIMIT ?3",
        )?;
        let inherited = origins
            .query_map(params![thread, scope, MAX_TURNS - runs.len()], |row| {
                row.get::<_, String>(0)
            })?;
        runs.extend(inherited.collect::<rusqlite::Result<Vec<_>>>()?);
    }

    let mut pair = db.prepare_cached(
        "SELECT u.data,a.data FROM runs r JOIN run_contexts c ON c.run=r.id
         JOIN events u ON u.run=r.id AND u.kind='user'
         JOIN events a ON a.run=r.id AND a.kind='completed'
         WHERE r.id=?1 AND c.scope=?2 AND r.phase='completed'",
    )?;
    let mut bytes = 0;
    let mut exchanges = Vec::new();
    for run in runs {
        let contents = pair
            .query_row(params![run, scope], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .optional()?;
        let Some((user, answer)) = contents else {
            continue;
        };
        bytes += user.len() + answer.len();
        if bytes > 49152 {
            break;
        }
        exchanges.push(Exchange {
            run,
            user: serde_json::from_str(&user)?,
            answer: serde_json::from_str(&answer)?,
        });
    }
    Ok(exchanges)
}

pub(super) fn migrate(db: &Connection) -> Result<()> {
    // Older model requests and facts may have drawn from any run in their thread.
    // Only carry context forward when every run had the same identifiable scope.
    db.execute_batch(
        "WITH scopes AS MATERIALIZED (
            SELECT r.id,r.thread,CASE WHEN r.worker IS NULL THEN 'thread'
                 WHEN w.workspace IS NOT NULL THEN 'workspace:' || r.worker || ':' || w.workspace END AS scope
            FROM runs r LEFT JOIN run_workspaces w ON w.run=r.id),
         homogeneous AS (
            SELECT thread FROM scopes GROUP BY thread
            HAVING count(*)=count(scope) AND min(scope)=max(scope))
         INSERT INTO run_contexts(run,scope)
         SELECT id,scope FROM scopes JOIN homogeneous USING (thread);
         INSERT INTO memory_contexts(id,scope)
         SELECT m.rowid,t.scope FROM memory m JOIN (
            SELECT r.thread,min(c.scope) AS scope FROM runs r JOIN run_contexts c ON c.run=r.id
            GROUP BY r.thread) t ON t.thread=m.thread;",
    )?;
    Ok(())
}

// Ordinary facts stay in their source thread. Preferences require the exact registered workspace.
// Old facts with ambiguous scopes are limited to manual review in their source thread.
const FACT_SCOPE: &str = "((p.id IS NULL AND memory.thread=?1 AND
                           (c.scope IN ('thread',?2) OR (c.scope IS NULL AND ?2='thread' AND ?3)))
                          OR (p.scope=?4 AND c.scope=p.scope))";

impl Db {
    pub fn turn_context(&self, run: &str) -> Result<TurnContext> {
        self.with(|db| {
            Ok(db.query_row(
                "SELECT r.thread,c.scope,EXISTS(SELECT 1 FROM child_runs WHERE run=r.id)
                 FROM runs r LEFT JOIN run_contexts c ON c.run=r.id WHERE r.id=?1",
                [run],
                |row| {
                    Ok(TurnContext {
                        thread: row.get(0)?,
                        scope: row.get(1)?,
                        child: row.get(2)?,
                    })
                },
            )?)
        })
    }

    pub fn history(&self, ctx: &TurnContext) -> Result<Vec<Value>> {
        let Some(scope) = ctx.scope.as_deref() else {
            return Ok(Vec::new());
        };
        self.with(|db| {
            Ok(recent_context(db, &ctx.thread, scope, None)?
                .into_iter()
                .rev()
                .flat_map(|pair| {
                    [
                        json!({"role":"user","content":pair.user}),
                        json!({"role":"assistant","content":pair.answer}),
                    ]
                })
                .collect())
        })
    }

    pub fn facts(
        &self,
        ctx: &TurnContext,
        query: &str,
        include_legacy: bool,
    ) -> Result<Vec<Value>> {
        let terms = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|term| term.len() > 2)
            .take(12)
            .map(|term| format!("\"{term}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        if terms.is_empty() || ctx.scope.is_none() {
            return Ok(Vec::new());
        }
        self.visible_facts(ctx, Some(&terms), include_legacy)
    }

    pub fn memory(&self, ctx: &TurnContext) -> Result<Vec<Value>> {
        self.visible_facts(ctx, None, true)
    }

    fn visible_facts(
        &self,
        ctx: &TurnContext,
        terms: Option<&str>,
        include_legacy: bool,
    ) -> Result<Vec<Value>> {
        let scope = ctx.require_scope()?;
        let preferences = ctx.preference_scope();
        self.with(|db| {
            let filter = if terms.is_some() {
                "AND memory MATCH ?5 ORDER BY rank LIMIT 5"
            } else {
                "ORDER BY memory.rowid DESC LIMIT 25"
            };
            let mut stmt = db.prepare_cached(&format!(
                "SELECT memory.rowid,fact,v.revision,CASE WHEN c.scope IS NULL THEN 'legacy'
                 WHEN c.scope='thread' THEN 'thread' ELSE 'workspace' END,
                 p.key,p.source_run,p.verified_at,s.thread
                 FROM memory JOIN memory_versions v ON v.id=memory.rowid
                 LEFT JOIN memory_contexts c ON c.id=memory.rowid
                 LEFT JOIN workspace_preferences p ON p.id=memory.rowid
                 LEFT JOIN runs s ON s.id=p.source_run WHERE {FACT_SCOPE} {filter}"
            ))?;
            let mut rows = if let Some(terms) = terms {
                stmt.query(params![ctx.thread, scope, include_legacy, preferences, terms])?
            } else {
                stmt.query(params![ctx.thread, scope, include_legacy, preferences])?
            };
            let mut facts = Vec::new();
            while let Some(row) = rows.next()? {
                let mut fact = json!({"id":row.get::<_,i64>(0)?,"fact":row.get::<_,String>(1)?,
                    "revision":row.get::<_,u64>(2)?,"scope":row.get::<_,String>(3)?});
                if let Some(key) = row.get::<_, Option<String>>(4)? {
                    fact["key"] = json!(key);
                    fact["source"] = json!({"run":row.get::<_, String>(5)?,"at":row.get::<_, u64>(6)?,
                        "thread":row.get::<_, Option<String>>(7)?});
                }
                facts.push(fact);
            }
            Ok(facts)
        })
    }

    pub fn remember(
        &self,
        run: &str,
        ctx: &TurnContext,
        fact: &str,
        key: Option<&str>,
    ) -> Result<String> {
        let fact = bounded_fact(fact)?;
        let scope = ctx.require_scope()?;
        if let Some(key) = key {
            ensure!(
                ctx.preference_scope().is_some(),
                "select an online registered workspace to save a workspace preference"
            );
            ensure!(
                !key.is_empty()
                    && key.len() <= 64
                    && key.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b"-_".contains(&b))
                    && key.bytes().any(|b| b.is_ascii_alphanumeric()),
                "use a preference key of up to 64 lowercase letters, digits, hyphens or underscores"
            );
        }
        self.write(|db| {
            ensure!(phase(db, run)? == "running", "run stopped");
            if let Some(key) = key {
                let current = db.query_row(
                    "SELECT p.id,v.revision FROM workspace_preferences p JOIN memory_versions v USING(id)
                     WHERE p.scope=?1 AND p.key=?2",
                    params![scope, key],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u64>(1)?)),
                ).optional()?;
                if let Some((id, revision)) = current {
                    bail!("preference {key} already exists; use /correct {id} {revision} VALUE");
                }
            }
            db.execute("INSERT INTO memory_versions DEFAULT VALUES", [])?;
            let id = db.last_insert_rowid();
            db.execute(
                "INSERT INTO memory(rowid,thread,fact) VALUES(?1,?2,?3)",
                params![id, ctx.thread, indexed_fact(key, fact)],
            )?;
            db.execute(
                "INSERT INTO memory_contexts(id,scope) VALUES(?1,?2)",
                params![id, scope],
            )?;
            if let Some(key) = key {
                db.execute(
                    "INSERT INTO workspace_preferences(id,scope,key,source_run,verified_at) VALUES(?1,?2,?3,?4,?5)",
                    params![id, scope, key, run, now()],
                )?;
                return Ok(format!("Saved workspace preference #{id} (revision 1)"));
            }
            Ok(format!("Saved fact #{id} (revision 1)"))
        })
    }

    pub fn forget(&self, run: &str, ctx: &TurnContext, id: i64) -> Result<String> {
        self.write(|db| {
            ensure!(phase(db, run)? == "running", "run stopped");
            preference_key(db, ctx, id)?;
            db.execute("DELETE FROM memory WHERE rowid=?1", [id])?;
            db.execute("DELETE FROM workspace_preferences WHERE id=?1", [id])?;
            db.execute("DELETE FROM memory_versions WHERE id=?1", [id])?;
            db.execute("DELETE FROM memory_contexts WHERE id=?1", [id])?;
            Ok("Forgot fact.".into())
        })
    }

    pub fn correct(
        &self,
        run: &str,
        ctx: &TurnContext,
        id: i64,
        revision: u32,
        fact: &str,
    ) -> Result<String> {
        let fact = bounded_fact(fact)?;
        self.write(|db| {
            ensure!(phase(db, run)? == "running", "run stopped");
            let key = preference_key(db, ctx, id)?;
            ensure!(
                db.execute(
                    "UPDATE memory_versions SET revision=revision+1 WHERE id=?1 AND revision=?2",
                    params![id, revision],
                )? == 1,
                "fact revision has changed; use /memory"
            );
            db.execute(
                "UPDATE memory SET fact=?2 WHERE rowid=?1",
                params![id, indexed_fact(key.as_deref(), fact)],
            )?;
            if key.is_some() {
                db.execute(
                    "UPDATE workspace_preferences SET source_run=?2,verified_at=?3 WHERE id=?1",
                    params![id, run, now()],
                )?;
            }
            db.execute(
                "INSERT OR IGNORE INTO memory_contexts(id,scope) VALUES(?1,?2)",
                params![id, ctx.require_scope()?],
            )?;
            Ok(format!(
                "Updated fact #{id} (revision {})",
                u64::from(revision) + 1
            ))
        })
    }
}

fn preference_key(db: &Connection, ctx: &TurnContext, id: i64) -> Result<Option<String>> {
    let mut stmt = db.prepare_cached(&format!(
        "SELECT p.key FROM memory LEFT JOIN memory_contexts c ON c.id=memory.rowid
         LEFT JOIN workspace_preferences p ON p.id=memory.rowid WHERE {FACT_SCOPE} AND memory.rowid=?5"
    ))?;
    stmt.query_row(
        params![
            ctx.thread,
            ctx.require_scope()?,
            true,
            ctx.preference_scope(),
            id
        ],
        |row| row.get(0),
    )
    .optional()?
    .context("no such memory in this scope")
}

fn indexed_fact(key: Option<&str>, fact: &str) -> String {
    key.map_or_else(|| fact.to_owned(), |key| format!("{key} = {fact}"))
}

fn bounded_fact(text: &str) -> Result<&str> {
    let fact = text.trim();
    ensure!(
        !fact.is_empty() && fact.len() <= 1024,
        "expected a fact up to 1024 bytes"
    );
    Ok(fact)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_child_cannot_recall_or_edit_workspace_preferences() -> Result<()> {
        let state = tempfile::tempdir()?;
        let db = Db::open(&state.path().join("home"))?;
        db.write(|db| {
            for run in ["parent", "child"] {
                db.execute(
                    "INSERT INTO runs(id,thread,device,request,digest,worker,cursor,phase)
                     VALUES(?1,?1,'operator',?1,'unused','fixture-worker',0,'running')",
                    [run],
                )?;
                register(db, run, Some("fixture-worker"), Some(&"a".repeat(64)))?;
            }
            db.execute("INSERT INTO child_runs VALUES('child','parent')", [])?;
            Ok(())
        })?;
        let owner = db.turn_context("parent")?;
        db.remember("parent", &owner, "ARM64", Some("target-platform"))?;
        assert_eq!(db.facts(&owner, "target platform", false)?.len(), 1);
        let child = db.turn_context("child")?;
        assert!(db.facts(&child, "target platform", false)?.is_empty());
        assert!(db.correct("child", &child, 1, 1, "x86").is_err());
        assert!(db.forget("child", &child, 1).is_err());
        assert!(
            db.remember("child", &child, "x86", Some("target-platform"))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn migration_keeps_unambiguous_context_and_restricts_mixed_threads_to_manual_review()
    -> Result<()> {
        let state = tempfile::tempdir()?;
        let home = state.path().join("home");
        let db = Db::open(&home)?;
        db.write(|db| {
            let workspace = "a".repeat(64);
            for (id, thread, worker) in [
                ("single", "single", None),
                ("mixed-chat", "mixed", None),
                ("mixed-worker", "mixed", Some("worker")),
            ] {
                db.execute(
                    "INSERT INTO runs(id,thread,device,request,digest,worker,cursor,phase)
                     VALUES(?1,?2,'operator',?1,'unused',?3,0,'completed')",
                    params![id, thread, worker],
                )?;
                if worker.is_some() {
                    db.execute(
                        "INSERT INTO run_workspaces VALUES(?1,?2)",
                        params![id, workspace],
                    )?;
                }
                emit(db, id, "user", &json!(format!("{id} question")))?;
                emit(db, id, "model", &json!("fixture"))?;
                emit(db, id, "completed", &json!(format!("{id} answer")))?;
            }
            for (thread, fact) in [("single", "valid board"), ("mixed", "legacy board")] {
                db.execute("INSERT INTO memory_versions DEFAULT VALUES", [])?;
                db.execute(
                    "INSERT INTO memory(rowid,thread,fact) VALUES(?1,?2,?3)",
                    params![db.last_insert_rowid(), thread, fact],
                )?;
            }
            db.pragma_update(None, "user_version", 9)?;
            Ok(())
        })?;
        drop(db);
        let db = Db::open(&home)?;
        let clean = TurnContext {
            thread: "single".into(),
            scope: Some("thread".into()),
            child: false,
        };
        let mixed = TurnContext {
            thread: "mixed".into(),
            scope: Some("thread".into()),
            child: false,
        };
        assert_eq!(db.history(&clean)?.len(), 2);
        assert_eq!(db.facts(&clean, "board", false)?[0]["scope"], "thread");
        assert!(db.history(&mixed)?.is_empty());
        assert!(db.facts(&mixed, "board", false)?.is_empty());
        assert_eq!(db.facts(&mixed, "board", true)?[0]["scope"], "legacy");
        Ok(())
    }
}
