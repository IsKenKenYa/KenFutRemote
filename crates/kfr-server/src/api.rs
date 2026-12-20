use std::{path::Path, sync::Arc};

mod trust;

use axum::{
    Json, Router,
    extract::FromRequestParts,
    http::{HeaderMap, StatusCode, header, request::Parts},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use tower_http::services::{ServeDir, ServeFile};

use crate::{
    State, VERSION, admin,
    auth::{
        TOTP_ISSUER, Totp, build_otpauth_uri, generate_totp_secret, hash_password, totp_step,
        verify_password, verify_totp_code,
    },
    compat,
    identity::{random_token, token_hash},
    mesh, relay_ws,
    rendezvous::OnlineKind,
    signal_ws,
    storage::{self, USER_SELECT_COLUMNS, User, now, valid_password, valid_peer_id, valid_username},
};

const SESSION_TTL: i64 = 24 * 60 * 60;
const INDEX: &str = include_str!("admin.html");
const DEFAULT_WEB_ADMIN_DIR: &str = "web-admin/dist";

pub(crate) type ApiResult<T> = Result<T, ApiError>;

#[derive(Debug)]
pub(crate) struct ApiError(StatusCode, &'static str);

impl ApiError {
    pub(crate) fn message(&self) -> &'static str {
        self.1
    }

    pub fn bad(message: &'static str) -> Self {
        Self(StatusCode::BAD_REQUEST, message)
    }
    pub fn unauthorized() -> Self {
        Self(
            StatusCode::UNAUTHORIZED,
            "Authentication required or credentials invalid",
        )
    }
    pub fn forbidden(message: &'static str) -> Self {
        Self(StatusCode::FORBIDDEN, message)
    }
    pub fn missing(message: &'static str) -> Self {
        Self(StatusCode::NOT_FOUND, message)
    }
    pub fn conflict(message: &'static str) -> Self {
        Self(StatusCode::CONFLICT, message)
    }
    pub fn unavailable(message: &'static str) -> Self {
        Self(StatusCode::SERVICE_UNAVAILABLE, message)
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!(%error, "HTTP operation failed");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "Server operation failed")
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        if error
            .as_database_error()
            .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
        {
            return Self::conflict("Record already exists");
        }
        anyhow::Error::from(error).into()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

pub(crate) fn router(state: Arc<State>, path: Option<&Path>) -> Router {
    let dist = path.unwrap_or_else(|| {
        [
            DEFAULT_WEB_ADMIN_DIR,
            "/opt/kfrs/web-admin/dist",
            "/usr/share/kfrs/web-admin/dist",
        ]
        .into_iter()
        .map(Path::new)
        .find(|path| path.join("index.html").is_file())
        .unwrap_or_else(|| Path::new(DEFAULT_WEB_ADMIN_DIR))
    });
    let router = Router::new()
        .route(
            "/healthz",
            get(|| async { Json(json!({"status": "ok", "version": VERSION})) }),
        )
        .route("/api/v1/bootstrap", get(bootstrap))
        .route(signal_ws::PATH, get(signal_ws::upgrade))
        .route(relay_ws::PATH, get(relay_ws::upgrade))
        .route("/api/v1/mesh/config", get(mesh::config))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/auth/totp/setup", post(totp_setup))
        .route("/api/v1/auth/totp/enable", post(totp_enable))
        .route("/api/v1/auth/totp/disable", post(totp_disable))
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/devices", get(devices))
        .route("/api/v1/devices/heartbeat", post(heartbeat))
        .route("/api/v1/sessions/trust-ticket", post(trust::trust_ticket))
        .nest("/api/v1/admin", admin::router())
        .nest("/api", compat::router());
    let index = dist.join("index.html");
    let router = if index.is_file() {
        router
            .route_service("/admin", ServeFile::new(&index))
            .nest_service(
                "/admin/",
                ServeDir::new(dist).fallback(ServeFile::new(&index)),
            )
            .nest_service("/assets", ServeDir::new(dist.join("assets")))
    } else {
        router
            .route("/admin", get(|| async { Html(INDEX) }))
            .route("/admin/", get(|| async { Html(INDEX) }))
    };
    router.with_state(state)
}

pub(crate) struct Authenticated {
    pub user: User,
    hash: Vec<u8>,
}

impl FromRequestParts<Arc<State>> for Authenticated {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<State>) -> ApiResult<Self> {
        let hash = bearer_hash(&parts.headers)?;
        let user = session_user(state, &hash)
            .await?
            .ok_or_else(ApiError::unauthorized)?;
        Ok(Self { user, hash })
    }
}

pub(crate) fn bearer_hash(headers: &HeaderMap) -> ApiResult<Vec<u8>> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, token)| {
            scheme.eq_ignore_ascii_case("bearer") && (20..=512).contains(&token.len())
        })
        .ok_or_else(ApiError::unauthorized)?
        .1;
    Ok(token_hash(token))
}

