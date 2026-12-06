// SPDX-License-Identifier: AGPL-3.0-only
// User address book (alias/group/tags/notes/favorite), RFC 6238 TOTP 2FA management,
// trusted device revocation, and security audit log HTTP routes.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post, put},
};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::{
    api::{ApiError, ApiState, require_user_claims},
    storage::{AddressBookEntry, AuditLogEntry},
    totp::{build_otpauth_uri, generate_secret_base32, verify_totp_code},
    unix_now,
};

type Result<T> = std::result::Result<T, ApiError>;

pub(crate) fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/me/address-book", get(list_address_book))
        .route(
            "/api/v1/me/address-book/{device_id}",
            put(upsert_address_book).delete(delete_address_book),
        )
        .route("/api/v1/me/totp/setup", post(totp_setup))
        .route("/api/v1/me/totp/enable", post(totp_enable))
        .route("/api/v1/me/totp/verify", post(totp_verify))
        .route("/api/v1/me/totp", delete(totp_disable))
        .route(
            "/api/v1/me/devices/{device_id}/revoke",
            post(revoke_my_device),
        )
        .route("/api/v1/me/audit-logs", get(list_my_audit_logs))
}

#[derive(Deserialize)]
struct UpsertAddressBookInput {
    #[serde(default)]
    alias: String,
    #[serde(default)]
    group_name: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    favorite: bool,
}

#[derive(Serialize)]
struct TotpSetupResponse {
    secret_base32: String,
    otpauth_uri: String,
    enabled: bool,
}

#[derive(Deserialize)]
struct TotpCodeInput {
    code: String,
}

#[derive(Serialize)]
struct OkResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    kicked_sessions: Option<usize>,
}

fn new_audit_id() -> String {
    let mut bytes = [0u8; 12];
    let _ = SystemRandom::new().fill(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("aud-{hex}")
}

async fn record_audit(
    state: &ApiState,
    actor_user_id: &str,
    action: &str,
    target_id: &str,
    detail: impl Into<String>,
) {
    let entry = AuditLogEntry {
        id: new_audit_id(),
        actor_user_id: actor_user_id.to_owned(),
        action: action.to_owned(),
        target_id: target_id.to_owned(),
        detail: detail.into(),
        created_at_unix: unix_now(),
    };
    if let Err(err) = state.storage.append_audit_log(&entry).await {
        tracing::warn!(%err, action, target_id, "failed to record security audit log");
    }
}

async fn list_address_book(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AddressBookEntry>>> {
    let claims = require_user_claims(&state, &headers)?;
    let entries = state.storage.list_address_book(&claims.user_id).await?;
    Ok(Json(entries))
}

async fn upsert_address_book(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
    Json(input): Json<UpsertAddressBookInput>,
) -> Result<Json<AddressBookEntry>> {
    let claims = require_user_claims(&state, &headers)?;
    if device_id.trim().is_empty() || input.alias.len() > 128 || input.group_name.len() > 64 {
        return Err(ApiError(StatusCode::BAD_REQUEST, "invalid address book fields"));
    }
    let tags: Vec<String> = input
        .tags
        .into_iter()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty() && t.len() <= 32)
        .take(16)
        .collect();
    let entry = AddressBookEntry {
        user_id: claims.user_id,
        device_id,
        alias: input.alias.trim().to_owned(),
        group_name: input.group_name.trim().to_owned(),
        tags,
        notes: input.notes.trim().chars().take(512).collect(),
        favorite: input.favorite,
        updated_at_unix: unix_now(),
    };
    let saved = state.storage.upsert_address_book_entry(&entry).await?;
    Ok(Json(saved))
}

async fn delete_address_book(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
) -> Result<Json<OkResponse>> {
    let claims = require_user_claims(&state, &headers)?;
    let removed = state
        .storage
        .delete_address_book_entry(&claims.user_id, &device_id)
        .await?;
    Ok(Json(OkResponse {
        ok: removed,
        kicked_sessions: None,
    }))
}

async fn totp_setup(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<TotpSetupResponse>> {
    let claims = require_user_claims(&state, &headers)?;
    if let Some(existing) = state.storage.get_totp_secret(&claims.user_id).await?
        && existing.enabled
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "totp already enabled; disable with valid code before rotating",
        ));
    }
    let secret = generate_secret_base32()
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "totp generation failed"))?;
    let rec = state
        .storage
        .upsert_totp_secret(&claims.user_id, &secret)
        .await?;
    let account_label = state
        .storage
        .get_user(&claims.user_id)
        .await?
        .map(|u| u.username)
        .unwrap_or_else(|| claims.user_id.clone());
    let uri = build_otpauth_uri("KenFutRemote", &account_label, &rec.secret_base32);
    Ok(Json(TotpSetupResponse {
        secret_base32: rec.secret_base32,
        otpauth_uri: uri,
        enabled: rec.enabled,
    }))
}

async fn totp_enable(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(input): Json<TotpCodeInput>,
) -> Result<Json<OkResponse>> {
    let claims = require_user_claims(&state, &headers)?;
    let rec = state
        .storage
        .get_totp_secret(&claims.user_id)
        .await?
        .ok_or(ApiError(StatusCode::NOT_FOUND, "totp not initialized"))?;
    if !verify_totp_code(&rec.secret_base32, &input.code, unix_now()) {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "invalid totp code"));
    }
    state.storage.set_totp_enabled(&claims.user_id, true).await?;
    record_audit(&state, &claims.user_id, "totp_enabled", &claims.user_id, "2FA enabled").await;
    Ok(Json(OkResponse {
        ok: true,
        kicked_sessions: None,
    }))
}

