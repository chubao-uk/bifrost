CREATE TABLE admin_passwords (
    identity_id INTEGER PRIMARY KEY REFERENCES identities(id),
    password_hash TEXT NOT NULL
);

ALTER TABLE api_keys ADD COLUMN expires_at TEXT;
