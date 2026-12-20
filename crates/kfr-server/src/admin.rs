use std::sync::{Arc, atomic::Ordering::Relaxed};

use axum::{
    Json, Router,
    extract::{FromRequestParts, Path, Query, State as Extract},
    http::{StatusCode, request::Parts},
    routing::{delete, get, patch, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sodiumoxide::utils::memcmp;

use crate::{
    State, VERSION,
    api::{ApiError, ApiResult, bearer_hash, session_user, validate_credentials},
    auth::hash_password,
    relay::SessionSnapshot,
    rendezvous::OnlineKind,
    storage::{self, Audit, Invite, Settings, USER_COLUMNS, USER_SELECT_COLUMNS, User, now},
};

pub(crate) fn router() -> Router<Arc<State>> {
    Router::new()
        .route("/overview", get(overview))
        .route("/devices", get(devices))
        .route("/devices/{peer_id}", delete(delete_device))
        .route("/sessions", get(sessions))
        .route("/sessions/{id}", delete(disconnect))
        .route("/users", get(users).post(create_user))
        .route("/users/{id}", patch(update_user))
        .route("/users/{id}/password", put(reset_user_password))
        .route("/users/{id}/role", put(update_user_role))
        .route("/invites", get(invites).post(create_invite))
        .route("/invites/{code}", delete(delete_invite))
        .route("/audit-logs", get(audit_logs))
        .route("/settings", get(get_settings).put(set_settings))
}

struct Admin(String);

impl FromRequestParts<Arc<State>> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<State>) -> ApiResult<Self> {
        let hash = bearer_hash(&parts.headers)?;
        if memcmp(&hash, &state.admin_token_hash) {
            return Ok(Self("admin-token".into()));
        }
        let user = session_user(state, &hash)
            .await?
            .ok_or_else(ApiError::unauthorized)?;
        if user.role != "admin" {
            return Err(ApiError::forbidden("Administrator access required"));
        }
        Ok(Self(user.id))
    }
}

async fn overview(Extract(state): Extract<Arc<State>>, _: Admin) -> ApiResult<Json<Value>> {
    let total_devices: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT peer_id FROM devices UNION SELECT peer_id FROM rendezvous_keys)"
    ).fetch_one(&state.db).await?;
    let total_users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&state.db)
        .await?;
    let presence = state.peers.presence();
    let rendezvous_online = presence
        .values()
        .filter(|item| item.kind == OnlineKind::Rendezvous)
        .count();
    let heartbeat_only = presence.len().saturating_sub(rendezvous_online);
    let tcp_sessions = state.relay.snapshot();
    let udp_sessions = state.udp_relay.snapshot();
    let ws_sessions = state.relay_ws.snapshot();
    let relay_tx_bps = tcp_sessions.iter().map(|s| s.tx_bps).sum::<u64>()
        + udp_sessions.iter().map(|s| s.tx_bps).sum::<u64>()
        + ws_sessions.iter().map(|s| s.tx_bps).sum::<u64>();
    let relay_rx_bps = tcp_sessions.iter().map(|s| s.rx_bps).sum::<u64>()
        + udp_sessions.iter().map(|s| s.rx_bps).sum::<u64>()
        + ws_sessions.iter().map(|s| s.rx_bps).sum::<u64>();
    Ok(Json(json!({
        "online_devices": presence.len(),
        "rendezvous_online_devices": rendezvous_online,
        "heartbeat_only_devices": heartbeat_only,
        "total_devices": total_devices,
        "active_relay_sessions": tcp_sessions.len() + udp_sessions.len() + ws_sessions.len(),
        "active_tcp_relay_sessions": tcp_sessions.len(),
        "active_udp_relay_sessions": udp_sessions.len(),
        "active_ws_relay_sessions": ws_sessions.len(),
        "relay_tx_bps": relay_tx_bps,
        "relay_rx_bps": relay_rx_bps,
        "total_users": total_users,
        "server_version": VERSION, "public_key": state.info.public_key,
        "bootstrap_url": state.info.bootstrap_url, "uptime_secs": state.started.elapsed().as_secs(),
        "access_code": state.info.access_code, "signal_ws_url": state.info.signal_ws_url,
        "derp_ws_url": state.info.derp_ws_url,
        "udp_relay_addr": state.info.udp_relay_addr, "stun_addr": state.info.stun_addr,
    })))
}

