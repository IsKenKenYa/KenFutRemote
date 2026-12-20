use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sqlx::{
    FromRow, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode},
};

use crate::identity::{publish_once, random_token};

pub const DEFAULT_RELAY_MBPS: u64 = 200;
pub const MAX_RELAY_MBPS: u64 = 100_000;
pub const DEFAULT_INVITE_USES: u32 = 1;
pub const DEFAULT_INVITE_HOURS: u32 = 24;

pub async fn open(dir: &Path, create: bool) -> Result<SqlitePool> {
    let filename = dir.join("kfrs.sqlite3");
    if create {
        tokio::fs::create_dir_all(dir).await?;
        let path = filename.clone();
        tokio::task::spawn_blocking(move || publish_once(&path, b"")).await??;
    }
    let db = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(filename)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5)),
    )
    .await?;
    sqlx::migrate!("../../migrations").run(&db).await?;
    Ok(db)
}

#[derive(Clone, Debug, FromRow, Serialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub role: String,
    pub disabled: bool,
    pub created_at: i64,
    #[sqlx(default)]
    pub totp_enabled: bool,
}

pub const USER_COLUMNS: &str = "id, username, role, disabled, created_at";
pub const USER_SELECT_COLUMNS: &str = "id, username, role, disabled, created_at, EXISTS(SELECT 1 FROM user_totp_secrets WHERE user_id = users.id AND enabled = 1) AS totp_enabled";

pub async fn insert_user(
    tx: &mut SqliteConnection,
    username: &str,
    hash: &str,
    role: &str,
) -> Result<User, sqlx::Error> {
    let id = random_token(16).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    sqlx::query_as(&format!(
        "INSERT INTO users (id, username, password_hash, role, created_at) VALUES (?, ?, ?, ?, ?) RETURNING {USER_COLUMNS}"
    )).bind(id).bind(username).bind(hash).bind(role).bind(now()).fetch_one(tx).await
}

#[derive(FromRow, Serialize)]
pub struct Invite {
    pub code: String,
    pub remaining_uses: u32,
    pub expires_at: i64,
    #[serde(skip)]
    pub max_uses: Option<u32>,
    #[serde(skip)]
    pub note: Option<String>,
}

pub async fn create_invite(
    tx: &mut SqliteConnection,
    actor: &str,
    uses: u32,
    ttl_hours: u32,
    note: Option<String>,
) -> Result<Invite> {
    ensure!(
        uses > 0 && ttl_hours > 0,
        "uses and ttl_hours must both be positive"
    );
    let invite = Invite {
        code: random_token(24)?,
        remaining_uses: uses,
        expires_at: now() + i64::from(ttl_hours) * 3600,
        max_uses: Some(uses),
        note,
    };
    sqlx::query("INSERT INTO invites(code, remaining_uses, expires_at, max_uses, note) VALUES (?, ?, ?, ?, ?)")
        .bind(&invite.code)
        .bind(uses)
        .bind(invite.expires_at)
        .bind(invite.max_uses)
        .bind(&invite.note)
        .execute(&mut *tx)
        .await?;
    audit(tx, actor, "invite.create", "").await?;
    Ok(invite)
}

#[derive(Clone, Copy, Deserialize, FromRow, Serialize)]
pub struct Settings {
    pub allow_register: bool,
    pub relay_max_mbps_per_session: u32,
}

pub async fn settings(db: &SqlitePool) -> Result<Settings, sqlx::Error> {
    sqlx::query_as("SELECT allow_register, relay_max_mbps_per_session FROM settings WHERE id = 1")
        .fetch_one(db)
        .await
}

#[derive(FromRow, Serialize)]
pub struct Audit {
    pub id: i64,
    pub actor: String,
    pub actor_username: Option<String>,
    pub action: String,
    pub target: String,
    pub target_name: Option<String>,
    pub created_at: i64,
}

pub async fn audit(
    tx: &mut SqliteConnection,
    actor: &str,
    action: &str,
    target: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO audit_logs(actor, action, target, created_at) VALUES (?, ?, ?, ?)")
        .bind(actor)
        .bind(action)
        .bind(target)
        .bind(now())
        .execute(tx)
        .await?;
    Ok(())
}

pub fn record_audit(db: &SqlitePool, actor: String, action: &'static str, target: String) {
    let db = db.clone();
    tokio::spawn(async move {
        if let Err(error) = sqlx::query(
            "INSERT INTO audit_logs(actor, action, target, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(actor)
        .bind(action)
        .bind(target)
        .bind(now())
        .execute(&db)
        .await
        {
            tracing::trace!(%error, action, "background audit write failed");
        }
    });
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn valid_peer_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

pub fn valid_username(username: &str) -> bool {
    !username.is_empty()
        && username.len() <= 64
        && username.trim() == username
        && !username.chars().any(char::is_control)
}

pub fn valid_password(password: &str) -> bool {
    (8..=1024).contains(&password.len())
}
