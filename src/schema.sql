CREATE TABLE thread (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  seq INTEGER NOT NULL DEFAULT 0,
  current_run TEXT
);
INSERT INTO thread(id) VALUES(1);
CREATE TABLE events (
  seq INTEGER PRIMARY KEY,
  at INTEGER NOT NULL,
  snapshot TEXT NOT NULL
);
CREATE TABLE receipts (
  principal TEXT NOT NULL,
  command_id TEXT NOT NULL,
  digest BLOB NOT NULL,
  snapshot TEXT NOT NULL,
  PRIMARY KEY(principal, command_id)
);
-- This fixture and journal stand in for the laptop worker. No host file is touched.
CREATE TABLE fixture (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  timeout_ms INTEGER NOT NULL
);
INSERT INTO fixture VALUES(1,3000);
CREATE TABLE worker_journal (
  run_id TEXT PRIMARY KEY,
  timeout_ms INTEGER NOT NULL
);
PRAGMA application_id = 1296389975;
PRAGMA user_version = 1;
