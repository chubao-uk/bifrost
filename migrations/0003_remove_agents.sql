ALTER TABLE identities ADD COLUMN removed_at TEXT
    CHECK (removed_at IS NULL OR (kind = 'agent' AND enabled = 0));
