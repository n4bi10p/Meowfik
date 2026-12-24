use super::*;

const HOURLY_DELIVERY_LIMIT: u32 = 60;
const PAGE: u32 = 25;

#[derive(Deserialize, Serialize)]
pub struct Subscription {
    pub name: String,
    pub destination: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_filter: Option<String>,
    pub state: String,
    pub created_at: u64,
}

#[derive(Deserialize, Serialize)]
pub struct Delivery {
    pub id: u64,
    pub delivery_id: String,
    pub subscription: String,
    pub notice_id: u64,
    pub destination: String,
    pub state: String,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
}

pub(in crate::harness) struct PendingDelivery {
    pub delivery_id: String,
    pub destination: String,
    pub payload: Value,
}

pub(super) fn retire_device(db: &Connection, owner: &str, now: u64) -> Result<()> {
    db.execute(
        "UPDATE notification_subscriptions SET state='cancelled' WHERE owner=?1 AND state!='cancelled'",
        [owner],
    )?;
    db.execute(
        "UPDATE notification_deliveries SET state='stopped',output='The subscription owner was revoked.',updated_at=?2
         WHERE owner=?1 AND state IN ('pending','sending')",
        params![owner, now],
    )?;
    Ok(())
}

pub fn pause_restored(db: &Connection) -> Result<()> {
    db.execute(
        "UPDATE notification_subscriptions SET state='paused' WHERE state='active'",
        [],
    )?;
    db.execute(
        "UPDATE notification_deliveries SET state='stopped',output='Stopped during backup restore.'
         WHERE state IN ('pending','sending')",
        [],
    )?;
    Ok(())
}

