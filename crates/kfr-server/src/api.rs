//! Operator JSON API and device signaling HTTP transport.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use kfr_protocol::{
    auth::{AccessDecision, DevicePlatform, DeviceRecord, DeviceShare, User, UserRole},
    signal::{DERP_WS_PATH, SIGNAL_WS_PATH, SignalMessage},
};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::{
    auth::{ARGON2ID_PREFIX, hash_password, is_argon2id_hash, verify_password},
    relay::{RelayNodeDescriptor, RelayRegistry},
    signal::{
        PresenceToken, RelayEndpointInfo, RelayTicketPairResponse, SignalError, SignalEvent,
        SignalService, decode_hex,
    },
    storage::{ServerStorage, StorageError},
    unix_now,
};

const ACCESS_TOKEN_TTL_SECS: i64 = 15 * 60;
const REFRESH_TOKEN_TTL_SECS: i64 = 30 * 24 * 3600;

#[derive(Clone, Default)]
pub struct AuthPolicy {
    pub allow_public_register: bool,
    pub invite_code: Option<String>,
}

#[derive(Clone)]
pub(crate) struct ApiState {
    pub(crate) storage: Arc<dyn ServerStorage>,
    pub(crate) signal: SignalService,
    operator_password_workers: Arc<Semaphore>,
    login_password_workers: Arc<Semaphore>,
    pub(crate) token_signing_key: Arc<ring::hmac::Key>,
    auth_policy: AuthPolicy,
    pub(crate) relay_info: RelayEndpointInfo,
    pub(crate) relay_registry: RelayRegistry,
    pub(crate) relay_nodes: Vec<RelayNodeDescriptor>,
}

/// An unset operator token is for trusted local development only.
pub fn router(
    storage: Arc<dyn ServerStorage>,
    signal: SignalService,
    admin_token: Option<String>,
) -> Router {
    router_with_policy(storage, signal, admin_token, AuthPolicy::default())
}

pub fn router_with_policy(
    storage: Arc<dyn ServerStorage>,
    signal: SignalService,
    admin_token: Option<String>,
    auth_policy: AuthPolicy,
) -> Router {
    router_with_relay(
        storage,
        signal,
        admin_token,
        auth_policy,
        RelayEndpointInfo::default(),
    )
}

pub fn router_with_relay(
    storage: Arc<dyn ServerStorage>,
    signal: SignalService,
    admin_token: Option<String>,
    auth_policy: AuthPolicy,
    relay_info: RelayEndpointInfo,
) -> Router {
    router_with_relay_registry(
        storage,
        signal,
        admin_token,
        auth_policy,
        relay_info,
        RelayRegistry::new(),
        Vec::new(),
    )
}

