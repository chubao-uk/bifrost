CREATE TABLE mcp_subscriptions (
    id TEXT PRIMARY KEY,
    key_id INTEGER NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
    callback TEXT NOT NULL,
    secret BLOB NOT NULL,
    previous BLOB,
    rotate_until INTEGER,
    expires INTEGER NOT NULL,
    cursor INTEGER NOT NULL,
    revision TEXT NOT NULL
);
