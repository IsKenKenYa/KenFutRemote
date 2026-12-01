-- KenFutRemote M1 initial schema (SQLite default; PostgreSQL-portable layout).
-- Separates Tenant -> User -> Device (owner) -> DeviceShare (friend ACL & quota).

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS tenants (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    max_devices INTEGER NOT NULL DEFAULT 16,
    max_relay_bitrate_kbps INTEGER NOT NULL DEFAULT 20000,
    created_at_unix INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    tenant_id TEXT NOT NULL,
    username TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'member',
    created_at_unix INTEGER NOT NULL,
    UNIQUE (tenant_id, username),
    FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY NOT NULL,
    tenant_id TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    platform TEXT NOT NULL,
    public_key_ed25519 TEXT NOT NULL UNIQUE,
    last_observed_addr TEXT,
    last_seen_unix INTEGER NOT NULL,
    created_at_unix INTEGER NOT NULL,
    FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON DELETE CASCADE,
    FOREIGN KEY (owner_user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS device_shares (
    id TEXT PRIMARY KEY NOT NULL,
    device_id TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    grantee_user_id TEXT NOT NULL,
    permission TEXT NOT NULL DEFAULT 'control',
    max_relay_bitrate_kbps INTEGER,
    expires_at_unix INTEGER,
    created_at_unix INTEGER NOT NULL,
    UNIQUE (device_id, grantee_user_id),
    FOREIGN KEY (device_id) REFERENCES devices(id) ON DELETE CASCADE,
    FOREIGN KEY (owner_user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (grantee_user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_users_tenant ON users(tenant_id);
CREATE INDEX IF NOT EXISTS idx_devices_owner ON devices(owner_user_id);
CREATE INDEX IF NOT EXISTS idx_device_shares_grantee ON device_shares(grantee_user_id);