pub fn router_with_relay_registry(
    storage: Arc<dyn ServerStorage>,
    signal: SignalService,
    admin_token: Option<String>,
    auth_policy: AuthPolicy,
    relay_info: RelayEndpointInfo,
    relay_registry: RelayRegistry,
    extra_relay_nodes: Vec<RelayNodeDescriptor>,
) -> Router {
    // Always use an independent high-entropy 32-byte signing secret (never derive from admin_token
    // so account tokens cannot be used to offline-guess the operator credential).
    let mut signing_secret = [0u8; 32];
    let _ = SystemRandom::new().fill(&mut signing_secret);
    let token_signing_key = Arc::new(ring::hmac::Key::new(
        ring::hmac::HMAC_SHA256,
        &signing_secret,
    ));

    let management = Router::new()
        .route("/api/v1/users", get(get_user).post(create_user))
        .route("/api/v1/devices", get(list_devices).post(register_device))
        .route(
            "/api/v1/devices/{device_id}/shares",
            put(upsert_share).delete(revoke_share),
        )
        .route("/api/v1/access-check", post(access_check))
        .merge(crate::extensions::web_admin::protected_routes())
        .route_layer(middleware::from_fn_with_state(
            admin_token
                .map(|token| ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token.as_bytes())),
            operator_auth,
        ));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .merge(crate::extensions::web_admin::public_routes())
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/register", post(register_account))
        .route("/api/v1/auth/token", post(issue_token))
        .route("/api/v1/auth/refresh", post(refresh_token))
        .route("/api/v1/auth/logout", post(logout_token))
        .route("/api/v1/me/devices", get(list_my_devices))
        .route("/api/v1/me/devices/register", post(register_my_device))
        .route("/api/v1/signal/challenge", post(challenge))
        .route("/api/v1/signal/verify", post(verify))
        .route("/api/v1/signal/offer", post(offer))
        .route("/api/v1/signal/answer", post(answer))
        .route("/api/v1/signal/events", post(events))
        .route(SIGNAL_WS_PATH, get(crate::signal_ws::upgrade))
        .route(DERP_WS_PATH, get(crate::relay::derp::upgrade))
        .route("/api/v1/relay/tickets", post(request_relay_tickets))
        .route("/api/v1/relay/nodes", get(list_relay_nodes))
        .merge(crate::address_book::router())
        .merge(management)
        .with_state(ApiState {
            storage,
            signal,
            operator_password_workers: Arc::new(Semaphore::new(4)),
            login_password_workers: Arc::new(Semaphore::new(4)),
            token_signing_key,
            auth_policy,
            relay_info,
            relay_registry,
            relay_nodes: extra_relay_nodes,
        })
}

async fn list_relay_nodes(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<RelayNodeDescriptor>>> {
    let _claims = require_user_claims(&state, &headers)?;
    let mut nodes = state.relay_nodes.clone();
    if !state.relay_info.relay_addr.is_empty() {
        nodes.push(RelayNodeDescriptor {
            node_id: "primary".into(),
            relay_addr: state.relay_info.relay_addr.clone(),
            relay_spki_pin_hex: state.relay_info.relay_spki_pin_hex.clone(),
            region: "local".into(),
            healthy: true,
            active_sessions: state.relay_registry.active_session_count(),
            max_sessions: 1024,
            latency_hint_ms: 0,
        });
    }
    RelayNodeDescriptor::sort_candidates(&mut nodes);
    Ok(Json(nodes))
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

async fn operator_auth(
    State(key): State<Option<ring::hmac::Key>>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(key) = key {
        let valid = bearer(req.headers()).is_some_and(|token| {
            let supplied = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token.as_bytes());
            let proof = ring::hmac::sign(&supplied, b"kfr-operator-v1");
            ring::hmac::verify(&key, b"kfr-operator-v1", proof.as_ref()).is_ok()
        });
        if !valid {
            return ApiError(StatusCode::UNAUTHORIZED, "operator bearer token required")
                .into_response();
        }
    }
    next.run(req).await
}

type Result<T> = std::result::Result<T, ApiError>;

pub(crate) struct ApiError(pub(crate) StatusCode, pub(crate) &'static str);

impl ApiState {
    async fn run_password_task<T: Send + 'static>(
        permit: tokio::sync::OwnedSemaphorePermit,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "password task failed"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({"error": self.1}))).into_response()
    }
}

impl From<StorageError> for ApiError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::InvalidRelationship => Self(
                StatusCode::FORBIDDEN,
                "invalid ownership or tenant relationship",
            ),
            StorageError::Database(sqlx::Error::Database(ref db)) if db.is_unique_violation() => {
                Self(StatusCode::CONFLICT, "record already exists")
            }
            StorageError::Database(sqlx::Error::Database(ref db))
                if db.is_foreign_key_violation() =>
            {
                Self(StatusCode::BAD_REQUEST, "unknown related record")
            }
            other => {
                tracing::error!(error = %other, "storage operation failed");
                Self(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage operation failed",
                )
            }
        }
    }
}

