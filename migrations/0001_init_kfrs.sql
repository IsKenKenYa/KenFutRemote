CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    username TEXT UNIQUE NOT NULL,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('admin', 'member')),
    disabled INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS devices (
    peer_id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    platform TEXT NOT NULL,
    rendezvous_uuid BLOB,
    last_seen INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS devices_by_user ON devices(user_id);

CREATE TABLE IF NOT EXISTS invites (
    code TEXT PRIMARY KEY NOT NULL,
    remaining_uses INTEGER NOT NULL CHECK(remaining_uses >= 0),
    expires_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_logs (
    id INTEGER PRIMARY KEY,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    allow_register INTEGER NOT NULL DEFAULT 0,
    relay_max_mbps_per_session INTEGER NOT NULL CHECK(relay_max_mbps_per_session BETWEEN 1 AND 100000)
);

CREATE TABLE IF NOT EXISTS sessions (
    token_hash BLOB PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_by_user ON sessions(user_id);
CREATE INDEX IF NOT EXISTS sessions_by_expiry ON sessions(expires_at);

CREATE TABLE IF NOT EXISTS address_book_entries (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    peer_id TEXT NOT NULL,
    entry_json TEXT NOT NULL,
    PRIMARY KEY(user_id, peer_id)
);
CREATE TABLE IF NOT EXISTS address_book_tags (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    tags_json TEXT NOT NULL,
    tag_colors_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS user_totp_secrets (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    secret_base32 TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    last_used_step INTEGER
);

CREATE TABLE IF NOT EXISTS rendezvous_keys (
    peer_id TEXT PRIMARY KEY NOT NULL,
    uuid BLOB NOT NULL,
    pk BLOB NOT NULL
);
