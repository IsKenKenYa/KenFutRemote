//! SQLite-backed tenant, account, device, and friend-share storage.

use std::str::FromStr;

use async_trait::async_trait;
use kfr_protocol::auth::{
    AccessDecision, DevicePlatform, DeviceRecord, DeviceShare, SharePermission, User, UserRole,
};
use serde::{Deserialize, Serialize};
use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteRow},
};
use thiserror::Error;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AddressBookEntry {
    pub user_id: String,
    pub device_id: String,
    pub alias: String,
    pub group_name: String,
    pub tags: Vec<String>,
    pub notes: String,
    pub favorite: bool,
    pub updated_at_unix: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TotpRecord {
    pub user_id: String,
    pub secret_base32: String,
    pub enabled: bool,
    pub created_at_unix: i64,
    pub updated_at_unix: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AuditLogEntry {
    pub id: String,
    pub actor_user_id: String,
    pub action: String,
    pub target_id: String,
    pub detail: String,
    pub created_at_unix: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AdminOverviewData {
    pub user_count: u64,
    pub devices: Vec<DeviceRecord>,
    pub shares: Vec<DeviceShare>,
    pub recent_audits: Vec<AuditLogEntry>,
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("owner, device, or grantee does not match the tenant and ownership constraints")]
    InvalidRelationship,
    #[error("invalid {0} in stored data")]
    InvalidData(&'static str),
}

type Result<T> = std::result::Result<T, StorageError>;

#[async_trait]
pub trait ServerStorage: Send + Sync {
    async fn ensure_default_tenant(&self) -> Result<()>;
    async fn create_user(&self, user: &User, password_hash: &str) -> Result<()>;
    async fn get_user(&self, user_id: &str) -> Result<Option<User>>;
    async fn get_user_credentials(
        &self,
        tenant_id: &str,
        username: &str,
    ) -> Result<Option<(User, String)>>;
    async fn register_device(&self, device: &DeviceRecord) -> Result<()>;
    async fn get_device(&self, device_id: &str) -> Result<Option<DeviceRecord>>;
    async fn list_accessible_devices(&self, user_id: &str) -> Result<Vec<DeviceRecord>>;
    async fn create_or_update_share(&self, share: &DeviceShare) -> Result<DeviceShare>;
    async fn revoke_share(
        &self,
        owner_user_id: &str,
        device_id: &str,
        grantee_user_id: &str,
    ) -> Result<bool>;
    async fn check_device_access(
        &self,
        requesting_user_id: &str,
        device_id: &str,
        now_unix: i64,
    ) -> Result<AccessDecision>;
    async fn create_refresh_session(
        &self,
        token_hash_hex: &str,
        user_id: &str,
        tenant_id: &str,
        expires_at_unix: i64,
    ) -> Result<()>;
    async fn consume_refresh_session(
        &self,
        token_hash_hex: &str,
        now_unix: i64,
    ) -> Result<Option<User>>;
    async fn revoke_refresh_session(&self, token_hash_hex: &str) -> Result<bool>;
    async fn upsert_address_book_entry(&self, entry: &AddressBookEntry) -> Result<AddressBookEntry>;
    async fn list_address_book(&self, user_id: &str) -> Result<Vec<AddressBookEntry>>;
    async fn delete_address_book_entry(&self, user_id: &str, device_id: &str) -> Result<bool>;
    async fn upsert_totp_secret(&self, user_id: &str, secret_base32: &str) -> Result<TotpRecord>;
    async fn get_totp_secret(&self, user_id: &str) -> Result<Option<TotpRecord>>;
    async fn set_totp_enabled(&self, user_id: &str, enabled: bool) -> Result<bool>;
    async fn delete_totp_secret(&self, user_id: &str) -> Result<bool>;
    async fn revoke_device(&self, owner_user_id: Option<&str>, device_id: &str) -> Result<bool>;
    async fn append_audit_log(&self, entry: &AuditLogEntry) -> Result<()>;
    async fn list_audit_logs(&self, actor_user_id: &str, limit: u32) -> Result<Vec<AuditLogEntry>>;
    async fn admin_overview(&self) -> Result<AdminOverviewData>;
}

#[derive(Clone)]
pub struct SqliteStorage {
    pool: SqlitePool,
}

impl SqliteStorage {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let options = SqliteConnectOptions::from_str(database_url)?
            .create_if_missing(true)
            .foreign_keys(true);
        let pool = SqlitePool::connect_with(options).await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0001_init_multi_tenant.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0002_address_book_totp_audit.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS user_sessions (
                token_hash_hex TEXT PRIMARY KEY,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                tenant_id TEXT NOT NULL,
                expires_at_unix INTEGER NOT NULL,
                created_at_unix INTEGER NOT NULL
            );",
        )
        .execute(&pool)
        .await?;
        Ok(Self { pool })
    }
}

fn user_from_row(row: &SqliteRow) -> Result<User> {
    Ok(User {
        id: row.try_get("id")?,
        tenant_id: row.try_get("tenant_id")?,
        username: row.try_get("username")?,
        role: UserRole::parse(row.try_get("role")?).ok_or(StorageError::InvalidData("role"))?,
        created_at_unix: row.try_get("created_at_unix")?,
    })
}

fn device_from_row(row: SqliteRow) -> Result<DeviceRecord> {
    Ok(DeviceRecord {
        id: row.try_get("id")?,
        tenant_id: row.try_get("tenant_id")?,
        owner_user_id: row.try_get("owner_user_id")?,
        display_name: row.try_get("display_name")?,
        platform: DevicePlatform::parse(row.try_get("platform")?)
            .ok_or(StorageError::InvalidData("platform"))?,
        public_key_ed25519: row.try_get("public_key_ed25519")?,
        last_observed_addr: row.try_get("last_observed_addr")?,
        last_seen_unix: row.try_get("last_seen_unix")?,
        created_at_unix: row.try_get("created_at_unix")?,
    })
}

#[async_trait]
impl ServerStorage for SqliteStorage {
    async fn ensure_default_tenant(&self) -> Result<()> {
        sqlx::query("INSERT INTO tenants (id, name, created_at_unix) VALUES ('default', 'Default', ?) ON CONFLICT(id) DO NOTHING")
            .bind(crate::unix_now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn create_user(&self, user: &User, password_hash: &str) -> Result<()> {
        sqlx::query("INSERT INTO users (id, tenant_id, username, password_hash, role, created_at_unix) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&user.id)
            .bind(&user.tenant_id)
            .bind(&user.username)
            .bind(password_hash)
            .bind(user.role.as_str())
            .bind(user.created_at_unix)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn get_user(&self, user_id: &str) -> Result<Option<User>> {
        sqlx::query("SELECT id, tenant_id, username, role, created_at_unix FROM users WHERE id = ?")
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?
            .as_ref()
            .map(user_from_row)
            .transpose()
    }

    async fn get_user_credentials(
        &self,
        tenant_id: &str,
        username: &str,
    ) -> Result<Option<(User, String)>> {
        sqlx::query(
            "SELECT id, tenant_id, username, role, created_at_unix, password_hash
             FROM users WHERE tenant_id = ? AND username = ?",
        )
        .bind(tenant_id)
        .bind(username)
        .fetch_optional(&self.pool)
        .await?
        .map(|row| Ok((user_from_row(&row)?, row.try_get("password_hash")?)))
        .transpose()
    }

    async fn register_device(&self, device: &DeviceRecord) -> Result<()> {
        let inserted = sqlx::query(
            "INSERT INTO devices (id, tenant_id, owner_user_id, display_name, platform, public_key_ed25519, last_observed_addr, last_seen_unix, created_at_unix)
             SELECT ?, u.tenant_id, u.id, ?, ?, ?, ?, ?, ? FROM users u WHERE u.id = ? AND u.tenant_id = ?",
        )
        .bind(&device.id)
        .bind(&device.display_name)
        .bind(device.platform.as_str())
        .bind(device.public_key_ed25519.to_ascii_lowercase())
        .bind(&device.last_observed_addr)
        .bind(device.last_seen_unix)
        .bind(device.created_at_unix)
        .bind(&device.owner_user_id)
        .bind(&device.tenant_id)
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(StorageError::InvalidRelationship);
        }
        Ok(())
    }

    async fn get_device(&self, device_id: &str) -> Result<Option<DeviceRecord>> {
        sqlx::query("SELECT * FROM devices WHERE id = ?")
            .bind(device_id)
            .fetch_optional(&self.pool)
            .await?
            .map(device_from_row)
            .transpose()
    }

    async fn list_accessible_devices(&self, user_id: &str) -> Result<Vec<DeviceRecord>> {
        sqlx::query(
            "SELECT d.* FROM users u JOIN devices d ON d.tenant_id = u.tenant_id
             LEFT JOIN device_shares s ON s.device_id = d.id AND s.grantee_user_id = u.id
                AND s.owner_user_id = d.owner_user_id AND (s.expires_at_unix IS NULL OR s.expires_at_unix > ?)
             WHERE u.id = ? AND (d.owner_user_id = u.id OR s.id IS NOT NULL) ORDER BY d.id",
        )
        .bind(crate::unix_now())
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(device_from_row)
        .collect()
    }

    async fn create_or_update_share(&self, share: &DeviceShare) -> Result<DeviceShare> {
        let row = sqlx::query(
            "INSERT INTO device_shares (id, device_id, owner_user_id, grantee_user_id, permission, max_relay_bitrate_kbps, expires_at_unix, created_at_unix)
             SELECT ?, d.id, d.owner_user_id, g.id, ?, ?, ?, ?
             FROM devices d JOIN users g ON g.tenant_id = d.tenant_id
             WHERE d.id = ? AND d.owner_user_id = ? AND g.id = ? AND g.id <> d.owner_user_id
             ON CONFLICT(device_id, grantee_user_id) DO UPDATE SET
                permission = excluded.permission, max_relay_bitrate_kbps = excluded.max_relay_bitrate_kbps,
                expires_at_unix = excluded.expires_at_unix
             RETURNING id, created_at_unix",
        )
        .bind(&share.id)
        .bind(share.permission.as_str())
        .bind(share.max_relay_bitrate_kbps)
        .bind(share.expires_at_unix)
        .bind(share.created_at_unix)
        .bind(&share.device_id)
        .bind(&share.owner_user_id)
        .bind(&share.grantee_user_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StorageError::InvalidRelationship)?;
        Ok(DeviceShare {
            id: row.try_get("id")?,
            created_at_unix: row.try_get("created_at_unix")?,
            ..share.clone()
        })
    }

    async fn revoke_share(
        &self,
        owner_user_id: &str,
        device_id: &str,
        grantee_user_id: &str,
    ) -> Result<bool> {
        let deleted = sqlx::query(
            "DELETE FROM device_shares WHERE device_id = ? AND grantee_user_id = ? AND owner_user_id = ?
             AND EXISTS (SELECT 1 FROM devices d WHERE d.id = device_id AND d.owner_user_id = ?)",
        )
        .bind(device_id)
        .bind(grantee_user_id)
        .bind(owner_user_id)
        .bind(owner_user_id)
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected() != 0)
    }

    async fn check_device_access(
        &self,
        requesting_user_id: &str,
        device_id: &str,
        now_unix: i64,
    ) -> Result<AccessDecision> {
        let row = sqlx::query(
            "SELECT d.owner_user_id = u.id AS is_owner, s.permission,
                CASE WHEN d.owner_user_id = u.id THEN t.max_relay_bitrate_kbps
                     ELSE COALESCE(s.max_relay_bitrate_kbps, t.max_relay_bitrate_kbps) END AS cap
             FROM devices d JOIN tenants t ON t.id = d.tenant_id JOIN users u ON u.tenant_id = d.tenant_id
             LEFT JOIN device_shares s ON s.device_id = d.id AND s.grantee_user_id = u.id
                AND s.owner_user_id = d.owner_user_id AND (s.expires_at_unix IS NULL OR s.expires_at_unix > ?)
             WHERE d.id = ? AND u.id = ? AND (d.owner_user_id = u.id OR s.id IS NOT NULL)",
        )
        .bind(now_unix)
        .bind(device_id)
        .bind(requesting_user_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(AccessDecision {
                allowed: false,
                effective_permission: None,
                effective_max_relay_bitrate_kbps: 0,
                is_owner: false,
            });
        };
        let is_owner: bool = row.try_get("is_owner")?;
        let permission = if is_owner {
            SharePermission::Admin
        } else {
            SharePermission::parse(row.try_get("permission")?)
                .ok_or(StorageError::InvalidData("permission"))?
        };
        Ok(AccessDecision {
            allowed: true,
            effective_permission: Some(permission),
            effective_max_relay_bitrate_kbps: row.try_get("cap")?,
            is_owner,
        })
    }

    async fn create_refresh_session(
        &self,
        token_hash_hex: &str,
        user_id: &str,
        tenant_id: &str,
        expires_at_unix: i64,
    ) -> Result<()> {
        let now = crate::unix_now();
        // Prune expired abandoned sessions so SQLite table stays bounded.
        let _ = sqlx::query("DELETE FROM user_sessions WHERE expires_at_unix <= ?")
            .bind(now)
            .execute(&self.pool)
            .await;
        sqlx::query(
            "INSERT INTO user_sessions (token_hash_hex, user_id, tenant_id, expires_at_unix, created_at_unix)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(token_hash_hex)
        .bind(user_id)
        .bind(tenant_id)
        .bind(expires_at_unix)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn consume_refresh_session(
        &self,
        token_hash_hex: &str,
        now_unix: i64,
    ) -> Result<Option<User>> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT u.id, u.tenant_id, u.username, u.role, u.created_at_unix
             FROM user_sessions s
             JOIN users u ON u.id = s.user_id AND u.tenant_id = s.tenant_id
             WHERE s.token_hash_hex = ? AND s.expires_at_unix > ?",
        )
        .bind(token_hash_hex)
        .bind(now_unix)
        .fetch_optional(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM user_sessions WHERE token_hash_hex = ?")
            .bind(token_hash_hex)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        row.as_ref().map(user_from_row).transpose()
    }

    async fn revoke_refresh_session(&self, token_hash_hex: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM user_sessions WHERE token_hash_hex = ?")
            .bind(token_hash_hex)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_address_book_entry(&self, entry: &AddressBookEntry) -> Result<AddressBookEntry> {
        let tags_json = serde_json::to_string(&entry.tags)
            .map_err(|_| StorageError::InvalidData("address_book.tags"))?;
        let now = crate::unix_now();
        let res = sqlx::query(
            "INSERT INTO address_book_entries
                (user_id, device_id, alias, group_name, tags_json, notes, favorite, updated_at_unix)
             SELECT u.id, d.id, ?, ?, ?, ?, ?, ?
             FROM users u JOIN devices d ON d.id = ? AND d.tenant_id = u.tenant_id
             WHERE u.id = ?
             ON CONFLICT(user_id, device_id) DO UPDATE SET
                alias = excluded.alias,
                group_name = excluded.group_name,
                tags_json = excluded.tags_json,
                notes = excluded.notes,
                favorite = excluded.favorite,
                updated_at_unix = excluded.updated_at_unix",
        )
        .bind(&entry.alias)
        .bind(&entry.group_name)
        .bind(&tags_json)
        .bind(&entry.notes)
        .bind(if entry.favorite { 1i64 } else { 0i64 })
        .bind(now)
        .bind(&entry.device_id)
        .bind(&entry.user_id)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StorageError::InvalidRelationship);
        }
        Ok(AddressBookEntry {
            updated_at_unix: now,
            ..entry.clone()
        })
    }

    async fn list_address_book(&self, user_id: &str) -> Result<Vec<AddressBookEntry>> {
        let rows = sqlx::query(
            "SELECT user_id, device_id, alias, group_name, tags_json, notes, favorite, updated_at_unix
             FROM address_book_entries
             WHERE user_id = ?
             ORDER BY favorite DESC, group_name ASC, device_id ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let tags_json: String = row.try_get("tags_json")?;
            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            let fav: i64 = row.try_get("favorite")?;
            out.push(AddressBookEntry {
                user_id: row.try_get("user_id")?,
                device_id: row.try_get("device_id")?,
                alias: row.try_get("alias")?,
                group_name: row.try_get("group_name")?,
                tags,
                notes: row.try_get("notes")?,
                favorite: fav != 0,
                updated_at_unix: row.try_get("updated_at_unix")?,
            });
        }
        Ok(out)
    }

    async fn delete_address_book_entry(&self, user_id: &str, device_id: &str) -> Result<bool> {
        let res = sqlx::query(
            "DELETE FROM address_book_entries WHERE user_id = ? AND device_id = ?",
        )
        .bind(user_id)
        .bind(device_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_totp_secret(&self, user_id: &str, secret_base32: &str) -> Result<TotpRecord> {
        let now = crate::unix_now();
        sqlx::query(
            "INSERT INTO user_totp_secrets (user_id, secret_base32, enabled, created_at_unix, updated_at_unix)
             VALUES (?, ?, 0, ?, ?)
             ON CONFLICT(user_id) DO UPDATE SET
                secret_base32 = excluded.secret_base32,
                enabled = 0,
                updated_at_unix = excluded.updated_at_unix",
        )
        .bind(user_id)
        .bind(secret_base32)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(TotpRecord {
            user_id: user_id.to_owned(),
            secret_base32: secret_base32.to_owned(),
            enabled: false,
            created_at_unix: now,
            updated_at_unix: now,
        })
    }

    async fn get_totp_secret(&self, user_id: &str) -> Result<Option<TotpRecord>> {
        let row = sqlx::query(
            "SELECT user_id, secret_base32, enabled, created_at_unix, updated_at_unix
             FROM user_totp_secrets WHERE user_id = ?",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|r| {
            let enabled: i64 = r.try_get("enabled")?;
            Ok(TotpRecord {
                user_id: r.try_get("user_id")?,
                secret_base32: r.try_get("secret_base32")?,
                enabled: enabled != 0,
                created_at_unix: r.try_get("created_at_unix")?,
                updated_at_unix: r.try_get("updated_at_unix")?,
            })
        })
        .transpose()
    }

    async fn set_totp_enabled(&self, user_id: &str, enabled: bool) -> Result<bool> {
        let res = sqlx::query(
            "UPDATE user_totp_secrets SET enabled = ?, updated_at_unix = ? WHERE user_id = ?",
        )
        .bind(if enabled { 1i64 } else { 0i64 })
        .bind(crate::unix_now())
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete_totp_secret(&self, user_id: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM user_totp_secrets WHERE user_id = ?")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn revoke_device(&self, owner_user_id: Option<&str>, device_id: &str) -> Result<bool> {
        let res = if let Some(owner) = owner_user_id {
            sqlx::query("DELETE FROM devices WHERE id = ? AND owner_user_id = ?")
                .bind(device_id)
                .bind(owner)
                .execute(&self.pool)
                .await?
        } else {
            sqlx::query("DELETE FROM devices WHERE id = ?")
                .bind(device_id)
                .execute(&self.pool)
                .await?
        };
        Ok(res.rows_affected() > 0)
    }

    async fn append_audit_log(&self, entry: &AuditLogEntry) -> Result<()> {
        sqlx::query(
            "INSERT INTO security_audit_logs (id, actor_user_id, action, target_id, detail, created_at_unix)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&entry.id)
        .bind(&entry.actor_user_id)
        .bind(&entry.action)
        .bind(&entry.target_id)
        .bind(&entry.detail)
        .bind(entry.created_at_unix)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn list_audit_logs(&self, actor_user_id: &str, limit: u32) -> Result<Vec<AuditLogEntry>> {
        let rows = sqlx::query(
            "SELECT id, actor_user_id, action, target_id, detail, created_at_unix
             FROM security_audit_logs
             WHERE actor_user_id = ?
             ORDER BY created_at_unix DESC
             LIMIT ?",
        )
        .bind(actor_user_id)
        .bind(i64::from(limit.clamp(1, 200)))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(AuditLogEntry {
                    id: r.try_get("id")?,
                    actor_user_id: r.try_get("actor_user_id")?,
                    action: r.try_get("action")?,
                    target_id: r.try_get("target_id")?,
                    detail: r.try_get("detail")?,
                    created_at_unix: r.try_get("created_at_unix")?,
                })
            })
            .collect()
    }

    async fn admin_overview(&self) -> Result<AdminOverviewData> {
        let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&self.pool)
            .await?;
        let devices = sqlx::query("SELECT * FROM devices ORDER BY last_seen_unix DESC, id ASC")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(device_from_row)
            .collect::<Result<Vec<_>>>()?;
        let share_rows = sqlx::query(
            "SELECT id, device_id, owner_user_id, grantee_user_id, permission, max_relay_bitrate_kbps, expires_at_unix, created_at_unix
             FROM device_shares ORDER BY created_at_unix DESC LIMIT 200",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut shares = Vec::with_capacity(share_rows.len());
        for r in share_rows {
            let perm_str: String = r.try_get("permission")?;
            let permission = SharePermission::parse(&perm_str)
                .ok_or(StorageError::InvalidData("permission"))?;
            let max_kbps: Option<i64> = r.try_get("max_relay_bitrate_kbps")?;
            shares.push(DeviceShare {
                id: r.try_get("id")?,
                device_id: r.try_get("device_id")?,
                owner_user_id: r.try_get("owner_user_id")?,
                grantee_user_id: r.try_get("grantee_user_id")?,
                permission,
                max_relay_bitrate_kbps: max_kbps.map(|v| v.max(0) as u32),
                expires_at_unix: r.try_get("expires_at_unix")?,
                created_at_unix: r.try_get("created_at_unix")?,
            });
        }
        let audit_rows = sqlx::query(
            "SELECT id, actor_user_id, action, target_id, detail, created_at_unix
             FROM security_audit_logs ORDER BY created_at_unix DESC LIMIT 50",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut recent_audits = Vec::with_capacity(audit_rows.len());
        for r in audit_rows {
            recent_audits.push(AuditLogEntry {
                id: r.try_get("id")?,
                actor_user_id: r.try_get("actor_user_id")?,
                action: r.try_get("action")?,
                target_id: r.try_get("target_id")?,
                detail: r.try_get("detail")?,
                created_at_unix: r.try_get("created_at_unix")?,
            });
        }
        Ok(AdminOverviewData {
            user_count: user_count.max(0) as u64,
            devices,
            shares,
            recent_audits,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: &str, tenant_id: &str) -> User {
        User {
            id: id.into(),
            tenant_id: tenant_id.into(),
            username: id.into(),
            role: UserRole::Member,
            created_at_unix: 1,
        }
    }

    fn host() -> DeviceRecord {
        DeviceRecord {
            id: "host".into(),
            tenant_id: "default".into(),
            owner_user_id: "owner".into(),
            display_name: "Host".into(),
            platform: DevicePlatform::Linux,
            public_key_ed25519: "ab".repeat(32),
            last_observed_addr: None,
            last_seen_unix: 0,
            created_at_unix: 1,
        }
    }

    fn share(expires_at_unix: Option<i64>) -> DeviceShare {
        DeviceShare {
            id: "share".into(),
            device_id: "host".into(),
            owner_user_id: "owner".into(),
            grantee_user_id: "friend".into(),
            permission: SharePermission::ViewOnly,
            max_relay_bitrate_kbps: Some(4_000),
            expires_at_unix,
            created_at_unix: 1,
        }
    }

    #[tokio::test]
    async fn persists_users_devices_and_shares_after_file_reopen() {
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let path = std::env::temp_dir().join(format!(
            "kfrs-sqlite-test-{}-{:?}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        let directory = Cleanup(path);
        let url = format!("sqlite://{}", directory.0.join("test.db").display());
        let store = SqliteStorage::connect(&url).await.unwrap();
        store.ensure_default_tenant().await.unwrap();
        let owner = user("owner", "default");
        store
            .create_user(&owner, "test-password-hash")
            .await
            .unwrap();
        store
            .create_user(&user("friend", "default"), "unused-hash")
            .await
            .unwrap();
        store.register_device(&host()).await.unwrap();
        store.create_or_update_share(&share(None)).await.unwrap();
        store.pool.close().await;
        drop(store);

        let store = SqliteStorage::connect(&url).await.unwrap();
        store.ensure_default_tenant().await.unwrap();
        assert_eq!(store.get_user("owner").await.unwrap(), Some(owner));
        assert_eq!(store.get_device("host").await.unwrap(), Some(host()));
        assert_eq!(
            store.list_accessible_devices("friend").await.unwrap(),
            vec![host()]
        );
        assert_eq!(
            store
                .check_device_access("friend", "host", crate::unix_now())
                .await
                .unwrap()
                .effective_max_relay_bitrate_kbps,
            4_000
        );
        store.pool.close().await;
    }

    #[tokio::test]
    async fn enforces_tenant_ownership_friend_expiry_and_revocation() {
        let store = SqliteStorage::connect("sqlite::memory:").await.unwrap();
        store.ensure_default_tenant().await.unwrap();
        sqlx::query("INSERT INTO tenants(id, name, created_at_unix) VALUES ('other', 'Other', 1)")
            .execute(&store.pool)
            .await
            .unwrap();
        for account in [
            user("owner", "default"),
            user("friend", "default"),
            user("stranger", "default"),
            user("external", "other"),
        ] {
            store.create_user(&account, "unused").await.unwrap();
        }
        assert!(matches!(
            store
                .register_device(&DeviceRecord {
                    tenant_id: "other".into(),
                    ..host()
                })
                .await,
            Err(StorageError::InvalidRelationship)
        ));
        store.register_device(&host()).await.unwrap();
        let now = crate::unix_now();
        let grant = share(Some(now + 60));
        for invalid in [
            DeviceShare {
                grantee_user_id: "external".into(),
                ..grant.clone()
            },
            DeviceShare {
                owner_user_id: "stranger".into(),
                ..grant.clone()
            },
        ] {
            assert!(matches!(
                store.create_or_update_share(&invalid).await,
                Err(StorageError::InvalidRelationship)
            ));
        }
        store.create_or_update_share(&grant).await.unwrap();
        assert_eq!(
            store
                .check_device_access("owner", "host", now)
                .await
                .unwrap(),
            AccessDecision {
                allowed: true,
                effective_permission: Some(SharePermission::Admin),
                effective_max_relay_bitrate_kbps: 20_000,
                is_owner: true
            }
        );
        assert_eq!(
            store
                .check_device_access("friend", "host", now)
                .await
                .unwrap(),
            AccessDecision {
                allowed: true,
                effective_permission: Some(SharePermission::ViewOnly),
                effective_max_relay_bitrate_kbps: 4_000,
                is_owner: false
            }
        );
        for (requester, time) in [
            ("friend", now + 60),
            ("stranger", now),
            ("external", now),
            ("missing", now),
        ] {
            assert!(
                !store
                    .check_device_access(requester, "host", time)
                    .await
                    .unwrap()
                    .allowed
            );
        }
        assert_eq!(
            store.list_accessible_devices("owner").await.unwrap(),
            vec![host()]
        );
        assert_eq!(
            store.list_accessible_devices("friend").await.unwrap(),
            vec![host()]
        );
        assert!(
            store
                .list_accessible_devices("external")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            !store
                .revoke_share("stranger", "host", "friend")
                .await
                .unwrap()
        );
        let updated = store
            .create_or_update_share(&DeviceShare {
                id: "new-id".into(),
                created_at_unix: now,
                max_relay_bitrate_kbps: None,
                expires_at_unix: Some(now),
                ..grant.clone()
            })
            .await
            .unwrap();
        assert_eq!(updated.id, grant.id);
        assert_eq!(updated.created_at_unix, grant.created_at_unix);
        assert_eq!(
            store
                .check_device_access("friend", "host", now - 1)
                .await
                .unwrap()
                .effective_max_relay_bitrate_kbps,
            20_000
        );
        assert!(
            store
                .list_accessible_devices("friend")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(store.revoke_share("owner", "host", "friend").await.unwrap());
        assert!(
            !store
                .check_device_access("friend", "host", now - 1)
                .await
                .unwrap()
                .allowed
        );
    }
}