impl From<SignalError> for ApiError {
    fn from(error: SignalError) -> Self {
        match error {
            SignalError::Storage(error) => error.into(),
            SignalError::InvalidMessage => {
                Self(StatusCode::BAD_REQUEST, "invalid signaling message")
            }
            SignalError::Unauthorized => {
                Self(StatusCode::UNAUTHORIZED, "device authentication failed")
            }
            SignalError::Forbidden => Self(StatusCode::FORBIDDEN, "device access denied"),
            SignalError::Unavailable => Self(StatusCode::NOT_FOUND, "device or offer unavailable"),
            SignalError::Busy => Self(StatusCode::CONFLICT, "signal queue or session busy"),
            SignalError::Random => Self(
                StatusCode::INTERNAL_SERVER_ERROR,
                "secure random generator failed",
            ),
        }
    }
}

#[derive(Deserialize)]
struct UserQuery {
    user_id: String,
}

#[derive(Deserialize)]
struct CreateUser {
    #[serde(flatten)]
    user: User,
    #[serde(alias = "password_hash")]
    password: String,
}

#[derive(Deserialize)]
struct Login {
    tenant_id: String,
    username: String,
    password: String,
    #[serde(default)]
    totp_code: Option<String>,
}

async fn get_user(
    State(state): State<ApiState>,
    Query(query): Query<UserQuery>,
) -> Result<Json<User>> {
    state
        .storage
        .get_user(&query.user_id)
        .await?
        .map(Json)
        .ok_or(ApiError(StatusCode::NOT_FOUND, "user not found"))
}

async fn create_user(
    State(state): State<ApiState>,
    Json(mut input): Json<CreateUser>,
) -> Result<(StatusCode, Json<User>)> {
    input.user.created_at_unix = unix_now();
    let password = input.password;
    let hash = if password.starts_with(ARGON2ID_PREFIX) {
        if !is_argon2id_hash(&password) {
            return Err(ApiError(StatusCode::BAD_REQUEST, "invalid Argon2id hash"));
        }
        password
    } else {
        let permit = Arc::clone(&state.operator_password_workers)
            .try_acquire_owned()
            .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE, "password verifier busy"))?;
        ApiState::run_password_task(permit, move || hash_password(&password))
            .await?
            .map_err(|error| {
                tracing::error!(%error, "password hashing failed");
                ApiError(StatusCode::INTERNAL_SERVER_ERROR, "password hashing failed")
            })?
    };
    state.storage.create_user(&input.user, &hash).await?;
    Ok((StatusCode::CREATED, Json(input.user)))
}

async fn login(State(state): State<ApiState>, Json(input): Json<Login>) -> Result<Json<User>> {
    // Admit and bound unauthenticated login work BEFORE querying SQLite so login floods
    // cannot hammer storage or starve authenticated operator account provisioning.
    let permit = Arc::clone(&state.login_password_workers)
        .try_acquire_owned()
        .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE, "password verifier busy"))?;
    let credentials = state
        .storage
        .get_user_credentials(&input.tenant_id, &input.username)
        .await?;
    let user = ApiState::run_password_task(permit, move || {
        let hash = credentials.as_ref().map_or("", |(_, hash)| hash.as_str());
        if verify_password(&input.password, hash) {
            credentials.map(|(user, _)| user)
        } else {
            None
        }
    })
    .await?
    .ok_or(ApiError(StatusCode::UNAUTHORIZED, "invalid credentials"))?;

    if let Some(totp) = state.storage.get_totp_secret(&user.id).await?
        && totp.enabled
    {
        let code = input.totp_code.as_deref().unwrap_or("");
        if !crate::totp::verify_totp_code(&totp.secret_base32, code, unix_now()) {
            return Err(ApiError(
                StatusCode::UNAUTHORIZED,
                "valid totp_code required for 2FA-enabled account",
            ));
        }
    }
    Ok(Json(user))
}

#[derive(Deserialize)]
struct RegisterAccount {
    #[serde(default = "default_tenant_id")]
    tenant_id: String,
    username: String,
    password: String,
    invite_code: Option<String>,
}

