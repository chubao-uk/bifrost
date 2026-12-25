ALTER TABLE identities RENAME COLUMN removed_at TO old_removed_at;
ALTER TABLE identities ADD COLUMN removed_at TEXT
    CHECK (removed_at IS NULL OR (admin = 0 AND enabled = 0));
UPDATE identities SET removed_at = old_removed_at WHERE old_removed_at IS NOT NULL;
ALTER TABLE identities DROP COLUMN old_removed_at;
