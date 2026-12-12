use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, State as Extract},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{SqliteConnection, SqlitePool};

use crate::{
    State,
    api::{
        ApiError, ApiResult, Authenticated, Credentials, Heartbeat, authenticate, logout, save_heartbeat,
    },
    storage::valid_peer_id,
};

const MAX_BOOK_PEERS: i64 = 10_000;
const MAX_BOOK_PEER_BYTES: i64 = 1024 * 1024;

pub(crate) fn router() -> Router<Arc<State>> {
    Router::new()
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/sysinfo", post(sysinfo))
        .route("/ab/personal", get(address_book).post(update_book))
        .route("/ab/peers", get(paged_peers).post(paged_peers))
        .route("/ab/peer/add/{guid}", post(add_peer))
}

async fn login(
    Extract(state): Extract<Arc<State>>,
    Json(credentials): Json<Credentials>,
) -> ApiResult<Json<Value>> {
    let result = authenticate(&state, credentials).await?;
    let user = result.user;
    Ok(Json(json!({
        "type": if result.requires_totp { "tfa_check" } else { "access_token" },
        "tfa_type": if result.requires_totp { "totp" } else { "" },
        "totp_required": result.totp_required,
        "access_token": result.token.unwrap_or_default(),
        "user": { "id": user.id, "name": user.username, "display_name": user.username, "status": 1, "info": {}, "is_admin": user.role == "admin" },
    })))
}

async fn sysinfo(
    Extract(state): Extract<Arc<State>>,
    auth: Authenticated,
    Json(req): Json<Heartbeat>,
) -> ApiResult<&'static str> {
    save_heartbeat(&state, &auth, req).await?;
    Ok("SYSINFO_UPDATED")
}

#[derive(Default, Deserialize)]
struct AddressBook {
    peers: Option<Vec<Value>>,
    tags: Option<Vec<String>>,
    tag_colors: Option<Value>,
}

async fn address_book(
    Extract(state): Extract<Arc<State>>,
    auth: Authenticated,
) -> ApiResult<Json<Value>> {
    book(&state.db, &auth.user.id).await
}

async fn update_book(
    Extract(state): Extract<Arc<State>>,
    auth: Authenticated,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let payload = match payload.get("data") {
        Some(Value::String(data)) => serde_json::from_str(data),
        Some(data) => serde_json::from_value(data.clone()),
        None => serde_json::from_value::<AddressBook>(payload),
    }
    .map_err(|_| ApiError::bad("Invalid personal address book"))?;
    let id = &auth.user.id;
    if payload.peers.is_some() || payload.tags.is_some() || payload.tag_colors.is_some() {
        let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
        if let Some(peers) = payload.peers {
            if peers.len() > MAX_BOOK_PEERS as usize {
                return Err(ApiError::bad("Address book has too many peers"));
            }
            sqlx::query("DELETE FROM address_book_entries WHERE user_id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            for peer in peers {
                save_peer(&mut tx, id, &peer).await?;
            }
            check_size(&mut tx, id).await?;
        }
        let tags = payload.tags.map(|tags| json!(tags).to_string());
        let colors = payload.tag_colors.map(|colors| colors.to_string());
        sqlx::query(
            "INSERT INTO address_book_tags(user_id, tags_json, tag_colors_json)
             VALUES (?, coalesce(?, '[]'), coalesce(?, '{}')) ON CONFLICT(user_id) DO UPDATE
             SET tags_json = coalesce(?, tags_json), tag_colors_json = coalesce(?, tag_colors_json)"
        ).bind(id).bind(&tags).bind(&colors).bind(&tags).bind(&colors).execute(&mut *tx).await?;
        tx.commit().await?;
    }
    book(&state.db, id).await
}