fn default_tenant_id() -> String {
    "default".into()
}

#[derive(Serialize, Deserialize)]
pub(crate) struct AccessTokenClaims {
    pub(crate) user_id: String,
    pub(crate) tenant_id: String,
    pub(crate) exp_unix: i64,
}

#[derive(Serialize)]
struct AuthTokenResponse {
    user: User,
    access_token: String,
    refresh_token: String,
    expires_in_secs: i64,
}

#[derive(Deserialize)]
struct RefreshRequest {
    refresh_token: String,
}

#[derive(Deserialize)]
struct RegisterMyDeviceRequest {
    id: String,
    display_name: String,
    platform: DevicePlatform,
    public_key_ed25519: String,
}

fn encode_hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex_vec(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let (chunks, rem) = hex.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let s = std::str::from_utf8(chunk).ok()?;
        out.push(u8::from_str_radix(s, 16).ok()?);
    }
    Some(out)
}

fn sha256_hex(input: &str) -> String {
    encode_hex_bytes(ring::digest::digest(&ring::digest::SHA256, input.as_bytes()).as_ref())
}

fn generate_random_hex(len_bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; len_bytes];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "rng failed"))?;
    Ok(encode_hex_bytes(&buf))
}

fn mint_access_token(key: &ring::hmac::Key, user: &User) -> Result<String> {
    let claims = AccessTokenClaims {
        user_id: user.id.clone(),
        tenant_id: user.tenant_id.clone(),
        exp_unix: unix_now() + ACCESS_TOKEN_TTL_SECS,
    };
    let payload = serde_json::to_vec(&claims)
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "token encoding failed"))?;
    let sig = ring::hmac::sign(key, &payload);
    Ok(format!(
        "{}.{}",
        encode_hex_bytes(&payload),
        encode_hex_bytes(sig.as_ref())
    ))
}

fn verify_access_token(key: &ring::hmac::Key, token: &str) -> Option<AccessTokenClaims> {
    let (payload_hex, sig_hex) = token.split_once('.')?;
    let payload = decode_hex_vec(payload_hex)?;
    let sig = decode_hex_vec(sig_hex)?;
    ring::hmac::verify(key, &payload, &sig).ok()?;
    let claims: AccessTokenClaims = serde_json::from_slice(&payload).ok()?;
    (claims.exp_unix > unix_now()).then_some(claims)
}

fn verify_invite_code(expected: &str, supplied: &str) -> bool {
    let expected_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, expected.as_bytes());
    let supplied_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, supplied.as_bytes());
    let proof = ring::hmac::sign(&supplied_key, b"kfr-invite-v1");
    ring::hmac::verify(&expected_key, b"kfr-invite-v1", proof.as_ref()).is_ok()
}

async fn issue_session_pair(state: &ApiState, user: User) -> Result<AuthTokenResponse> {
    let access_token = mint_access_token(&state.token_signing_key, &user)?;
    let refresh_token = generate_random_hex(32)?;
    let refresh_hash = sha256_hex(&refresh_token);
    state
        .storage
        .create_refresh_session(
            &refresh_hash,
            &user.id,
            &user.tenant_id,
            unix_now() + REFRESH_TOKEN_TTL_SECS,
        )
        .await?;
    Ok(AuthTokenResponse {
        user,
        access_token,
        refresh_token,
        expires_in_secs: ACCESS_TOKEN_TTL_SECS,
    })
}