async fn devices(Extract(state): Extract<Arc<State>>, _: Admin) -> ApiResult<Json<Vec<Value>>> {
    #[derive(sqlx::FromRow)]
    struct DeviceRow {
        peer_id: String,
        user_id: Option<String>,
        name: String,
        platform: String,
        last_seen: Option<i64>,
        owner_username: Option<String>,
    }
    let devices: Vec<DeviceRow> = sqlx::query_as(
        "SELECT peer_id, user_id, name, platform, nullif(last_seen, 0) AS last_seen, username AS owner_username
         FROM devices JOIN users ON users.id = devices.user_id
         UNION ALL
         SELECT peer_id, NULL, '', '', NULL, NULL FROM rendezvous_keys
         WHERE peer_id NOT IN (SELECT peer_id FROM devices)
         ORDER BY peer_id"
    ).fetch_all(&state.db).await?;
    let presence = state.peers.presence();
    let values = devices
        .into_iter()
        .map(|device| {
            let entry = presence.get(&device.peer_id);
            let ip = entry.and_then(|p| p.ip).map(|addr| addr.to_string());
            let connection_state = entry.map_or(OnlineKind::Offline, |p| p.kind);
            let rendezvous_online = connection_state == OnlineKind::Rendezvous;
            let transport = entry.and_then(|p| p.transport);
            let mut value = json!({
                "peer_id": device.peer_id, "user_id": device.user_id,
                "name": device.name, "device_name": device.name, "platform": device.platform,
                "last_seen": device.last_seen,
                "online": entry.is_some(),
                "rendezvous_online": rendezvous_online,
                "connection_state": connection_state,
                "transport": transport,
                "ip": ip, "remote_ip": ip,
            });
            if let Some(owner) = device.owner_username {
                value["owner_user_id"] = json!(device.user_id);
                value["owner_username"] = json!(owner);
            }
            if let Some(last_seen) = device.last_seen {
                value["last_seen_unix"] = json!(last_seen);
            }
            value
        })
        .collect();
    Ok(Json(values))
}