pub(super) fn enqueue_for_notice(
    db: &Connection,
    owner: &str,
    schedule: &str,
    notice_id: u64,
    now: u64,
) -> Result<()> {
    let mut stmt = db.prepare_cached(
        "SELECT name,destination,binding FROM notification_subscriptions
         WHERE owner=?1 AND state='active' AND (schedule_filter IS NULL OR schedule_filter=?2)",
    )?;
    let subs = stmt
        .query_map(params![owner, schedule], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (subscription, destination, binding) in subs {
        let delivery_id = uuid();
        db.execute(
            "INSERT OR IGNORE INTO notification_deliveries(delivery_id,owner,subscription,notice_id,destination,binding,state,attempts,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,'pending',0,?7,?7)",
            params![delivery_id, owner, subscription, notice_id, destination, binding, now],
        )?;
    }
    Ok(())
}

impl Db {
    #[allow(clippy::too_many_arguments)]
    pub fn enroll_notification_subscription(
        &self,
        run: &str,
        thread: &str,
        name: &str,
        destination: &str,
        binding: &str,
        schedule_filter: Option<&str>,
        now: u64,
    ) -> Result<String> {
        ensure!(
            valid(name) && valid(destination) && schedule_filter.is_none_or(valid),
            "invalid notification subscription parameters"
        );
        self.write(|db| {
            let (state, operation) = approval_state(db, run)?;
            ensure!(
                state == "approved",
                "notification subscription approval is unavailable"
            );
            let owner: String = db.query_row(
                "SELECT device FROM runs WHERE id=?1 AND thread=?2",
                params![run, thread],
                |row| row.get(0),
            )?;
            ensure!(operator_active(db, &owner)?, "operator grant is unavailable");
            let existing: Option<String> = db
                .query_row(
                    "SELECT state FROM notification_subscriptions WHERE owner=?1 AND name=?2",
                    params![owner, name],
                    |row| row.get(0),
                )
                .optional()?;
            ensure!(
                existing.is_none(),
                "a notification subscription already uses that name"
            );
            let count: u32 = db.query_row(
                "SELECT count(*) FROM notification_subscriptions WHERE owner=?1 AND state!='cancelled'",
                [&owner],
                |row| row.get(0),
            )?;
            ensure!(count < 32, "notification subscription limit reached");
            db.execute(
                "INSERT INTO notification_subscriptions(owner,name,destination,binding,schedule_filter,state,created_at)
                 VALUES(?1,?2,?3,?4,?5,'active',?6)",
                params![owner, name, destination, binding, schedule_filter, now],
            )?;
            emit(
                db,
                run,
                "receipt",
                &json!({
                    "operation": operation,
                    "tool": "notify_subscribe",
                    "path": name,
                    "destination": destination,
                    "schedule": schedule_filter,
                }),
            )?;
            let message = match schedule_filter {
                Some(schedule) => format!(
                    "Subscribed {name} to deliver schedule {schedule} notices to {destination}"
                ),
                None => format!("Subscribed {name} to deliver all inbox notices to {destination}"),
            };
            transition(db, run, "completed", json!(message))?;
            Ok(message)
        })
    }

    pub fn notification_subscriptions(&self, owner: &str) -> Result<Vec<Subscription>> {
        self.with(|db| {
            let mut stmt = db.prepare_cached(
                "SELECT name,destination,schedule_filter,state,created_at
                 FROM notification_subscriptions
                 WHERE owner=?1 AND state!='cancelled'
                 ORDER BY name LIMIT 32",
            )?;
            Ok(stmt
                .query_map([owner], |row| {
                    Ok(Subscription {
                        name: row.get(0)?,
                        destination: row.get(1)?,
                        schedule_filter: row.get(2)?,
                        state: row.get(3)?,
                        created_at: row.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn change_notification_subscription(
        &self,
        owner: &str,
        name: &str,
        change: schedules::Change,
        now: u64,
    ) -> Result<Subscription> {
        ensure!(valid(name), "invalid subscription name");
        self.write(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            let old = db
                .query_row(
                    "SELECT name,destination,schedule_filter,state,created_at
                     FROM notification_subscriptions WHERE owner=?1 AND name=?2",
                    params![owner, name],
                    |row| {
                        Ok(Subscription {
                            name: row.get(0)?,
                            destination: row.get(1)?,
                            schedule_filter: row.get(2)?,
                            state: row.get(3)?,
                            created_at: row.get(4)?,
                        })
                    },
                )
                .optional()?
                .context("no notification subscription with that name for this device")?;
            let state = match change {
                schedules::Change::Pause => "paused",
                schedules::Change::Resume => "active",
                schedules::Change::Cancel => "cancelled",
            };
            if old.state == state {
                return Ok(old);
            }
            ensure!(
                old.state != "cancelled",
                "use a new name after cancelling a subscription"
            );
            db.execute(
                "UPDATE notification_subscriptions SET state=?3 WHERE owner=?1 AND name=?2",
                params![owner, name, state],
            )?;
            if state == "cancelled" {
                db.execute(
                    "UPDATE notification_deliveries SET state='stopped',output='The subscription was cancelled.',updated_at=?3
                     WHERE owner=?1 AND subscription=?2 AND state IN ('pending','sending')",
                    params![owner, name, now],
                )?;
            }
            Ok(Subscription {
                state: state.into(),
                ..old
            })
        })
    }

    pub fn notification_deliveries(
        &self,
        owner: &str,
        after: Option<u64>,
        before: Option<u64>,
        state: Option<&str>,
    ) -> Result<Vec<Delivery>> {
        ensure!(
            after.is_none() || before.is_none(),
            "choose an after or before cursor"
        );
        if let Some(s) = state {
            ensure!(
                matches!(
                    s,
                    "pending" | "sending" | "delivered" | "failed" | "stopped"
                ),
                "use state pending, sending, delivered, failed or stopped"
            );
        }
        self.with(|db| {
            let direction = if after.is_some() { "ASC" } else { "DESC" };
            let mut stmt = db.prepare_cached(&format!(
                "SELECT id,delivery_id,subscription,notice_id,destination,state,attempts,output,created_at,updated_at
                 FROM notification_deliveries
                 WHERE owner=?1 AND (?2 IS NULL OR id>?2) AND (?3 IS NULL OR id<?3)
                   AND (?4 IS NULL OR state=?4)
                 ORDER BY id {direction} LIMIT ?5"
            ))?;
            Ok(stmt
                .query_map(params![owner, after, before, state, PAGE], |row| {
                    Ok(Delivery {
                        id: row.get(0)?,
                        delivery_id: row.get(1)?,
                        subscription: row.get(2)?,
                        notice_id: row.get(3)?,
                        destination: row.get(4)?,
                        state: row.get(5)?,
                        attempts: row.get(6)?,
                        output: row.get(7)?,
                        created_at: row.get(8)?,
                        updated_at: row.get(9)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn retry_notification_delivery(&self, owner: &str, id: u64, now: u64) -> Result<Delivery> {
        self.write(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            let updated = db
                .query_row(
                    "UPDATE notification_deliveries SET state='pending',output=NULL,updated_at=?3
                     WHERE owner=?1 AND id=?2 AND state='failed'
                       AND EXISTS(SELECT 1 FROM notification_subscriptions s
                                  WHERE s.owner=notification_deliveries.owner
                                    AND s.name=notification_deliveries.subscription
                                    AND s.state='active')
                     RETURNING id,delivery_id,subscription,notice_id,destination,state,attempts,output,created_at,updated_at",
                    params![owner, id, now],
                    |row| {
                        Ok(Delivery {
                            id: row.get(0)?,
                            delivery_id: row.get(1)?,
                            subscription: row.get(2)?,
                            notice_id: row.get(3)?,
                            destination: row.get(4)?,
                            state: row.get(5)?,
                            attempts: row.get(6)?,
                            output: row.get(7)?,
                            created_at: row.get(8)?,
                            updated_at: row.get(9)?,
                        })
                    },
                )
                .optional()?
                .context("only failed deliveries on an active subscription can be retried")?;
            Ok(updated)
        })
    }

    pub(in crate::harness) fn claim_due_delivery(
        &self,
        bindings: &[(String, String)],
        now: u64,
    ) -> Result<Option<PendingDelivery>> {
        if bindings.is_empty() {
            return Ok(None);
        }
        self.write(|db| {
            let available: bool = db.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM notification_deliveries WHERE state='sending')
                  AND (SELECT count(*) FROM notification_deliveries WHERE updated_at>?1 AND attempts>0)<?2",
                params![now.saturating_sub(3600), HOURLY_DELIVERY_LIMIT],
                |row| row.get(0),
            )?;
            if !available {
                return Ok(None);
            }
            let mut stmt = db.prepare_cached(
                "SELECT d.id,d.delivery_id,d.destination,d.binding,n.id,n.thread,n.schedule,
                        n.goal,n.revision,g.checkpoint,n.ci_message,n.created_at
                 FROM notification_deliveries d
                 JOIN notification_subscriptions s ON s.owner=d.owner AND s.name=d.subscription
                 JOIN devices dev ON dev.id=d.owner
                 JOIN inbox_notices n ON n.id=d.notice_id AND n.owner=d.owner
                 LEFT JOIN goals g ON g.id=n.goal AND g.revision=n.revision AND g.state='open'
                 WHERE d.state='pending' AND s.state='active' AND dev.revoked=0 AND dev.role='operator'
                 ORDER BY d.id ASC LIMIT 32",
            )?;
            let candidates = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, u64>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<u64>>(7)?,
                        row.get::<_, Option<u64>>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, u64>(11)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let chosen = candidates.into_iter().find(|item| {
                bindings
                    .iter()
                    .any(|(dest, binding)| *dest == item.2 && *binding == item.3)
            });
            let Some((
                id,
                delivery_id,
                destination,
                _binding,
                notice_id,
                thread,
                schedule,
                goal,
                revision,
                checkpoint,
                ci_message,
                notice_created_at,
            )) = chosen
            else {
                return Ok(None);
            };
            db.execute(
                "UPDATE notification_deliveries SET state='sending',attempts=attempts+1,updated_at=?2 WHERE id=?1",
                params![id, now],
            )?;
            let kind = if ci_message.is_some() {
                "ci_watch"
            } else {
                "goal_checkpoint"
            };
            let payload = json!({
                "delivery_id": delivery_id,
                "kind": kind,
                "notice_id": notice_id,
                "thread": thread,
                "schedule": schedule,
                "goal": goal,
                "revision": revision,
                "checkpoint": checkpoint,
                "ci_message": ci_message,
                "created_at": notice_created_at,
            });
            Ok(Some(PendingDelivery {
                delivery_id,
                destination,
                payload,
            }))
        })
    }

    pub(in crate::harness) fn delivery_active(&self, delivery_id: &str) -> Result<bool> {
        self.with(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM notification_deliveries WHERE delivery_id=?1 AND state='sending')",
                [delivery_id],
                |row| row.get(0),
            )?)
        })
    }

    pub(in crate::harness) fn finish_delivery(
        &self,
        delivery_id: &str,
        result: Result<String>,
        now: u64,
    ) -> Result<()> {
        self.write(|db| {
            let (state, mut output) = match result {
                Ok(detail) => ("delivered", clean(&detail)),
                Err(error) => ("failed", clean(&error.to_string())),
            };
            output.truncate(output.floor_char_boundary(output.len().min(1024)));
            db.execute(
                "UPDATE notification_deliveries SET state=?2,output=?3,updated_at=?4
                 WHERE delivery_id=?1 AND state='sending'",
                params![delivery_id, state, output, now],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_and_recovered_deliveries_do_not_auto_replay() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let db = Db::open(&home)?;
        let device = db.pair("operator", &home.join("operator.token"))?;
        let owner = device["device"].as_str().unwrap();
        let notice_id = db.write(|conn| {
            conn.execute(
                "INSERT INTO notification_subscriptions(owner,name,destination,binding,state,created_at)
                 VALUES(?1,'ops','hook','https://example.test/hook|','active',100)",
                [owner],
            )?;
            conn.execute(
                "INSERT INTO inbox_notices(owner,thread,schedule,ci_message,created_at)
                 VALUES(?1,'project','watch','CI failed',101)",
                [owner],
            )?;
            let id = conn.last_insert_rowid() as u64;
            enqueue_for_notice(conn, owner, "watch", id, 101)?;
            Ok(id)
        })?;
        assert!(notice_id > 0);
        let bindings = vec![("hook".into(), "https://example.test/hook|".into())];
        let claimed = db.claim_due_delivery(&bindings, 102)?.unwrap();
        assert!(db.delivery_active(&claimed.delivery_id)?);

        // Recovery turns an in-flight sending row into failed without auto-replay.
        db.recover()?;
        assert!(!db.delivery_active(&claimed.delivery_id)?);
        assert!(db.claim_due_delivery(&bindings, 103)?.is_none());

        let deliveries = db.notification_deliveries(owner, None, None, Some("failed"))?;
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].attempts, 1);

        // Explicit retry re-queues the failed delivery with the same delivery_id.
        let retried = db.retry_notification_delivery(owner, deliveries[0].id, 104)?;
        assert_eq!(retried.state, "pending");
        assert_eq!(retried.delivery_id, claimed.delivery_id);

        let again = db.claim_due_delivery(&bindings, 105)?.unwrap();
        assert_eq!(again.delivery_id, claimed.delivery_id);
        db.finish_delivery(&again.delivery_id, Ok("HTTP 200".into()), 106)?;
        assert!(
            db.retry_notification_delivery(owner, deliveries[0].id, 107)
                .is_err()
        );

        // Cancelling a subscription stops new pending rows.
        db.write(|conn| {
            conn.execute(
                "INSERT INTO inbox_notices(owner,thread,schedule,ci_message,created_at)
                 VALUES(?1,'project','watch','CI passed',108)",
                [owner],
            )?;
            let id = conn.last_insert_rowid() as u64;
            enqueue_for_notice(conn, owner, "watch", id, 108)?;
            Ok(())
        })?;
        // A paused subscription must reject retrying a failed delivery on that subscription.
        db.write(|conn| {
            conn.execute(
                "INSERT INTO inbox_notices(owner,thread,schedule,ci_message,created_at)
                 VALUES(?1,'project','watch','CI flaky',108)",
                [owner],
            )?;
            let id = conn.last_insert_rowid() as u64;
            enqueue_for_notice(conn, owner, "watch", id, 108)?;
            conn.execute(
                "UPDATE notification_deliveries SET state='failed',attempts=1 WHERE notice_id=?1",
                [id],
            )?;
            Ok(())
        })?;
        let flaky = db.notification_deliveries(owner, None, None, Some("failed"))?;
        assert_eq!(flaky.len(), 1);
        db.change_notification_subscription(owner, "ops", schedules::Change::Pause, 109)?;
        assert!(
            db.retry_notification_delivery(owner, flaky[0].id, 109)
                .is_err()
        );
        db.change_notification_subscription(owner, "ops", schedules::Change::Cancel, 110)?;
        assert!(db.claim_due_delivery(&bindings, 111)?.is_none());
        let stopped = db.notification_deliveries(owner, None, None, Some("stopped"))?;
        assert_eq!(stopped.len(), 1);
        Ok(())
    }
}
