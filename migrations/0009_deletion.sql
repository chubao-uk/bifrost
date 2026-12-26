-- Never recycle a deleted topic ID, including IDs in external runner allowlists.
CREATE TABLE retired_topics (id INTEGER PRIMARY KEY);
ALTER TABLE topics ADD COLUMN deletion_revision INTEGER NOT NULL DEFAULT 0;
-- A delayed retry must not recreate a deleted post or wake agents again.
CREATE TABLE retired_submissions (
    author_id INTEGER NOT NULL,
    key TEXT NOT NULL,
    PRIMARY KEY(author_id,key)
);
CREATE INDEX runs_by_message ON agent_runs(message_id);
CREATE INDEX runs_by_reply ON agent_runs(reply_id);