async fn delete_device(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let _write = state.peers.writes.lock().await;
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let device_name: Option<String> =
        sqlx::query_scalar("DELETE FROM devices WHERE peer_id = ? RETURNING name")
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await?;
    let key = sqlx::query("DELETE FROM rendezvous_keys WHERE peer_id = ?")
        .bind(&id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if device_name.is_none() && key == 0 {
        return Err(ApiError::missing("Device not found"));
    }
    // 设备移除后已无法查询名称，审计记录保留当时的设备名称和 ID。
    let target = match device_name {
        Some(name) if !name.is_empty() => json!({ "id": id, "name": name }).to_string(),
        _ => id.clone(),
    };
    storage::audit(&mut tx, &admin.0, "device.delete", &target).await?;
    tx.commit().await?;
    state.peers.remove(&id);
    state.signal.remove(&id);
    state.relay.disconnect_peer(&id);
    state.relay_ws.disconnect_peer(&id);
    Ok(StatusCode::NO_CONTENT)
}

fn relay_session_json(mode: &'static str, session: SessionSnapshot, rate_limit: u64) -> Value {
    json!({
        "id": session.id,
        "mode": mode,
        "protocol": mode,
        "peer_ids": session.peer_ids,
        "peer_a": session.peer_ids[0],
        "peer_b": session.peer_ids[1],
        "started_at": session.started_at,
        "created_at_unix": session.started_at,
        "tx_bytes": session.tx_bytes,
        "rx_bytes": session.rx_bytes,
        "forwarded_bytes": session.tx_bytes.saturating_add(session.rx_bytes),
        "tx_bps": session.tx_bps,
        "rx_bps": session.rx_bps,
        "rate_limit_mbps": rate_limit,
    })
}

async fn sessions(Extract(state): Extract<Arc<State>>, _: Admin) -> Json<Vec<Value>> {
    let rate_limit = state.relay.max_mbps.load(Relaxed);
    let mut rows = Vec::new();
    for session in state.relay.snapshot() {
        rows.push(relay_session_json("tcp", session, rate_limit));
    }
    for session in state.udp_relay.snapshot() {
        rows.push(relay_session_json("udp", session, rate_limit));
    }
    for session in state.relay_ws.snapshot() {
        rows.push(relay_session_json("ws", session, rate_limit));
    }
    Json(rows)
}

async fn disconnect(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let disconnected = state.relay.disconnect(&id)
        || state.udp_relay.disconnect(&id)
        || state.relay_ws.disconnect(&id);
    if !disconnected {
        return Err(ApiError::missing("Relay session not found"));
    }
    let mut tx = state.db.begin().await?;
    storage::audit(&mut tx, &admin.0, "relay.disconnect", &id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn users(Extract(state): Extract<Arc<State>>, _: Admin) -> ApiResult<Json<Vec<Value>>> {
    let users: Vec<User> = sqlx::query_as(&format!(
        "SELECT {USER_SELECT_COLUMNS} FROM users ORDER BY username"
    ))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(users.into_iter().map(user_json).collect()))
}

#[derive(Deserialize)]
struct CreateUser {
    username: String,
    password: String,
    role: Option<String>,
    is_admin: Option<bool>,
}

async fn create_user(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Json(req): Json<CreateUser>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    validate_credentials(&req.username, &req.password)?;
    let role = normalize_role(
        req.role
            .as_deref()
            .or(req.is_admin.map(admin_role))
            .unwrap_or("member"),
    )?;
    let hash = hash_password(req.password).await?;
    let mut tx = state.db.begin().await?;
    let user = storage::insert_user(&mut tx, &req.username, &hash, role).await?;
    storage::audit(&mut tx, &admin.0, "user.create", &user.id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(user_json(user))))
}

#[derive(Default, Deserialize)]
struct UserUpdate {
    role: Option<String>,
    is_admin: Option<bool>,
    password: Option<String>,
    disabled: Option<bool>,
    enabled: Option<bool>,
}

async fn update_user(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Path(id): Path<String>,
    Json(req): Json<UserUpdate>,
) -> ApiResult<Json<Value>> {
    apply_user_update(&state, admin, id, req, "user.update").await
}

#[derive(Deserialize)]
struct PasswordReset {
    password: String,
}

async fn reset_user_password(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Path(id): Path<String>,
    Json(req): Json<PasswordReset>,
) -> ApiResult<Json<Value>> {
    let update = UserUpdate {
        password: Some(req.password),
        ..Default::default()
    };
    apply_user_update(&state, admin, id, update, "user.reset-password").await
}

#[derive(Deserialize)]
struct RoleUpdate {
    role: String,
}

async fn update_user_role(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Path(id): Path<String>,
    Json(req): Json<RoleUpdate>,
) -> ApiResult<Json<Value>> {
    let update = UserUpdate {
        role: Some(req.role),
        ..Default::default()
    };
    apply_user_update(&state, admin, id, update, "user.role").await
}

async fn apply_user_update(
    state: &State,
    admin: Admin,
    id: String,
    req: UserUpdate,
    action: &str,
) -> ApiResult<Json<Value>> {
    let role = req
        .role
        .as_deref()
        .or(req.is_admin.map(admin_role))
        .map(normalize_role)
        .transpose()?;
    let disabled = req.disabled.or(req.enabled.map(|enabled| !enabled));
    let hash = if let Some(password) = req.password {
        if !storage::valid_password(&password) {
            return Err(ApiError::bad("Use a password of 8–1024 bytes"));
        }
        Some(hash_password(password).await?)
    } else {
        None
    };
    let _write = state.peers.writes.lock().await;
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let mut updated: User = sqlx::query_as(&format!(
        "UPDATE users SET role = coalesce(?, role), password_hash = coalesce(?, password_hash),
         disabled = coalesce(?, disabled) WHERE id = ? RETURNING {USER_COLUMNS}"
    ))
    .bind(role)
    .bind(&hash)
    .bind(disabled)
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::missing("User not found"))?;
    updated.totp_enabled = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM user_totp_secrets WHERE user_id = ? AND enabled = 1)",
    )
    .bind(&updated.id)
    .fetch_one(&mut *tx)
    .await?;
    if action != "user.reset-password" {
        let administrators: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM users WHERE role = 'admin' AND disabled = 0)",
        )
        .fetch_one(&mut *tx)
        .await?;
        if !administrators {
            return Err(ApiError::conflict(
                "Keep at least one enabled administrator",
            ));
        }
    }
    let revoke = hash.is_some() || updated.disabled;
    if revoke {
        sqlx::query("DELETE FROM sessions WHERE user_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
    }
    storage::audit(&mut tx, &admin.0, action, &id).await?;
    tx.commit().await?;
    if revoke {
        state.signal.revoke_user(&id);
    }
    Ok(Json(user_json(updated)))
}