async fn register_account(
    State(state): State<ApiState>,
    Json(input): Json<RegisterAccount>,
) -> Result<(StatusCode, Json<AuthTokenResponse>)> {
    let invite_ok = match (&state.auth_policy.invite_code, &input.invite_code) {
        (Some(expected), Some(supplied)) => verify_invite_code(expected, supplied),
        _ => false,
    };
    if !state.auth_policy.allow_public_register && !invite_ok {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "self-registration is disabled or invite code is invalid",
        ));
    }

    let username = input.username.trim().to_owned();
    if username.len() < 3 || username.len() > 64 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "username must be 3..=64 characters",
        ));
    }
    if input.password.len() < 8 || input.password.starts_with(ARGON2ID_PREFIX) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "password must be at least 8 characters",
        ));
    }

    let permit = Arc::clone(&state.login_password_workers)
        .try_acquire_owned()
        .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE, "password verifier busy"))?;
    let password = input.password;
    let hash = ApiState::run_password_task(permit, move || hash_password(&password))
        .await?
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "password hashing failed"))?;

    let user = User {
        id: format!("user-{}", generate_random_hex(8)?),
        tenant_id: input.tenant_id,
        username,
        role: UserRole::Member,
        created_at_unix: unix_now(),
    };
    state.storage.create_user(&user, &hash).await?;
    let tokens = issue_session_pair(&state, user).await?;
    Ok((StatusCode::CREATED, Json(tokens)))
}

async fn issue_token(
    State(state): State<ApiState>,
    Json(input): Json<Login>,
) -> Result<Json<AuthTokenResponse>> {
    let permit = Arc::clone(&state.login_password_workers)
        .try_acquire_owned()
        .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE, "password verifier busy"))?;
    let credentials = state
        .storage
        .get_user_credentials(&input.tenant_id, &input.username)
        .await?;
    let user = ApiState::run_password_task(permit, move || {
        let hash = credentials.as_ref().map_or("", |(_, hash)| hash.as_str());
        if verify_password(&input.password, hash) {
            credentials.map(|(user, _)| user)
        } else {
            None
        }
    })
    .await?
    .ok_or(ApiError(StatusCode::UNAUTHORIZED, "invalid credentials"))?;

    if let Some(totp) = state.storage.get_totp_secret(&user.id).await?
        && totp.enabled
    {
        let code = input.totp_code.as_deref().unwrap_or("");
        if !crate::totp::verify_totp_code(&totp.secret_base32, code, unix_now()) {
            return Err(ApiError(
                StatusCode::UNAUTHORIZED,
                "valid totp_code required for 2FA-enabled account",
            ));
        }
    }

    Ok(Json(issue_session_pair(&state, user).await?))
}

async fn refresh_token(
    State(state): State<ApiState>,
    Json(input): Json<RefreshRequest>,
) -> Result<Json<AuthTokenResponse>> {
    if input.refresh_token.trim().is_empty() {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "invalid refresh token"));
    }
    let hash = sha256_hex(input.refresh_token.trim());
    let user = state
        .storage
        .consume_refresh_session(&hash, unix_now())
        .await?
        .ok_or(ApiError(
            StatusCode::UNAUTHORIZED,
            "refresh token expired or revoked",
        ))?;
    Ok(Json(issue_session_pair(&state, user).await?))
}

async fn logout_token(
    State(state): State<ApiState>,
    Json(input): Json<RefreshRequest>,
) -> Result<Json<serde_json::Value>> {
    let hash = sha256_hex(input.refresh_token.trim());
    let revoked = state.storage.revoke_refresh_session(&hash).await?;
    Ok(Json(serde_json::json!({ "revoked": revoked })))
}

pub(crate) fn require_user_claims(state: &ApiState, headers: &HeaderMap) -> Result<AccessTokenClaims> {
    let token = bearer(headers).ok_or(ApiError(
        StatusCode::UNAUTHORIZED,
        "user bearer access token required",
    ))?;
    verify_access_token(&state.token_signing_key, token).ok_or(ApiError(
        StatusCode::UNAUTHORIZED,
        "invalid or expired access token",
    ))
}

