use std::{net::Ipv4Addr, sync::Arc};

use axum::{
    Json,
    extract::{Query, State as Extract},
    http::header,
    response::IntoResponse,
};
use data_encoding::HEXLOWER;
use ring::digest;
use serde::{Deserialize, Serialize};

use crate::{
    State,
    api::{ApiError, ApiResult, Authenticated},
    storage::valid_peer_id,
};

pub(crate) const PEERS_ENV: &str = "KFR_EASYTIER_PEERS";
const APOLLO_HTTPS_PORT: u16 = 47984;
const APOLLO_HTTP_PORT: u16 = 47989;

#[derive(Deserialize)]
pub(crate) struct MeshQuery {
    peer_id: Option<String>,
}

#[derive(Serialize)]
struct MeshConfig<'a> {
    network_name: String,
    network_secret: String,
    mesh_ipv4: Option<Ipv4Addr>,
    peers: &'a [String],
    apollo_https_port: u16,
    apollo_http_port: u16,
}

pub(crate) async fn config(
    Extract(state): Extract<Arc<State>>,
    auth: Authenticated,
    Query(query): Query<MeshQuery>,
) -> ApiResult<impl IntoResponse> {
    let mesh_ipv4 = match query.peer_id.as_deref() {
        Some(id) if valid_peer_id(id) => Some(mesh_ipv4(id)),
        Some(_) => return Err(ApiError::bad("Invalid device ID")),
        None => None,
    };
    let tag = state.identity.mesh_digest(&auth.user.id);
    let (name, secret) = tag.as_ref().split_at(8);
    let config = MeshConfig {
        network_name: format!("kfr-u-{}", HEXLOWER.encode(name)),
        network_secret: HEXLOWER.encode(&secret[..16]),
        mesh_ipv4,
        peers: &state.easytier_peers,
        apollo_https_port: APOLLO_HTTPS_PORT,
        apollo_http_port: APOLLO_HTTP_PORT,
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(config)).into_response())
}

pub(crate) fn parse_peers(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|peer| !peer.is_empty())
        .map(str::to_owned)
        .collect()
}

fn mesh_ipv4(id: &str) -> Ipv4Addr {
    let hash = digest::digest(&digest::SHA256, id.as_bytes());
    let bytes = hash.as_ref();
    let number = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let [high, low] = ((number % 65_533 + 2) as u16).to_be_bytes();
    Ipv4Addr::new(10, 144, high, low)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_relay_peers_are_trimmed_and_empty_entries_are_ignored() {
        assert!(parse_peers(" , ").is_empty());
        assert_eq!(
            parse_peers("tcp://example.test:11010, , udp://example.test:11011 "),
            ["tcp://example.test:11010", "udp://example.test:11011"],
        );
    }
}