fn user_json(user: User) -> Value {
    json!({
        "id": user.id, "username": user.username,
        "role": user.role, "is_admin": user.role == "admin",
        "disabled": user.disabled, "enabled": !user.disabled,
        "totp_enabled": user.totp_enabled,
        "created_at": user.created_at, "created_at_unix": user.created_at,
    })
}

fn admin_role(is_admin: bool) -> &'static str {
    if is_admin { "admin" } else { "member" }
}

fn normalize_role(role: &str) -> ApiResult<&'static str> {
    match role {
        "admin" => Ok("admin"),
        "member" | "user" => Ok("member"),
        _ => Err(ApiError::bad("Role must be admin or member")),
    }
}

#[derive(Default, Deserialize)]
struct InviteRequest {
    #[serde(alias = "max_uses")]
    uses: Option<u32>,
    ttl_hours: Option<u32>,
    note: Option<String>,
}

async fn create_invite(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Json(req): Json<InviteRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let uses = req.uses.unwrap_or(storage::DEFAULT_INVITE_USES);
    let hours = req.ttl_hours.unwrap_or(storage::DEFAULT_INVITE_HOURS);
    if uses == 0 || hours == 0 {
        return Err(ApiError::bad("Uses and TTL hours must be positive"));
    }
    let mut tx = state.db.begin().await?;
    let invite = storage::create_invite(&mut tx, &admin.0, uses, hours, req.note).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(invite_json(invite))))
}

async fn invites(Extract(state): Extract<Arc<State>>, _: Admin) -> ApiResult<Json<Vec<Value>>> {
    let invites: Vec<Invite> = sqlx::query_as(
        "SELECT code, remaining_uses, expires_at, max_uses, note FROM invites
         WHERE expires_at > ? ORDER BY expires_at, code",
    )
    .bind(now())
    .fetch_all(&state.db)
    .await?;
    Ok(Json(invites.into_iter().map(invite_json).collect()))
}

fn invite_json(invite: Invite) -> Value {
    let max_uses = invite.max_uses.unwrap_or(invite.remaining_uses.max(1));
    let mut value = json!({
        "code": invite.code, "max_uses": max_uses,
        "used_count": max_uses - invite.remaining_uses,
        "remaining_uses": invite.remaining_uses, "expires_at": invite.expires_at,
        "expires_at_unix": invite.expires_at,
    });
    if let Some(note) = invite.note {
        value["note"] = json!(note);
    }
    value
}