pub(crate) async fn session_user(state: &State, hash: &[u8]) -> ApiResult<Option<User>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {USER_SELECT_COLUMNS} FROM users WHERE disabled = 0 AND id IN
         (SELECT user_id FROM sessions WHERE token_hash = ? AND expires_at > ?)"
    ))
    .bind(hash)
    .bind(now())
    .fetch_optional(&state.db)
    .await?)
}

async fn bootstrap(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
) -> ApiResult<Json<Value>> {
    let info = &state.info;
    let settings = storage::settings(&state.db).await?;
    Ok(Json(json!({
        "api_url": info.api_url, "id_server": info.id_server, "relay_server": info.relay_server,
        "public_key": info.public_key, "stun_addr": info.stun_addr, "derp_ws_url": info.derp_ws_url,
        "signal_ws_url": info.signal_ws_url, "udp_relay_addr": info.udp_relay_addr,
        "access_code": info.access_code,
        "allow_register": settings.allow_register, "server_version": VERSION
    })))
}

#[derive(Deserialize)]
pub(crate) struct Credentials {
    username: String,
    password: String,
    #[serde(alias = "tfaCode")]
    totp_code: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Login {
    pub token: Option<String>,
    pub user: User,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub totp_required: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub requires_totp: bool,
}

async fn login(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
    Json(credentials): Json<Credentials>,
) -> ApiResult<Json<Login>> {
    authenticate(&state, credentials).await.map(Json)
}

async fn me(auth: Authenticated) -> Json<User> {
    Json(auth.user)
}

#[derive(Serialize)]
struct TotpSetupResponse {
    secret: String,
    otpauth_uri: String,
    issuer: &'static str,
    account: String,
}

async fn totp_setup(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
    auth: Authenticated,
) -> ApiResult<Json<TotpSetupResponse>> {
    let secret = generate_totp_secret()?;
    let otpauth_uri = build_otpauth_uri(TOTP_ISSUER, &auth.user.username, &secret)?;
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let affected = sqlx::query(
        "INSERT INTO user_totp_secrets(user_id, secret_base32, enabled, last_used_step)
         VALUES (?, ?, 0, NULL)
         ON CONFLICT(user_id) DO UPDATE SET
             secret_base32 = excluded.secret_base32,
             enabled = 0,
             last_used_step = NULL
         WHERE user_totp_secrets.enabled = 0",
    )
    .bind(&auth.user.id)
    .bind(&secret)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if affected != 1 {
        return Err(ApiError::conflict(
            "Two-factor authentication is already enabled",
        ));
    }
    tx.commit().await?;
    Ok(Json(TotpSetupResponse {
        secret,
        otpauth_uri,
        issuer: TOTP_ISSUER,
        account: auth.user.username,
    }))
}

#[derive(Deserialize)]
struct TotpEnableRequest {
    #[serde(alias = "totp_code", alias = "tfaCode")]
    code: String,
}

async fn totp_enable(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
    auth: Authenticated,
    Json(req): Json<TotpEnableRequest>,
) -> ApiResult<Json<Value>> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let row: Option<(String, bool)> =
        sqlx::query_as("SELECT secret_base32, enabled FROM user_totp_secrets WHERE user_id = ?")
            .bind(&auth.user.id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((secret, enabled)) = row else {
        return Err(ApiError::bad("Start two-factor setup first"));
    };
    if enabled {
        return Err(ApiError::conflict(
            "Two-factor authentication is already enabled",
        ));
    }
    let Some(step) = verify_totp_code(&secret, req.code.trim(), now())? else {
        return Err(ApiError::bad("Invalid two-factor verification code"));
    };
    let updated = sqlx::query(
        "UPDATE user_totp_secrets SET enabled = 1, last_used_step = ?
         WHERE user_id = ? AND enabled = 0",
    )
    .bind(step)
    .bind(&auth.user.id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if updated != 1 {
        return Err(ApiError::conflict(
            "Two-factor authentication is already enabled",
        ));
    }
    storage::audit(&mut tx, &auth.user.id, "auth.totp.enable", &auth.user.id).await?;
    tx.commit().await?;
    Ok(Json(json!({"totp_enabled": true})))
}

#[derive(Deserialize)]
struct TotpDisableRequest {
    password: Option<String>,
    #[serde(alias = "totp_code", alias = "tfaCode")]
    code: Option<String>,
}

async fn totp_disable(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
    auth: Authenticated,
    Json(req): Json<TotpDisableRequest>,
) -> ApiResult<Json<Value>> {
    let password = req.password.filter(|value| !value.is_empty());
    let code = req
        .code
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if password.is_none() && code.is_none() {
        return Err(ApiError::bad(
            "Provide current password or two-factor code",
        ));
    }
    let row: Option<(String, bool, Option<i64>)> = sqlx::query_as(
        "SELECT secret_base32, enabled, last_used_step FROM user_totp_secrets WHERE user_id = ?",
    )
    .bind(&auth.user.id)
    .fetch_optional(&state.db)
    .await?;
    let Some((secret, true, last_used_step)) = row else {
        return Err(ApiError::conflict(
            "Two-factor authentication is not enabled",
        ));
    };
    if let Some(password) = password {
        if !valid_password(&password) {
            return Err(ApiError::bad("Invalid password or two-factor code"));
        }
        let hash: Option<String> =
            sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ? AND disabled = 0")
                .bind(&auth.user.id)
                .fetch_optional(&state.db)
                .await?;
        let Some(hash) = hash else {
            return Err(ApiError::unauthorized());
        };
        if !verify_password(password, hash).await? {
            return Err(ApiError::bad("Invalid password or two-factor code"));
        }
    }
    if let Some(code) = code {
        let Some(step) = verify_totp_code(&secret, &code, now())? else {
            return Err(ApiError::bad("Invalid password or two-factor code"));
        };
        if last_used_step.is_some_and(|last| last >= step) {
            return Err(ApiError::bad("Invalid password or two-factor code"));
        }
    }
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let removed = sqlx::query("DELETE FROM user_totp_secrets WHERE user_id = ? AND enabled = 1")
        .bind(&auth.user.id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if removed != 1 {
        return Err(ApiError::conflict(
            "Two-factor authentication is not enabled",
        ));
    }
    storage::audit(&mut tx, &auth.user.id, "auth.totp.disable", &auth.user.id).await?;
    tx.commit().await?;
    Ok(Json(json!({"totp_enabled": false})))
}

pub(crate) async fn authenticate(state: &State, credentials: Credentials) -> ApiResult<Login> {
    if !valid_username(&credentials.username) || !valid_password(&credentials.password) {
        return Err(ApiError::unauthorized());
    }
    #[derive(FromRow)]
    struct Account {
        #[sqlx(flatten)]
        user: User,
        password_hash: String,
    }
    let account: Option<Account> = sqlx::query_as(&format!(
        "SELECT {USER_SELECT_COLUMNS}, password_hash FROM users WHERE username = ? AND disabled = 0"
    ))
    .bind(&credentials.username)
    .fetch_optional(&state.db)
    .await?;
    let Some(Account {
        user,
        password_hash,
    }) = account
    else {
        return Err(ApiError::unauthorized());
    };
    if !verify_password(credentials.password, password_hash.clone()).await? {
        return Err(ApiError::unauthorized());
    }
    let step = match totp_step(&state.db, &user.id, credentials.totp_code.as_deref()).await? {
        Totp::Required => {
            return Ok(Login {
                token: None,
                user,
                totp_required: true,
                requires_totp: true,
            });
        }
        Totp::Invalid => return Err(ApiError::unauthorized()),
        Totp::Disabled => None,
        Totp::Verified(step) => Some(step),
    };
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(step) = step {
        let accepted = sqlx::query(
            "UPDATE user_totp_secrets SET last_used_step = ? WHERE user_id = ? AND enabled = 1
             AND (last_used_step IS NULL OR last_used_step < ?)",
        )
        .bind(step)
        .bind(&user.id)
        .bind(step)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if accepted != 1 {
            return Err(ApiError::unauthorized());
        }
    }
    let token = random_token(32)?;
    let created = sqlx::query(
        "INSERT INTO sessions(token_hash, user_id, expires_at)
         SELECT ?, id, ? FROM users WHERE id = ? AND disabled = 0 AND password_hash = ?",
    )
    .bind(token_hash(&token))
    .bind(now() + SESSION_TTL)
    .bind(&user.id)
    .bind(password_hash)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if created != 1 {
        return Err(ApiError::unauthorized());
    }
    sqlx::query("DELETE FROM sessions WHERE expires_at <= ?")
        .bind(now())
        .execute(&mut *tx)
        .await?;
    storage::audit(&mut tx, &user.id, "auth.login", &user.id).await?;
    tx.commit().await?;
    Ok(Login {
        token: Some(token),
        user,
        totp_required: false,
        requires_totp: false,
    })
}

#[derive(Deserialize)]
struct Registration {
    username: String,
    password: String,
    invite_code: Option<String>,
}

async fn register(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
    Json(req): Json<Registration>,
) -> ApiResult<(StatusCode, Json<User>)> {
    validate_credentials(&req.username, &req.password)?;
    let allowed: bool = sqlx::query_scalar(
        "SELECT allow_register OR EXISTS (
            SELECT 1 FROM invites WHERE code = ? AND remaining_uses > 0 AND expires_at > ?
         ) FROM settings WHERE id = 1",
    )
    .bind(req.invite_code.as_deref())
    .bind(now())
    .fetch_one(&state.db)
    .await?;
    if !allowed {
        return Err(ApiError::forbidden("A valid invite code is required"));
    }
    let hash = hash_password(req.password).await?;
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let open: bool = sqlx::query_scalar("SELECT allow_register FROM settings WHERE id = 1")
        .fetch_one(&mut *tx)
        .await?;
    if !open {
        let code = req
            .invite_code
            .as_deref()
            .ok_or_else(|| ApiError::forbidden("A valid invite code is required"))?;
        let used = sqlx::query(
            "UPDATE invites SET remaining_uses = remaining_uses - 1 WHERE code = ? AND remaining_uses > 0 AND expires_at > ?"
        ).bind(code).bind(now()).execute(&mut *tx).await?.rows_affected();
        if used == 0 {
            return Err(ApiError::forbidden("A valid invite code is required"));
        }
    }
    let user = storage::insert_user(&mut tx, &req.username, &hash, "member").await?;
    storage::audit(&mut tx, &user.id, "auth.register", &user.id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(user)))
}

pub(crate) fn validate_credentials(username: &str, password: &str) -> ApiResult<()> {
    if !valid_username(username) || !valid_password(password) {
        return Err(ApiError::bad(
            "Provide a username up to 64 bytes and a password of 8–1024 bytes",
        ));
    }
    Ok(())
}

pub(crate) async fn logout(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
    auth: Authenticated,
) -> ApiResult<StatusCode> {
    let _write = state.peers.writes.lock().await;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
        .bind(&auth.hash)
        .execute(&mut *tx)
        .await?;
    storage::audit(&mut tx, &auth.user.id, "auth.logout", &auth.user.id).await?;
    tx.commit().await?;
    state.signal.revoke_token(&auth.hash);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct Heartbeat {
    #[serde(alias = "id")]
    pub peer_id: String,
    #[serde(default, alias = "hostname", alias = "display_name")]
    pub name: String,
    #[serde(default, alias = "os")]
    pub platform: String,
    pub uuid: Option<String>,
}

#[derive(FromRow, Serialize)]
pub(crate) struct Device {
    pub peer_id: String,
    pub user_id: String,
    pub name: String,
    pub platform: String,
    pub last_seen: i64,
    #[sqlx(skip)]
    pub online: bool,
    #[sqlx(skip)]
    pub rendezvous_online: bool,
    #[sqlx(skip)]
    pub connection_state: OnlineKind,
}

async fn heartbeat(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
    auth: Authenticated,
    Json(req): Json<Heartbeat>,
) -> ApiResult<Json<Device>> {
    save_heartbeat(&state, &auth, req).await.map(Json)
}

pub(crate) async fn save_heartbeat(
    state: &State,
    auth: &Authenticated,
    req: Heartbeat,
) -> ApiResult<Device> {
    let user_id = &auth.user.id;
    if !valid_peer_id(&req.peer_id) || req.name.len() > 256 || req.platform.len() > 128 {
        return Err(ApiError::bad("Invalid device ID, name or platform"));
    }
    let uuid = req
        .uuid
        .as_deref()
        .map(|uuid| {
            if uuid.len() > 172 {
                return Err(ApiError::bad("Invalid device UUID"));
            }
            STANDARD
                .decode(uuid)
                .ok()
                .filter(|bytes| (1..=128).contains(&bytes.len()))
                .ok_or_else(|| ApiError::bad("Invalid device UUID"))
        })
        .transpose()?;
    let _write = state.peers.writes.lock().await;
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let registered: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT uuid FROM rendezvous_keys WHERE peer_id = ?")
            .bind(&req.peer_id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(registered) = registered {
        let bound: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE peer_id = ? AND user_id = ? AND rendezvous_uuid = ?)"
        ).bind(&req.peer_id).bind(user_id).bind(&registered).fetch_one(&mut *tx).await?;
        if !bound && uuid.as_ref() != Some(&registered) {
            return Err(ApiError::conflict(
                "Supply the registered device UUID to link this peer",
            ));
        }
    }
    let mut device: Device = sqlx::query_as(
        "INSERT INTO devices(peer_id, user_id, name, platform, last_seen, rendezvous_uuid)
         SELECT ?, id, ?, ?, ?, ? FROM users WHERE id = ? AND disabled = 0
          AND EXISTS(SELECT 1 FROM sessions WHERE token_hash = ? AND user_id = users.id AND expires_at > ?)
         ON CONFLICT(peer_id) DO UPDATE SET
            last_seen = excluded.last_seen,
            name = coalesce(nullif(excluded.name, ''), devices.name),
            platform = coalesce(nullif(excluded.platform, ''), devices.platform),
            rendezvous_uuid = coalesce(devices.rendezvous_uuid, excluded.rendezvous_uuid)
         WHERE devices.user_id = excluded.user_id AND
             (excluded.rendezvous_uuid IS NULL OR devices.rendezvous_uuid IS NULL OR devices.rendezvous_uuid = excluded.rendezvous_uuid)
         RETURNING peer_id, user_id, name, platform, last_seen",
    )
    .bind(&req.peer_id)
    .bind(req.name)
    .bind(req.platform)
    .bind(now())
    .bind(uuid)
    .bind(user_id)
    .bind(&auth.hash)
    .bind(now())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::conflict("Device unavailable to this account"))?;
    tx.commit().await?;
    state.peers.heartbeat(&device.peer_id);
    device.online = true;
    device.rendezvous_online = state.peers.is_live(&device.peer_id);
    device.connection_state = if device.rendezvous_online {
        OnlineKind::Rendezvous
    } else {
        OnlineKind::Heartbeat
    };
    Ok(device)
}

async fn devices(
    axum::extract::State(state): axum::extract::State<Arc<State>>,
    auth: Authenticated,
) -> ApiResult<Json<Vec<Device>>> {
    let mut devices: Vec<Device> = sqlx::query_as(
        "SELECT peer_id, user_id, name, platform, last_seen FROM devices WHERE user_id = ? ORDER BY peer_id"
    ).bind(auth.user.id).fetch_all(&state.db).await?;
    let presence = state.peers.presence();
    for device in &mut devices {
        if let Some(state) = presence.get(&device.peer_id) {
            device.online = true;
            device.rendezvous_online = state.kind == OnlineKind::Rendezvous;
            device.connection_state = state.kind;
        } else {
            device.online = false;
            device.rendezvous_online = false;
            device.connection_state = OnlineKind::Offline;
        }
    }
    Ok(Json(devices))
}
