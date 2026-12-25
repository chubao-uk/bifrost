CREATE TABLE topic_local_workspaces (
    topic_id INTEGER PRIMARY KEY REFERENCES topics(id) ON DELETE CASCADE,
    path TEXT NOT NULL
);