async fn delete_invite(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Path(code): Path<String>,
) -> ApiResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    let removed = sqlx::query("DELETE FROM invites WHERE code = ?")
        .bind(code)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if removed == 0 {
        return Err(ApiError::missing("Invite not found"));
    }
    storage::audit(&mut tx, &admin.0, "invite.delete", "").await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct AuditPage {
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn audit_logs(
    Extract(state): Extract<Arc<State>>,
    _: Admin,
    Query(page): Query<AuditPage>,
) -> ApiResult<([(&'static str, String); 1], Json<Vec<Value>>)> {
    let mut tx = state.db.begin().await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_logs")
        .fetch_one(&mut *tx)
        .await?;
    let entries: Vec<Audit> = sqlx::query_as(
        "WITH page AS (
             SELECT id, actor, action, target, created_at,
                    CASE WHEN action = 'device.delete' AND json_valid(target) THEN target END AS deleted_device
             FROM audit_logs ORDER BY id DESC LIMIT ? OFFSET ?
         )
         SELECT logs.id, logs.actor, actor.username AS actor_username, logs.action,
                coalesce(json_extract(logs.deleted_device, '$.id'), logs.target) AS target,
                coalesce(target_user.username, json_extract(logs.deleted_device, '$.name'),
                         nullif(device.name, '')) AS target_name,
                logs.created_at
         FROM page AS logs
         LEFT JOIN users AS actor ON actor.id = logs.actor
         LEFT JOIN users AS target_user ON target_user.id = logs.target AND logs.action NOT GLOB 'device.*'
         LEFT JOIN devices AS device ON device.peer_id = logs.target AND logs.action GLOB 'device.*'
         ORDER BY logs.id DESC",
    )
    .bind(page.limit.unwrap_or(200).min(1000))
    .bind(page.offset.unwrap_or(0))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let entries = entries.into_iter().map(|entry| {
        let mut value = json!({
            "id": entry.id.to_string(), "actor": entry.actor_username.as_deref().unwrap_or(&entry.actor),
            "action": entry.action, "target": entry.target, "target_name": entry.target_name,
            "detail": audit_detail(&entry.action),
            "created_at": entry.created_at, "created_at_unix": entry.created_at,
        });
        if let Some(username) = entry.actor_username {
            value["actor_user_id"] = json!(entry.actor);
            value["actor_username"] = json!(username);
        }
        value
    }).collect();
    Ok(([("x-total-count", total.to_string())], Json(entries)))
}

fn audit_detail(action: &str) -> Option<&'static str> {
    Some(match action {
        "user.create" => "创建用户",
        "user.update" => "更新用户信息",
        "user.reset-password" | "admin.reset-password" => "重置密码并撤销会话",
        "user.role" => "修改用户角色",
        "admin.initialize" => "初始化管理员",
        "auth.login" => "登录",
        "auth.logout" => "退出登录",
        "auth.register" => "注册账号",
        "auth.totp.enable" => "启用两步验证",
        "auth.totp.disable" => "停用两步验证",
        "device.delete" => "移除设备",
        "relay.disconnect" => "断开中继会话",
        "relay.tcp.start" => "建立 TCP 中继会话",
        "relay.tcp.end" => "结束 TCP 中继会话",
        "relay.udp.start" => "建立 UDP 中继会话",
        "relay.udp.end" => "结束 UDP 中继会话",
        "relay.ws.start" => "建立 WS 中继会话",
        "relay.ws.end" => "结束 WS 中继会话",
        "invite.create" => "生成邀请码",
        "invite.delete" => "删除邀请码",
        "settings.update" => "更新系统设置",
        _ => return None,
    })
}

async fn get_settings(Extract(state): Extract<Arc<State>>, _: Admin) -> ApiResult<Json<Settings>> {
    Ok(Json(storage::settings(&state.db).await?))
}

async fn set_settings(
    Extract(state): Extract<Arc<State>>,
    admin: Admin,
    Json(settings): Json<Settings>,
) -> ApiResult<Json<Settings>> {
    let mbps = u64::from(settings.relay_max_mbps_per_session);
    if !(1..=storage::MAX_RELAY_MBPS).contains(&mbps) {
        return Err(ApiError::bad("Relay rate must be 1–100000 Mbps"));
    }
    let _write = state.settings_write.lock().await;
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE settings SET allow_register = ?, relay_max_mbps_per_session = ? WHERE id = 1",
    )
    .bind(settings.allow_register)
    .bind(settings.relay_max_mbps_per_session)
    .execute(&mut *tx)
    .await?;
    storage::audit(&mut tx, &admin.0, "settings.update", "").await?;
    tx.commit().await?;
    state.relay.max_mbps.store(mbps, Relaxed);
    Ok(Json(settings))
}
