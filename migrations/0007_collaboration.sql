CREATE TABLE communication_notes (
    scope TEXT NOT NULL CHECK(scope IN ('workspace','topic','agent')),
    target INTEGER NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY(scope,target)
);
CREATE TABLE paused_runners (
    agent_id INTEGER PRIMARY KEY REFERENCES identities(id)
);
CREATE TABLE agent_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    agent_id INTEGER NOT NULL REFERENCES identities(id),
    message_id INTEGER NOT NULL REFERENCES messages(id),
    status TEXT NOT NULL CHECK(status IN ('running','completed','skipped','replied','failed','queued')),
    started_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    finished_at TEXT,
    reply_id INTEGER REFERENCES messages(id),
    reason TEXT
);
CREATE INDEX run_source ON agent_runs(agent_id,message_id,id DESC);
CREATE UNIQUE INDEX run_pending ON agent_runs(agent_id,message_id) WHERE status IN ('running','queued');
CREATE INDEX thread_answers ON messages(reply_to);
