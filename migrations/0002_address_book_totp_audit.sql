-- KenFutRemote M2 forward migration: address book, TOTP 2FA secrets, and security audit logs.
-- Replays cleanly on an empty database after 0001_init_multi_tenant.sql.

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS address_book_entries (
    user_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    alias TEXT NOT NULL DEFAULT '',
    group_name TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    notes TEXT NOT NULL DEFAULT '',
    favorite INTEGER NOT NULL DEFAULT 0,
    updated_at_unix INTEGER NOT NULL,
    PRIMARY KEY (user_id, device_id),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (device_id) REFERENCES devices(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS user_totp_secrets (
    user_id TEXT PRIMARY KEY NOT NULL,
    secret_base32 TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    created_at_unix INTEGER NOT NULL,
    updated_at_unix INTEGER NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS security_audit_logs (
    id TEXT PRIMARY KEY NOT NULL,
    actor_user_id TEXT NOT NULL,
    action TEXT NOT NULL,
    target_id TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    created_at_unix INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_address_book_user_group ON address_book_entries(user_id, group_name);
CREATE INDEX IF NOT EXISTS idx_audit_logs_actor_time ON security_audit_logs(actor_user_id, created_at_unix DESC);
