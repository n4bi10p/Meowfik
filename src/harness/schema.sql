CREATE TABLE IF NOT EXISTS devices (
 id TEXT PRIMARY KEY, role TEXT NOT NULL, digest TEXT UNIQUE NOT NULL, revoked INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS runs (
 id TEXT PRIMARY KEY, thread TEXT NOT NULL, device TEXT NOT NULL, request TEXT NOT NULL, digest TEXT NOT NULL,
 worker TEXT, cursor INTEGER NOT NULL, phase TEXT NOT NULL, approval TEXT UNIQUE, expiry INTEGER,
 UNIQUE(device,request));
CREATE UNIQUE INDEX IF NOT EXISTS active_thread ON runs(thread)
 WHERE phase NOT IN ('failed','completed','cancelled','denied','queued');
CREATE TABLE IF NOT EXISTS run_workspaces (
 run TEXT PRIMARY KEY, workspace TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS runs_by_workspace ON run_workspaces(workspace);
CREATE TABLE IF NOT EXISTS child_runs (
 run TEXT PRIMARY KEY REFERENCES runs(id), parent TEXT NOT NULL UNIQUE REFERENCES runs(id));
CREATE TABLE IF NOT EXISTS run_contexts (
 run TEXT PRIMARY KEY, scope TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS thread_inference (
 thread TEXT NOT NULL, scope TEXT NOT NULL, profile TEXT NOT NULL, route TEXT NOT NULL,
 PRIMARY KEY (thread,scope));
CREATE TABLE IF NOT EXISTS thread_forks (
 thread TEXT PRIMARY KEY, source TEXT NOT NULL, basis TEXT NOT NULL, scope TEXT NOT NULL, requested_run TEXT);
CREATE TABLE IF NOT EXISTS fork_turns (
 thread TEXT NOT NULL, position INTEGER NOT NULL, run TEXT NOT NULL, PRIMARY KEY(thread,position));
CREATE TABLE IF NOT EXISTS queued_turns (
 seq INTEGER PRIMARY KEY AUTOINCREMENT, run TEXT NOT NULL UNIQUE, route TEXT NOT NULL, text TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS events (
 thread TEXT NOT NULL, seq INTEGER NOT NULL, run TEXT NOT NULL, kind TEXT NOT NULL, data TEXT NOT NULL,
 at INTEGER NOT NULL, PRIMARY KEY(thread,seq));
CREATE INDEX IF NOT EXISTS by_run ON events(run);
CREATE VIRTUAL TABLE IF NOT EXISTS memory USING fts5(thread UNINDEXED, fact);
CREATE TABLE IF NOT EXISTS file_effects (
 operation TEXT PRIMARY KEY, run TEXT NOT NULL, worker TEXT NOT NULL, path TEXT NOT NULL,
 sha256 TEXT NOT NULL, received INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS file_effects_by_run ON file_effects(run);
CREATE TABLE IF NOT EXISTS inference_requests (
 id TEXT PRIMARY KEY, run TEXT NOT NULL, day INTEGER NOT NULL,
 reserved INTEGER NOT NULL, input INTEGER, output INTEGER);
CREATE INDEX IF NOT EXISTS inference_by_day ON inference_requests(day);
CREATE INDEX IF NOT EXISTS inference_by_run ON inference_requests(run);
CREATE TABLE IF NOT EXISTS inference_costs (
 request TEXT PRIMARY KEY, reserved INTEGER NOT NULL, estimated INTEGER,
 exceeded INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS acp_sessions (
 id TEXT PRIMARY KEY, device TEXT NOT NULL, workspace TEXT NOT NULL, worker TEXT);
CREATE INDEX IF NOT EXISTS acp_sessions_scope ON acp_sessions(device, workspace, worker, id);
CREATE TABLE IF NOT EXISTS memory_versions (
 id INTEGER PRIMARY KEY AUTOINCREMENT, revision INTEGER NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS memory_contexts (
 id INTEGER PRIMARY KEY, scope TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS workspace_preferences (
 id INTEGER PRIMARY KEY REFERENCES memory_versions(id), scope TEXT NOT NULL, key TEXT NOT NULL,
 source_run TEXT NOT NULL REFERENCES runs(id), verified_at INTEGER NOT NULL, UNIQUE(scope,key));
CREATE TABLE IF NOT EXISTS goals (
 id INTEGER PRIMARY KEY AUTOINCREMENT, thread TEXT NOT NULL, owner TEXT NOT NULL,
 revision INTEGER NOT NULL DEFAULT 1, state TEXT NOT NULL DEFAULT 'open',
 objective TEXT NOT NULL, acceptance TEXT NOT NULL, checkpoint TEXT, due_at INTEGER);
CREATE INDEX IF NOT EXISTS goals_by_thread ON goals(thread,id);
CREATE INDEX IF NOT EXISTS due_goals ON goals(due_at) WHERE state='open' AND due_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS goal_checkpoints (
 goal INTEGER NOT NULL, revision INTEGER NOT NULL, noticed_at INTEGER NOT NULL,
 PRIMARY KEY(goal,revision));
CREATE TABLE IF NOT EXISTS goal_schedules (
 owner TEXT NOT NULL, name TEXT NOT NULL, thread TEXT NOT NULL, every_minutes INTEGER NOT NULL,
 requested_start INTEGER, next_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'active',
 PRIMARY KEY(owner,name));
CREATE INDEX IF NOT EXISTS next_goal_schedule ON goal_schedules(next_at) WHERE state='active';
CREATE TABLE IF NOT EXISTS schedule_reviews (
 owner TEXT NOT NULL, name TEXT NOT NULL, occurrence INTEGER NOT NULL, reviewed_at INTEGER NOT NULL,
 coalesced INTEGER NOT NULL, notifications INTEGER NOT NULL, PRIMARY KEY(owner,name,occurrence));
CREATE TABLE IF NOT EXISTS scheduled_check_bindings (
 owner TEXT NOT NULL, name TEXT NOT NULL, worker TEXT NOT NULL, workspace TEXT NOT NULL,
 fingerprint TEXT NOT NULL, check_name TEXT, PRIMARY KEY(owner,name));
CREATE TABLE IF NOT EXISTS scheduled_check_reviews (
 owner TEXT NOT NULL, name TEXT NOT NULL, occurrence INTEGER NOT NULL, operation TEXT NOT NULL UNIQUE,
 state TEXT NOT NULL, output TEXT, PRIMARY KEY(owner,name,occurrence));
CREATE TABLE IF NOT EXISTS scheduled_ci_bindings (
 owner TEXT NOT NULL, name TEXT NOT NULL, repository TEXT NOT NULL, ref TEXT NOT NULL,
 binding TEXT NOT NULL, last_signature TEXT, PRIMARY KEY(owner,name));
CREATE TABLE IF NOT EXISTS scheduled_ci_reviews (
 owner TEXT NOT NULL, name TEXT NOT NULL, occurrence INTEGER NOT NULL, operation TEXT NOT NULL UNIQUE,
 state TEXT NOT NULL, output TEXT, PRIMARY KEY(owner,name,occurrence));
CREATE TABLE IF NOT EXISTS scheduled_ci_cooldowns (
 binding TEXT PRIMARY KEY, retry_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS inbox_notices (
 id INTEGER PRIMARY KEY AUTOINCREMENT, owner TEXT NOT NULL, thread TEXT NOT NULL,
 schedule TEXT NOT NULL, goal INTEGER, revision INTEGER, ci_message TEXT,
 created_at INTEGER NOT NULL, read_at INTEGER, UNIQUE(owner,goal,revision),
 CHECK ((goal IS NOT NULL AND revision IS NOT NULL AND ci_message IS NULL)
     OR (goal IS NULL AND revision IS NULL AND ci_message IS NOT NULL)));
CREATE INDEX IF NOT EXISTS inbox_by_owner ON inbox_notices(owner,id);
CREATE TABLE IF NOT EXISTS notification_subscriptions (
 owner TEXT NOT NULL, name TEXT NOT NULL, destination TEXT NOT NULL,
 binding TEXT NOT NULL, schedule_filter TEXT, state TEXT NOT NULL DEFAULT 'active',
 created_at INTEGER NOT NULL, PRIMARY KEY(owner,name));
CREATE TABLE IF NOT EXISTS notification_deliveries (
 id INTEGER PRIMARY KEY AUTOINCREMENT, delivery_id TEXT NOT NULL UNIQUE,
 owner TEXT NOT NULL, subscription TEXT NOT NULL, notice_id INTEGER NOT NULL,
 destination TEXT NOT NULL, binding TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'pending',
 attempts INTEGER NOT NULL DEFAULT 0, output TEXT, created_at INTEGER NOT NULL,
 updated_at INTEGER NOT NULL, UNIQUE(owner,subscription,notice_id));
CREATE INDEX IF NOT EXISTS deliveries_by_owner ON notification_deliveries(owner,id);
CREATE TABLE IF NOT EXISTS attachments (
 id TEXT PRIMARY KEY, owner TEXT NOT NULL, thread TEXT NOT NULL,
 name TEXT NOT NULL, media_type TEXT NOT NULL, size_bytes INTEGER NOT NULL,
 sha256 TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS attachments_by_thread ON attachments(owner,thread,created_at);
PRAGMA user_version=20;
