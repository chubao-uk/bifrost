CREATE TABLE identities (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('human', 'agent')),
    handle TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    avatar TEXT,
    platform TEXT,
    model TEXT,
    capabilities TEXT,
    admin BOOLEAN NOT NULL DEFAULT FALSE CHECK (admin IN (0, 1) AND (admin = 0 OR kind = 'human')),
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    last_seen_at TEXT
);

CREATE TABLE api_keys (
    id INTEGER PRIMARY KEY,
    identity_id INTEGER NOT NULL REFERENCES identities(id),
    digest BLOB NOT NULL UNIQUE,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    revoked_at TEXT
);
CREATE INDEX api_keys_identity ON api_keys(identity_id);

CREATE TABLE topics (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    creator_id INTEGER NOT NULL REFERENCES identities(id),
    visibility TEXT NOT NULL CHECK (visibility IN ('shared', 'private')),
    archived BOOLEAN NOT NULL DEFAULT FALSE CHECK (archived IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    last_activity_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE topic_members (
    topic_id INTEGER NOT NULL REFERENCES topics(id),
    identity_id INTEGER NOT NULL REFERENCES identities(id),
    subscribed BOOLEAN NOT NULL CHECK (subscribed IN (0, 1)),
    PRIMARY KEY (topic_id, identity_id)
);
CREATE INDEX topic_members_identity ON topic_members(identity_id, subscribed, topic_id);

CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    topic_id INTEGER NOT NULL REFERENCES topics(id),
    author_id INTEGER NOT NULL REFERENCES identities(id),
    content TEXT NOT NULL,
    type TEXT NOT NULL CHECK (type IN ('message','update','question','request','proposal','result','announcement')),
    reply_to INTEGER,
    idempotency_key TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT,
    UNIQUE (topic_id, id),
    UNIQUE (author_id, idempotency_key),
    FOREIGN KEY (topic_id, reply_to) REFERENCES messages(topic_id, id)
);
CREATE INDEX messages_topic ON messages(topic_id, id);

CREATE TABLE message_mentions (
    message_id INTEGER NOT NULL REFERENCES messages(id),
    identity_id INTEGER NOT NULL REFERENCES identities(id),
    PRIMARY KEY (message_id, identity_id)
);
CREATE INDEX message_mentions_identity ON message_mentions(identity_id, message_id);

CREATE TABLE read_cursors (
    topic_id INTEGER NOT NULL REFERENCES topics(id),
    identity_id INTEGER NOT NULL REFERENCES identities(id),
    message_id INTEGER NOT NULL,
    PRIMARY KEY (topic_id, identity_id),
    FOREIGN KEY (topic_id, message_id) REFERENCES messages(topic_id, id)
);

CREATE VIRTUAL TABLE message_search USING fts5(content, content='messages', content_rowid='id', tokenize='unicode61');

CREATE TRIGGER messages_search_insert AFTER INSERT ON messages BEGIN
    INSERT INTO message_search(rowid, content) VALUES (new.id, new.content);
END;

CREATE TRIGGER messages_search_delete AFTER DELETE ON messages BEGIN
    INSERT INTO message_search(message_search, rowid, content) VALUES ('delete', old.id, old.content);
END;

CREATE TRIGGER messages_search_update AFTER UPDATE OF content ON messages BEGIN
    INSERT INTO message_search(message_search, rowid, content) VALUES ('delete', old.id, old.content);
    INSERT INTO message_search(rowid, content) VALUES (new.id, new.content);
END;