async fn book(db: &SqlitePool, id: &str) -> ApiResult<Json<Value>> {
    let mut tx = db.begin().await?;
    let raw: Vec<String> = sqlx::query_scalar(
        "SELECT entry_json FROM address_book_entries WHERE user_id = ? ORDER BY peer_id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let metadata: Option<(String, String)> = sqlx::query_as(
        "SELECT tags_json, tag_colors_json FROM address_book_tags WHERE user_id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let peers = decode_entries(raw)?;
    let (tags, colors) = metadata.unwrap_or_else(|| ("[]".into(), "{}".into()));
    let tags: Value = serde_json::from_str(&tags).map_err(anyhow::Error::from)?;
    let colors: Value = serde_json::from_str(&colors).map_err(anyhow::Error::from)?;
    Ok(Json(json!({
        "guid": id, "name": "My address book", "peers": peers, "tags": tags, "tag_colors": colors,
        "data": json!({"peers": peers, "tags": tags, "tag_colors": colors}).to_string(),
    })))
}

#[derive(Deserialize)]
struct Page {
    ab: String,
    current: u32,
    #[serde(rename = "pageSize")]
    page_size: u32,
}

async fn paged_peers(
    Extract(state): Extract<Arc<State>>,
    auth: Authenticated,
    Query(page): Query<Page>,
) -> ApiResult<Json<Value>> {
    check_book(&auth, &page.ab)?;
    if page.current == 0 || !(1..=100).contains(&page.page_size) {
        return Err(ApiError::bad("Invalid address book page"));
    }
    let mut tx = state.db.begin().await?;
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT entry_json FROM address_book_entries WHERE user_id = ? ORDER BY peer_id LIMIT ? OFFSET ?"
    ).bind(&page.ab).bind(page.page_size).bind(i64::from(page.current - 1) * i64::from(page.page_size))
        .fetch_all(&mut *tx).await?;
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM address_book_entries WHERE user_id = ?")
            .bind(page.ab)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(Json(json!({"data": decode_entries(rows)?, "total": total})))
}

async fn add_peer(
    Extract(state): Extract<Arc<State>>,
    auth: Authenticated,
    Path(guid): Path<String>,
    Json(peer): Json<Value>,
) -> ApiResult<Json<Value>> {
    check_book(&auth, &guid)?;
    let mut tx = state.db.begin().await?;
    save_peer(&mut tx, &guid, &peer).await?;
    check_size(&mut tx, &guid).await?;
    tx.commit().await?;
    Ok(Json(peer))
}

fn check_book(auth: &Authenticated, guid: &str) -> ApiResult<()> {
    if auth.user.id != guid {
        return Err(ApiError::missing("Address book not found"));
    }
    Ok(())
}

fn decode_entries(rows: Vec<String>) -> ApiResult<Vec<Value>> {
    rows.into_iter()
        .map(|row| {
            serde_json::from_str(&row)
                .map_err(anyhow::Error::from)
                .map_err(ApiError::from)
        })
        .collect()
}

async fn save_peer(tx: &mut SqliteConnection, id: &str, peer: &Value) -> ApiResult<()> {
    let peer_id = peer["id"]
        .as_str()
        .filter(|id| valid_peer_id(id))
        .ok_or_else(|| ApiError::bad("Invalid address book peer ID"))?;
    sqlx::query(
        "INSERT INTO address_book_entries(user_id, peer_id, entry_json) VALUES (?, ?, ?)
         ON CONFLICT(user_id, peer_id) DO UPDATE SET entry_json = excluded.entry_json",
    )
    .bind(id)
    .bind(peer_id)
    .bind(peer.to_string())
    .execute(tx)
    .await?;
    Ok(())
}

async fn check_size(tx: &mut SqliteConnection, id: &str) -> ApiResult<()> {
    let (count, bytes): (i64, i64) = sqlx::query_as(
        "SELECT count(*), coalesce(sum(length(cast(entry_json AS BLOB))), 0)
         FROM address_book_entries WHERE user_id = ?",
    )
    .bind(id)
    .fetch_one(tx)
    .await?;
    if count > MAX_BOOK_PEERS || bytes > MAX_BOOK_PEER_BYTES {
        return Err(ApiError::bad(
            "Address book exceeds its entry or size limit",
        ));
    }
    Ok(())
}
