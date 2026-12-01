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
    auth::{AccessDecision, DeviceRecord, DeviceShare, User},
    signal::SignalMessage,
};
use serde::Deserialize;

use crate::{
    signal::{PresenceToken, SignalError, SignalEvent, SignalService, decode_hex},
    storage::{ServerStorage, StorageError},
    unix_now,
};

#[derive(Clone)]
struct ApiState {
    storage: Arc<dyn ServerStorage>,
    signal: SignalService,
}

/// An unset operator token is for trusted local development only.
pub fn router(
    storage: Arc<dyn ServerStorage>,
    signal: SignalService,
    admin_token: Option<String>,
) -> Router {
    let management = Router::new()
        .route("/api/v1/users", get(get_user).post(create_user))
        .route("/api/v1/devices", get(list_devices).post(register_device))
        .route(
            "/api/v1/devices/{device_id}/shares",
            put(upsert_share).delete(revoke_share),
        )
        .route("/api/v1/access-check", post(access_check))
        .route_layer(middleware::from_fn_with_state(
            admin_token
                .map(|token| ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token.as_bytes())),
            operator_auth,
        ));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/admin",
            get(|| async {
                (
                    StatusCode::NOT_IMPLEMENTED,
                    "Admin UI is deferred; see web-admin/.",
                )
            }),
        )
        .route("/api/v1/signal/challenge", post(challenge))
        .route("/api/v1/signal/verify", post(verify))
        .route("/api/v1/signal/offer", post(offer))
        .route("/api/v1/signal/answer", post(answer))
        .route("/api/v1/signal/events", post(events))
        .merge(management)
        .with_state(ApiState { storage, signal })
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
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

struct ApiError(StatusCode, &'static str);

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
    password_hash: String,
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
    state
        .storage
        .create_user(&input.user, &input.password_hash)
        .await?;
    Ok((StatusCode::CREATED, Json(input.user)))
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
    Ok(Json(
        state
            .storage
            .list_accessible_devices(&query.user_id)
            .await?,
    ))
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