async fn totp_verify(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(input): Json<TotpCodeInput>,
) -> Result<Json<OkResponse>> {
    let claims = require_user_claims(&state, &headers)?;
    let rec = state
        .storage
        .get_totp_secret(&claims.user_id)
        .await?
        .ok_or(ApiError(StatusCode::NOT_FOUND, "totp not enabled"))?;
    if !rec.enabled || !verify_totp_code(&rec.secret_base32, &input.code, unix_now()) {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "invalid totp code"));
    }
    Ok(Json(OkResponse {
        ok: true,
        kicked_sessions: None,
    }))
}

async fn totp_disable(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(input): Json<TotpCodeInput>,
) -> Result<Json<OkResponse>> {
    let claims = require_user_claims(&state, &headers)?;
    let rec = state
        .storage
        .get_totp_secret(&claims.user_id)
        .await?
        .ok_or(ApiError(StatusCode::NOT_FOUND, "totp not enabled"))?;
    if !verify_totp_code(&rec.secret_base32, &input.code, unix_now()) {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "invalid totp code"));
    }
    state.storage.delete_totp_secret(&claims.user_id).await?;
    record_audit(&state, &claims.user_id, "totp_disabled", &claims.user_id, "2FA disabled").await;
    Ok(Json(OkResponse {
        ok: true,
        kicked_sessions: None,
    }))
}

async fn revoke_my_device(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
) -> Result<Json<OkResponse>> {
    let claims = require_user_claims(&state, &headers)?;
    let removed = state
        .storage
        .revoke_device(Some(&claims.user_id), &device_id)
        .await?;
    if !removed {
        return Err(ApiError(StatusCode::NOT_FOUND, "device not found or not owned"));
    }
    let kicked = state.relay_registry.kick_device_sessions(&device_id);
    record_audit(
        &state,
        &claims.user_id,
        "device_revoked",
        &device_id,
        format!("kicked {kicked} active relay session(s)"),
    )
    .await;
    Ok(Json(OkResponse {
        ok: true,
        kicked_sessions: Some(kicked),
    }))
}

async fn list_my_audit_logs(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AuditLogEntry>>> {
    let claims = require_user_claims(&state, &headers)?;
    let logs = state.storage.list_audit_logs(&claims.user_id, 50).await?;
    Ok(Json(logs))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kfr_protocol::auth::{DevicePlatform, DeviceRecord, User, UserRole};

    use crate::{
        storage::{AddressBookEntry, AuditLogEntry, ServerStorage, SqliteStorage},
        totp::{compute_totp_code, generate_secret_base32, verify_totp_code},
        unix_now,
    };

    #[tokio::test]
    async fn address_book_totp_and_device_revocation_persist_and_audit() {
        let storage = Arc::new(SqliteStorage::connect("sqlite::memory:").await.unwrap());
        storage.ensure_default_tenant().await.unwrap();
        let user = User {
            id: "u-alice".into(),
            tenant_id: "default".into(),
            username: "alice".into(),
            role: UserRole::Member,
            created_at_unix: unix_now(),
        };
        storage.create_user(&user, "$argon2id$stub").await.unwrap();
        let dev = DeviceRecord {
            id: "dev-0123456789abcdef0123456789abcdef".into(),
            tenant_id: "default".into(),
            owner_user_id: user.id.clone(),
            display_name: "Alice Mac".into(),
            platform: DevicePlatform::Macos,
            public_key_ed25519: "11".repeat(32),
            last_observed_addr: None,
            last_seen_unix: unix_now(),
            created_at_unix: unix_now(),
        };
        storage.register_device(&dev).await.unwrap();

        let saved = storage
            .upsert_address_book_entry(&AddressBookEntry {
                user_id: user.id.clone(),
                device_id: dev.id.clone(),
                alias: "办公主力机".into(),
                group_name: "研发组".into(),
                tags: vec!["macOS".into(), "4K".into()],
                notes: "M4 Pro".into(),
                favorite: true,
                updated_at_unix: unix_now(),
            })
            .await
            .unwrap();
        assert_eq!(saved.alias, "办公主力机");
        let list = storage.list_address_book(&user.id).await.unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].favorite);
        assert_eq!(list[0].tags, vec!["macOS", "4K"]);

        let secret = generate_secret_base32().unwrap();
        storage.upsert_totp_secret(&user.id, &secret).await.unwrap();
        let now = unix_now();
        let code = compute_totp_code(&secret, now).unwrap();
        assert!(verify_totp_code(&secret, &code, now));
        assert!(storage.set_totp_enabled(&user.id, true).await.unwrap());
        assert!(storage.get_totp_secret(&user.id).await.unwrap().unwrap().enabled);

        assert!(storage.revoke_device(Some(&user.id), &dev.id).await.unwrap());
        assert!(storage.get_device(&dev.id).await.unwrap().is_none());
        // Address book entry cascades cleanly when device is revoked
        assert!(storage.list_address_book(&user.id).await.unwrap().is_empty());

        storage
            .append_audit_log(&AuditLogEntry {
                id: "aud-1".into(),
                actor_user_id: user.id.clone(),
                action: "device_revoked".into(),
                target_id: dev.id.clone(),
                detail: "kicked 1 session".into(),
                created_at_unix: now,
            })
            .await
            .unwrap();
        let logs = storage.list_audit_logs(&user.id, 10).await.unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].action, "device_revoked");
    }
}