async fn list_my_devices(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<DeviceRecord>>> {
    let claims = require_user_claims(&state, &headers)?;
    let mut devices = state
        .storage
        .list_accessible_devices(&claims.user_id)
        .await?;
    let now = unix_now();
    let online_ids = state.signal.online_device_ids(now).await;
    for device in &mut devices {
        if online_ids.contains(&device.id) && device.last_seen_unix < now {
            device.last_seen_unix = now;
        }
    }
    Ok(Json(devices))
}

async fn register_my_device(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(input): Json<RegisterMyDeviceRequest>,
) -> Result<(StatusCode, Json<DeviceRecord>)> {
    let claims = require_user_claims(&state, &headers)?;
    if decode_hex::<32>(&input.public_key_ed25519).is_none() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Ed25519 public key must contain 64 hexadecimal characters",
        ));
    }
    let device = DeviceRecord {
        id: input.id,
        tenant_id: claims.tenant_id,
        owner_user_id: claims.user_id,
        display_name: input.display_name,
        platform: input.platform,
        public_key_ed25519: input.public_key_ed25519.to_ascii_lowercase(),
        last_observed_addr: None,
        last_seen_unix: unix_now(),
        created_at_unix: unix_now(),
    };
    state.storage.register_device(&device).await?;
    Ok((StatusCode::CREATED, Json(device)))
}

async fn register_device(
    State(state): State<ApiState>,
    Json(mut device): Json<DeviceRecord>,
) -> Result<(StatusCode, Json<DeviceRecord>)> {
    if decode_hex::<32>(&device.public_key_ed25519).is_none() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Ed25519 public key must contain 64 hexadecimal characters",
        ));
    }
    device.public_key_ed25519.make_ascii_lowercase();
    device.created_at_unix = unix_now();
    device.last_seen_unix = 0;
    device.last_observed_addr = None;
    state.storage.register_device(&device).await?;
    Ok((StatusCode::CREATED, Json(device)))
}

async fn list_devices(
    State(state): State<ApiState>,
    Query(query): Query<UserQuery>,
) -> Result<Json<Vec<DeviceRecord>>> {
    let mut devices = state
        .storage
        .list_accessible_devices(&query.user_id)
        .await?;
    let now = unix_now();
    let online_ids = state.signal.online_device_ids(now).await;
    for device in &mut devices {
        if online_ids.contains(&device.id) && device.last_seen_unix < now {
            device.last_seen_unix = now;
        }
    }
    Ok(Json(devices))
}

async fn upsert_share(
    State(state): State<ApiState>,
    Path(device_id): Path<String>,
    Json(mut share): Json<DeviceShare>,
) -> Result<Json<DeviceShare>> {
    if share.device_id != device_id {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "share device does not match the path",
        ));
    }
    share.created_at_unix = unix_now();
    Ok(Json(state.storage.create_or_update_share(&share).await?))
}

#[derive(Deserialize)]
struct RevokeShare {
    owner_user_id: String,
    grantee_user_id: String,
}

