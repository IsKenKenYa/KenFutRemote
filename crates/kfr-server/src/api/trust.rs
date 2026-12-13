use std::sync::Arc;

use axum::{Json, extract::State as Extract};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ApiError, ApiResult, Authenticated};
use crate::{State, identity::random_token, storage::now};

const TICKET_TTL: i64 = 120;

#[derive(Deserialize)]
pub(super) struct TicketRequest {
    target_peer_id: String,
    #[serde(default)]
    bind_target_key: bool,
}

#[derive(Serialize)]
struct Ticket<'a> {
    nonce: String,
    caller_user_id: &'a str,
    target_peer_id: String,
    exp: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_public_key: Option<String>,
}

pub(super) async fn trust_ticket(
    Extract(state): Extract<Arc<State>>,
    auth: Authenticated,
    Json(req): Json<TicketRequest>,
) -> ApiResult<Json<Value>> {
    let _write = state.peers.writes.lock().await;
    // 旧设备缺少 UUID 时，将票据绑定到当前登记的设备公钥。
    let device: Option<(Option<Vec<u8>>, bool)> = sqlx::query_as(
        "SELECT CASE WHEN d.rendezvous_uuid IS NULL THEN k.pk END,
                coalesce(k.uuid != d.rendezvous_uuid, 0)
         FROM devices d LEFT JOIN rendezvous_keys k ON k.peer_id = d.peer_id
         WHERE d.peer_id = ? AND d.user_id = ?
          AND EXISTS(SELECT 1 FROM sessions WHERE token_hash = ? AND user_id = d.user_id AND expires_at > ?)",
    )
    .bind(&req.target_peer_id)
    .bind(&auth.user.id)
    .bind(&auth.hash)
    .bind(now())
    .fetch_optional(&state.db)
    .await?;
    let (target_public_key, uuid_conflict) =
        device.ok_or_else(|| ApiError::missing("Device not found"))?;
    if uuid_conflict {
        return Err(ApiError::conflict("Device UUID conflicts with rendezvous"));
    }
    if target_public_key.is_some() && !req.bind_target_key {
        return Err(ApiError::missing("Device not found"));
    }
    let ticket = Ticket {
        nonce: random_token(24)?,
        caller_user_id: &auth.user.id,
        target_peer_id: req.target_peer_id,
        exp: now() + TICKET_TTL,
        target_public_key: target_public_key.map(|key| STANDARD.encode(key)),
    };
    let canonical = serde_json::to_vec(&ticket).map_err(anyhow::Error::from)?;
    let mut result = serde_json::to_value(ticket).map_err(anyhow::Error::from)?;
    result["signature"] = state.identity.sign_detached(&canonical).into();
    result["public_key"] = state.info.public_key.clone().into();
    Ok(Json(result))
}
