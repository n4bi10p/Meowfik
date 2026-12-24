use super::*;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PruneRequest {
    pub older_than_days: u32,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneReport {
    pub cutoff: u64,
    pub dry_run: bool,
    pub deliveries: usize,
    pub inbox_notices: usize,
    pub schedule_reviews: usize,
}

impl Db {
    /// Export operator-scoped thread state without device credentials or secrets.
    pub fn export_thread(&self, owner: &str, thread: &str, now: u64) -> Result<Value> {
        ensure!(valid(thread), "invalid thread");
        self.with(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            let mut events_stmt = db.prepare_cached(
                "SELECT seq,run,kind,data,at FROM events WHERE thread=?1 ORDER BY seq ASC",
            )?;
            let events = events_stmt
                .query_map([thread], |row| {
                    let raw: String = row.get(3)?;
                    let data = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
                    Ok(json!({
                        "seq": row.get::<_, u64>(0)?,
                        "run": row.get::<_, String>(1)?,
                        "kind": row.get::<_, String>(2)?,
                        "data": data,
                        "at": row.get::<_, u64>(4)?,
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut goals_stmt = db.prepare_cached(
                "SELECT id,revision,state,objective,acceptance,checkpoint,due_at
                 FROM goals WHERE thread=?1 AND owner=?2 ORDER BY id ASC",
            )?;
            let goals = goals_stmt
                .query_map(params![thread, owner], |row| {
                    Ok(json!({
                        "id": row.get::<_, u64>(0)?,
                        "revision": row.get::<_, u64>(1)?,
                        "state": row.get::<_, String>(2)?,
                        "objective": row.get::<_, String>(3)?,
                        "acceptance": row.get::<_, String>(4)?,
                        "checkpoint": row.get::<_, Option<String>>(5)?,
                        "due_at": row.get::<_, Option<u64>>(6)?,
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut inbox_stmt = db.prepare_cached(
                "SELECT id,schedule,goal,revision,ci_message,created_at,read_at
                 FROM inbox_notices WHERE thread=?1 AND owner=?2 ORDER BY id ASC",
            )?;
            let inbox = inbox_stmt
                .query_map(params![thread, owner], |row| {
                    Ok(json!({
                        "id": row.get::<_, u64>(0)?,
                        "schedule": row.get::<_, String>(1)?,
                        "goal": row.get::<_, Option<u64>>(2)?,
                        "revision": row.get::<_, Option<u64>>(3)?,
                        "ci_message": row.get::<_, Option<String>>(4)?,
                        "created_at": row.get::<_, u64>(5)?,
                        "read_at": row.get::<_, Option<u64>>(6)?,
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut facts_stmt = db.prepare_cached(
                "SELECT memory.rowid,memory.fact,v.revision
                 FROM memory JOIN memory_versions v ON v.id=memory.rowid
                 JOIN memory_contexts c ON c.id=memory.rowid
                 WHERE memory.thread=?1 AND c.scope='thread'
                 ORDER BY memory.rowid ASC",
            )?;
            let facts = facts_stmt
                .query_map([thread], |row| {
                    Ok(json!({
                        "id": row.get::<_, i64>(0)?,
                        "fact": row.get::<_, String>(1)?,
                        "revision": row.get::<_, u64>(2)?,
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            Ok(json!({
                "format": "meowfik-export-v1",
                "thread": thread,
                "exported_at": now,
                "events": events,
                "goals": goals,
                "inbox_notices": inbox,
                "thread_facts": facts,
            }))
        })
    }

    /// Prune expired, terminal operator-owned background history without touching active work or receipts.
    pub fn prune_owner_history(
        &self,
        owner: &str,
        request: &PruneRequest,
        now: u64,
    ) -> Result<PruneReport> {
        ensure!(
            (1..=3650).contains(&request.older_than_days),
            "retention window must be between 1 and 3650 days"
        );
        let cutoff = now.saturating_sub(u64::from(request.older_than_days) * 86_400);
        self.write(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            let deliveries: usize = db.query_row(
                "SELECT count(*) FROM notification_deliveries
                 WHERE owner=?1 AND state IN ('delivered','failed','stopped') AND updated_at<?2",
                params![owner, cutoff],
                |row| row.get(0),
            )?;
            let inbox_notices: usize = db.query_row(
                "SELECT count(*) FROM inbox_notices n
                 WHERE n.owner=?1 AND n.read_at IS NOT NULL AND n.read_at<?2
                   AND NOT EXISTS(SELECT 1 FROM notification_deliveries d
                                  WHERE d.owner=n.owner AND d.notice_id=n.id AND d.state IN ('pending','sending'))",
                params![owner, cutoff],
                |row| row.get(0),
            )?;
            let schedule_reviews: usize = db.query_row(
                "SELECT count(*) FROM schedule_reviews r
                 WHERE r.owner=?1 AND r.reviewed_at<?2
                   AND NOT EXISTS(SELECT 1 FROM scheduled_check_reviews c
                                  WHERE c.owner=r.owner AND c.name=r.name AND c.occurrence=r.occurrence AND c.state='running')
                   AND NOT EXISTS(SELECT 1 FROM scheduled_ci_reviews i
                                  WHERE i.owner=r.owner AND i.name=r.name AND i.occurrence=r.occurrence AND i.state='running')",
                params![owner, cutoff],
                |row| row.get(0),
            )?;
            if !request.dry_run {
                db.execute(
                    "DELETE FROM notification_deliveries
                     WHERE owner=?1 AND state IN ('delivered','failed','stopped') AND updated_at<?2",
                    params![owner, cutoff],
                )?;
                db.execute(
                    "DELETE FROM inbox_notices
                     WHERE owner=?1 AND read_at IS NOT NULL AND read_at<?2
                       AND NOT EXISTS(SELECT 1 FROM notification_deliveries d
                                      WHERE d.owner=inbox_notices.owner AND d.notice_id=inbox_notices.id AND d.state IN ('pending','sending'))",
                    params![owner, cutoff],
                )?;
                db.execute(
                    "DELETE FROM schedule_reviews
                     WHERE owner=?1 AND reviewed_at<?2
                       AND NOT EXISTS(SELECT 1 FROM scheduled_check_reviews c
                                      WHERE c.owner=schedule_reviews.owner AND c.name=schedule_reviews.name AND c.occurrence=schedule_reviews.occurrence AND c.state='running')
                       AND NOT EXISTS(SELECT 1 FROM scheduled_ci_reviews i
                                      WHERE i.owner=schedule_reviews.owner AND i.name=schedule_reviews.name AND i.occurrence=schedule_reviews.occurrence AND i.state='running')",
                    params![owner, cutoff],
                )?;
                db.execute(
                    "DELETE FROM scheduled_check_reviews
                     WHERE owner=?1 AND NOT EXISTS(
                         SELECT 1 FROM schedule_reviews r
                         WHERE r.owner=scheduled_check_reviews.owner
                           AND r.name=scheduled_check_reviews.name
                           AND r.occurrence=scheduled_check_reviews.occurrence)",
                    [owner],
                )?;
                db.execute(
                    "DELETE FROM scheduled_ci_reviews
                     WHERE owner=?1 AND NOT EXISTS(
                         SELECT 1 FROM schedule_reviews r
                         WHERE r.owner=scheduled_ci_reviews.owner
                           AND r.name=scheduled_ci_reviews.name
                           AND r.occurrence=scheduled_ci_reviews.occurrence)",
                    [owner],
                )?;
            }
            Ok(PruneReport {
                cutoff,
                dry_run: request.dry_run,
                deliveries,
                inbox_notices,
                schedule_reviews,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_unread_notices_in_flight_work_and_peer_data() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let db = Db::open(&home)?;
        let owner_dev = db.pair("operator", &home.join("owner.token"))?;
        let peer_dev = db.pair("operator", &home.join("peer.token"))?;
        let owner = owner_dev["device"].as_str().unwrap();
        let peer = peer_dev["device"].as_str().unwrap();
        let now = 200 * 86_400;
        let old = 10 * 86_400;
        db.write(|conn| {
            // Owner: one old read notice, one old unread notice, one peer old read notice.
            conn.execute(
                "INSERT INTO inbox_notices(id,owner,thread,schedule,ci_message,created_at,read_at)
                 VALUES(1,?1,'t','s','old read',?2,?2)",
                params![owner, old],
            )?;
            conn.execute(
                "INSERT INTO inbox_notices(id,owner,thread,schedule,ci_message,created_at,read_at)
                 VALUES(2,?1,'t','s','old unread',?2,NULL)",
                params![owner, old],
            )?;
            conn.execute(
                "INSERT INTO inbox_notices(id,owner,thread,schedule,ci_message,created_at,read_at)
                 VALUES(3,?1,'t','s','peer old read',?2,?2)",
                params![peer, old],
            )?;
            // Old delivered delivery vs old pending delivery blocking notice deletion if attached.
            conn.execute(
                "INSERT INTO notification_deliveries(delivery_id,owner,subscription,notice_id,destination,binding,state,attempts,created_at,updated_at)
                 VALUES('d1',?1,'ops',1,'hook','b','delivered',1,?2,?2)",
                params![owner, old],
            )?;
            conn.execute(
                "INSERT INTO notification_deliveries(delivery_id,owner,subscription,notice_id,destination,binding,state,attempts,created_at,updated_at)
                 VALUES('d2',?1,'ops',2,'hook','b','pending',0,?2,?2)",
                params![owner, old],
            )?;
            // Old completed CI review vs old running CI review.
            conn.execute(
                "INSERT INTO schedule_reviews(owner,name,occurrence,reviewed_at,coalesced,notifications)
                 VALUES(?1,'ci',1,?2,0,0),(?1,'ci',2,?2,0,0)",
                params![owner, old],
            )?;
            conn.execute(
                "INSERT INTO scheduled_ci_reviews(owner,name,occurrence,operation,state)
                 VALUES(?1,'ci',1,'op1','completed'),(?1,'ci',2,'op2','running')",
                [owner],
            )?;
            Ok(())
        })?;

        let preview = db.prune_owner_history(
            owner,
            &PruneRequest {
                older_than_days: 30,
                dry_run: true,
            },
            now,
        )?;
        assert_eq!(
            (
                preview.deliveries,
                preview.inbox_notices,
                preview.schedule_reviews
            ),
            (1, 1, 1)
        );
        // Dry-run leaves rows intact.
        assert_eq!(db.inbox(owner, None, None, false)?.len(), 2);

        let applied = db.prune_owner_history(
            owner,
            &PruneRequest {
                older_than_days: 30,
                dry_run: false,
            },
            now,
        )?;
        assert!(!applied.dry_run);
        assert_eq!(
            (
                applied.deliveries,
                applied.inbox_notices,
                applied.schedule_reviews
            ),
            (1, 1, 1)
        );
        // Unread owner notice, pending delivery, running CI review, and peer notice survive.
        let owner_left = db.inbox(owner, None, None, false)?;
        assert_eq!(owner_left.len(), 1);
        assert_eq!(owner_left[0].id, 2);
        assert_eq!(db.inbox(peer, None, None, false)?.len(), 1);
        assert_eq!(
            db.notification_deliveries(owner, None, None, Some("pending"))?
                .len(),
            1
        );
        Ok(())
    }
}