async fn revoke_share(
    State(state): State<ApiState>,
    Path(device_id): Path<String>,
    Json(share): Json<RevokeShare>,
) -> Result<StatusCode> {
    if !state
        .storage
        .revoke_share(&share.owner_user_id, &device_id, &share.grantee_user_id)
        .await?
    {
        return Err(ApiError(StatusCode::NOT_FOUND, "share not found"));
    }
    state
        .signal
        .revoke_tickets_for_grantee(&device_id, &share.grantee_user_id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct AccessCheck {
    requesting_user_id: String,
    device_id: String,
}

async fn access_check(
    State(state): State<ApiState>,
    Json(input): Json<AccessCheck>,
) -> Result<Json<AccessDecision>> {
    Ok(Json(
        state
            .storage
            .check_device_access(&input.requesting_user_id, &input.device_id, unix_now())
            .await?,
    ))
}

async fn challenge(
    State(state): State<ApiState>,
    Json(message): Json<SignalMessage>,
) -> Result<Json<SignalMessage>> {
    let SignalMessage::RequestChallenge {
        device_id,
        public_key_ed25519,
    } = message
    else {
        return Err(SignalError::InvalidMessage.into());
    };
    Ok(Json(SignalMessage::ChallengeIssued(
        state
            .signal
            .request_challenge(&device_id, &public_key_ed25519)
            .await?,
    )))
}

async fn verify(
    State(state): State<ApiState>,
    Json(message): Json<SignalMessage>,
) -> Result<Json<PresenceToken>> {
    let SignalMessage::VerifyChallenge {
        device_id,
        nonce_hex,
        signature_ed25519_hex,
        lan_candidates,
    } = message
    else {
        return Err(SignalError::InvalidMessage.into());
    };
    Ok(Json(
        state
            .signal
            .verify_challenge(
                &device_id,
                &nonce_hex,
                &signature_ed25519_hex,
                lan_candidates,
            )
            .await?,
    ))
}

async fn offer(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(message): Json<SignalMessage>,
) -> Result<StatusCode> {
    state
        .signal
        .offer(bearer(&headers).ok_or(SignalError::Unauthorized)?, message)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct DeviceSignal {
    device_id: String,
}

#[derive(Deserialize)]
struct Answer {
    device_id: String,
    message: SignalMessage,
}

async fn answer(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(input): Json<Answer>,
) -> Result<StatusCode> {
    state
        .signal
        .answer(
            &input.device_id,
            bearer(&headers).ok_or(SignalError::Unauthorized)?,
            input.message,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn events(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(input): Json<DeviceSignal>,
) -> Result<Json<Vec<SignalEvent>>> {
    Ok(Json(state.signal.poll(
        &input.device_id,
        bearer(&headers).ok_or(SignalError::Unauthorized)?,
    )?))
}

#[derive(Deserialize)]
struct RelayTicketRequest {
    session_id: String,
    host_device_id: String,
    client_device_id: String,
}

async fn request_relay_tickets(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(input): Json<RelayTicketRequest>,
) -> Result<Json<RelayTicketPairResponse>> {
    let claims = require_user_claims(&state, &headers)?;
    let granted = state
        .signal
        .request_relay_tickets(
            &claims.user_id,
            &input.session_id,
            &input.host_device_id,
            &input.client_device_id,
            &state.relay_info,
        )
        .await?;
    Ok(Json(granted))
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use kfr_protocol::auth::UserRole;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use crate::{signal::RelayTickets, storage::SqliteStorage};

    use super::*;

    async fn post_json(
        router: &Router,
        path: &str,
        body: Value,
        operator: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut request = Request::post(path).header("content-type", "application/json");
        if let Some(token) = operator {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn account_routes_hash_plaintext_and_preserve_imported_phc_credentials() {
        let storage = Arc::new(SqliteStorage::connect("sqlite::memory:").await.unwrap());
        storage.ensure_default_tenant().await.unwrap();
        let signal = SignalService::new(storage.clone(), RelayTickets::new(false));
        let router = router(storage.clone(), signal, Some("operator".into()));
        let users = "/api/v1/users";
        let login = "/api/v1/auth/login";

        let account = json!({
            "id": "user-1", "tenant_id": "default", "username": "alice",
            "role": UserRole::Member, "created_at_unix": 0, "password": "plain secret"
        });
        assert_eq!(
            post_json(&router, users, account.clone(), None).await.0,
            StatusCode::UNAUTHORIZED
        );
        let (status, created) = post_json(&router, users, account, Some("operator")).await;
        assert_eq!(status, StatusCode::CREATED);
        assert!(created.get("password").is_none() && created.get("password_hash").is_none());

        let (_, hash) = storage
            .get_user_credentials("default", "alice")
            .await
            .unwrap()
            .unwrap();
        assert!(is_argon2id_hash(&hash));
        let (status, authenticated) = post_json(
            &router,
            login,
            json!({
                "tenant_id": "default", "username": "alice", "password": "plain secret"
            }),
            None,
        )
        .await;
        assert_eq!((status, authenticated), (StatusCode::OK, created));

        for (tenant, user, password) in [
            ("default", "alice", "wrong"),
            ("other", "alice", "plain secret"),
            ("default", "unknown", "plain secret"),
            ("default", "alice", hash.as_str()),
        ] {
            assert_eq!(
                post_json(
                    &router,
                    login,
                    json!({
                        "tenant_id": tenant, "username": user, "password": password
                    }),
                    None
                )
                .await,
                (
                    StatusCode::UNAUTHORIZED,
                    json!({"error": "invalid credentials"})
                ),
            );
        }

        let mut imported = json!({
            "id": "user-2", "tenant_id": "default", "username": "bob",
            "role": UserRole::Member, "created_at_unix": 0, "password_hash": "$argon2id$invalid"
        });
        assert_eq!(
            post_json(&router, users, imported.clone(), Some("operator"))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        imported["password_hash"] = json!(&hash);
        assert_eq!(
            post_json(&router, users, imported, Some("operator"))
                .await
                .0,
            StatusCode::CREATED
        );
        assert_eq!(
            storage
                .get_user_credentials("default", "bob")
                .await
                .unwrap()
                .unwrap()
                .1,
            hash
        );
        assert_eq!(
            post_json(
                &router,
                login,
                json!({
                    "tenant_id": "default", "username": "bob", "password": "plain secret"
                }),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn invite_register_token_refresh_logout_and_self_device_registration() {
        let storage = Arc::new(SqliteStorage::connect("sqlite::memory:").await.unwrap());
        storage.ensure_default_tenant().await.unwrap();
        let signal = SignalService::new(storage.clone(), RelayTickets::new(false));
        let policy = AuthPolicy {
            allow_public_register: false,
            invite_code: Some("INVITE-2026".into()),
        };
        let router = router_with_policy(storage, signal, Some("operator".into()), policy);

        // Wrong or missing invite code is rejected
        assert_eq!(
            post_json(
                &router,
                "/api/v1/auth/register",
                json!({ "username": "kenken", "password": "strong-password-1" }),
                None,
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );

        // Valid invite code registers user and issues access + refresh tokens
        let (status, reg) = post_json(
            &router,
            "/api/v1/auth/register",
            json!({
                "username": "kenken",
                "password": "strong-password-1",
                "invite_code": "INVITE-2026"
            }),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let access = reg["access_token"].as_str().unwrap().to_owned();
        let refresh = reg["refresh_token"].as_str().unwrap().to_owned();

        // Register a device using user access token (no operator admin token required!)
        let (dev_status, _) = post_json(
            &router,
            "/api/v1/me/devices/register",
            json!({
                "id": "win-arc-b580",
                "display_name": "DESKTOP-ASUS-TX",
                "platform": "windows",
                "public_key_ed25519": "ab".repeat(32)
            }),
            Some(&access),
        )
        .await;
        assert_eq!(dev_status, StatusCode::CREATED);

        // Refresh rotates token and invalidates the old refresh token
        let (ref_status, rotated) = post_json(
            &router,
            "/api/v1/auth/refresh",
            json!({ "refresh_token": refresh }),
            None,
        )
        .await;
        assert_eq!(ref_status, StatusCode::OK);
        let next_refresh = rotated["refresh_token"].as_str().unwrap().to_owned();
        assert_eq!(
            post_json(
                &router,
                "/api/v1/auth/refresh",
                json!({ "refresh_token": refresh }),
                None,
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );

        // Logout revokes the new refresh token
        let (out_status, out_body) = post_json(
            &router,
            "/api/v1/auth/logout",
            json!({ "refresh_token": next_refresh }),
            None,
        )
        .await;
        assert_eq!(out_status, StatusCode::OK);
        assert_eq!(out_body["revoked"], true);
        assert_eq!(
            post_json(
                &router,
                "/api/v1/auth/refresh",
                json!({ "refresh_token": next_refresh }),
                None,
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
    }
}
