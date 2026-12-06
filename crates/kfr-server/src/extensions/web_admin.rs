// SPDX-License-Identifier: AGPL-3.0-only
// Embedded zero-dependency Web Admin console (`/admin`) and operator control endpoints.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::Html,
    routing::{get, post},
};
use kfr_protocol::auth::{DeviceRecord, DeviceShare};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;

use crate::{
    api::{ApiError, ApiState},
    relay::RelayMetricsSnapshot,
    storage::AuditLogEntry,
    unix_now,
};

const ADMIN_INDEX_HTML: &str = include_str!("../../../../web-admin/index.html");

#[derive(Serialize)]
struct AdminOverviewResponse {
    user_count: u64,
    devices: Vec<DeviceRecord>,
    shares: Vec<DeviceShare>,
    recent_audits: Vec<AuditLogEntry>,
    relay: RelayMetricsSnapshot,
}

#[derive(Serialize)]
struct ActionResponse {
    ok: bool,
    kicked_sessions: usize,
}

pub(crate) fn public_routes() -> Router<ApiState> {
    Router::new().route("/admin", get(|| async { Html(ADMIN_INDEX_HTML) }))
}

pub(crate) fn protected_routes() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/admin/overview", get(admin_overview))
        .route(
            "/api/v1/admin/relay/sessions/{tag}/kick",
            post(kick_relay_session),
        )
        .route("/api/v1/admin/devices/{device_id}/revoke", post(admin_revoke_device))
}

async fn admin_overview(
    State(state): State<ApiState>,
) -> std::result::Result<Json<AdminOverviewResponse>, ApiError> {
    let db = state.storage.admin_overview().await?;
    Ok(Json(AdminOverviewResponse {
        user_count: db.user_count,
        devices: db.devices,
        shares: db.shares,
        recent_audits: db.recent_audits,
        relay: state.relay_registry.snapshot(),
    }))
}

async fn kick_relay_session(
    State(state): State<ApiState>,
    Path(tag): Path<u64>,
) -> std::result::Result<Json<ActionResponse>, ApiError> {
    let kicked = usize::from(state.relay_registry.kick_session(tag));
    if kicked > 0 {
        append_operator_audit(
            &state,
            "admin_kick_session",
            &tag.to_string(),
            "kicked active relay session",
        )
        .await;
    }
    Ok(Json(ActionResponse {
        ok: kicked > 0,
        kicked_sessions: kicked,
    }))
}

async fn admin_revoke_device(
    State(state): State<ApiState>,
    Path(device_id): Path<String>,
) -> std::result::Result<Json<ActionResponse>, ApiError> {
    let removed = state.storage.revoke_device(None, &device_id).await?;
    if !removed {
        return Err(ApiError(StatusCode::NOT_FOUND, "device not found"));
    }
    let kicked = state.relay_registry.kick_device_sessions(&device_id);
    append_operator_audit(
        &state,
        "admin_device_revoked",
        &device_id,
        &format!("kicked {kicked} active relay session(s)"),
    )
    .await;
    Ok(Json(ActionResponse {
        ok: true,
        kicked_sessions: kicked,
    }))
}

async fn append_operator_audit(state: &ApiState, action: &str, target_id: &str, detail: &str) {
    let mut bytes = [0u8; 12];
    let _ = SystemRandom::new().fill(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let _ = state
        .storage
        .append_audit_log(&AuditLogEntry {
            id: format!("aud-{hex}"),
            actor_user_id: "operator".into(),
            action: action.into(),
            target_id: target_id.into(),
            detail: detail.into(),
            created_at_unix: unix_now(),
        })
        .await;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use crate::{
        api,
        relay::RelayRegistry,
        signal::{RelayEndpointInfo, RelayTickets, SignalService},
        storage::{ServerStorage, SqliteStorage},
    };

    #[tokio::test]
    async fn embedded_admin_console_and_overview_api_work_with_operator_auth() {
        let storage: Arc<dyn ServerStorage> =
            Arc::new(SqliteStorage::connect("sqlite::memory:").await.unwrap());
        storage.ensure_default_tenant().await.unwrap();
        let tickets = RelayTickets::new(true);
        let registry = RelayRegistry::new();
        let _guard = registry.register_session(
            99,
            "sess-admin".into(),
            "dev-h".into(),
            "dev-c".into(),
            10_000,
        );
        let app = api::router_with_relay_registry(
            storage.clone(),
            SignalService::new(storage, tickets),
            Some("secret-op-token".into()),
            api::AuthPolicy::default(),
            RelayEndpointInfo::default(),
            registry.clone(),
            Vec::new(),
        );

        // GET /admin returns embedded HTML console (200 OK, no 501 stub)
        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/admin").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let html = axum::body::to_bytes(resp.into_body(), 128 * 1024)
            .await
            .unwrap();
        assert!(std::str::from_utf8(&html).unwrap().contains("KenFutRemote"));

        // Unauthenticated overview is rejected
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/overview")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Authenticated overview returns live relay metrics
        let authed = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/overview")
                    .header("Authorization", "Bearer secret-op-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authed.status(), StatusCode::OK);
        let body = axum::body::to_bytes(authed.into_body(), 128 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["relay"]["active_sessions"].as_array().unwrap().len(), 1);

        // Kick active session via admin API
        let kick = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/relay/sessions/99/kick")
                    .header("Authorization", "Bearer secret-op-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(kick.status(), StatusCode::OK);
    }
}
