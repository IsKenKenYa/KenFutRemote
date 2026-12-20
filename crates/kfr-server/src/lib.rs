mod admin;
mod api;
mod auth;
mod cli;
mod compat;
mod identity;
mod mesh;
pub mod relay;
pub mod relay_ws;
pub mod rendezvous;
mod signal_ws;
mod storage;
mod stun;
mod tls;
pub mod udp_relay;
pub mod wire;

use std::{
    path::Path,
    sync::{Arc, atomic::Ordering::Relaxed},
};

use anyhow::{Context, Result, ensure};
use axum::Router;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use data_encoding::HEXLOWER;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tokio::{sync::Mutex, time::Instant};

use identity::{Identity, token_hash};
use relay::Relay;
use rendezvous::Peers;

pub use cli::run;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Deserialize, Serialize)]
pub struct Ports {
    pub http: u16,
    pub id: u16,
    pub nat: u16,
    pub relay: u16,
    #[serde(default = "default_udp_relay_port")]
    pub udp_relay: u16,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ServerInfo {
    pub api_url: String,
    pub bootstrap_url: String,
    pub admin_url: String,
    pub id_server: String,
    pub relay_server: String,
    pub public_key: String,
    pub ports: Ports,
    #[serde(default)]
    pub signal_ws_url: String,
    #[serde(default)]
    pub derp_ws_url: String,
    #[serde(default)]
    pub udp_relay_addr: String,
    #[serde(default)]
    pub stun_addr: String,
    #[serde(default)]
    pub access_code: String,
}

pub fn encode_access_code(bootstrap_url: &str, public_key: &str) -> String {
    let url = serde_json::Value::String(bootstrap_url.into());
    let fp = HEXLOWER.encode(&token_hash(public_key));
    let payload = format!(r#"{{"u":{url},"fp":"{fp}"}}"#);
    format!("kfr://{}", URL_SAFE_NO_PAD.encode(payload))
}

pub fn decode_access_code(code: &str) -> Result<(String, String)> {
    #[derive(Deserialize)]
    struct Payload {
        u: String,
        fp: String,
    }

    let payload = code
        .strip_prefix("kfr://")
        .context("invalid access code prefix")?;
    let payload = URL_SAFE_NO_PAD
        .decode(payload)
        .context("invalid access code base64")?;
    let Payload { u, fp } = serde_json::from_slice(&payload).context("invalid access code JSON")?;
    let url = url::Url::parse(&u).context("invalid bootstrap URL in access code")?;
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.host().is_some(),
        "invalid bootstrap URL in access code"
    );
    ensure!(
        fp.len() == 64 && HEXLOWER.decode(fp.as_bytes()).is_ok(),
        "invalid access code fingerprint"
    );
    Ok((u, fp))
}

pub struct State {
    pub db: SqlitePool,
    pub relay: Arc<Relay>,
    pub relay_ws: Arc<relay_ws::RelayWs>,
    pub peers: Arc<Peers>,
    pub signal: Arc<signal_ws::SignalHub>,
    pub udp_relay: Arc<udp_relay::UdpRelay>,
    identity: Arc<Identity>,
    easytier_peers: Vec<String>,
    admin_token_hash: Vec<u8>,
    settings_write: Mutex<()>,
    started: Instant,
    info: ServerInfo,
}

impl State {
    pub async fn open(
        dir: &Path,
        public_host: &str,
        ports: Ports,
        tls: bool,
        max_mbps: u64,
        admin_token: &str,
    ) -> Result<Arc<Self>> {
        anyhow::ensure!(
            (1..=storage::MAX_RELAY_MBPS).contains(&max_mbps),
            "relay rate out of range"
        );
        let db = storage::open(dir, true).await?;
        let directory = dir.to_owned();
        let identity =
            Arc::new(tokio::task::spawn_blocking(move || Identity::load(&directory)).await??);
        let mut url = url::Url::parse(if tls {
            "https://localhost"
        } else {
            "http://localhost"
        })?;
        url.set_host(Some(public_host))?;
        url.set_port(Some(ports.http))
            .map_err(|()| anyhow::anyhow!("invalid public HTTP port"))?;
        let host = url
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("missing public host"))?;
        let bootstrap_url = url.join("api/v1/bootstrap")?.to_string();
        let ws_scheme = if tls { "wss" } else { "ws" };
        let info = ServerInfo {
            api_url: url.as_str().trim_end_matches('/').into(),
            access_code: encode_access_code(&bootstrap_url, &identity.public_key),
            bootstrap_url,
            admin_url: url.join("admin")?.to_string(),
            id_server: format!("{host}:{}", ports.id),
            relay_server: format!("{host}:{}", ports.relay),
            public_key: identity.public_key.clone(),
            signal_ws_url: format!("{ws_scheme}://{host}:{}{}", ports.http, signal_ws::PATH),
            derp_ws_url: format!("{ws_scheme}://{host}:{}{}", ports.http, relay_ws::PATH),
            udp_relay_addr: format!("{host}:{}", ports.udp_relay),
            stun_addr: format!("{host}:{}", ports.id),
            ports,
        };
        sqlx::query("INSERT INTO settings(id, relay_max_mbps_per_session) VALUES (1, ?) ON CONFLICT(id) DO NOTHING")
            .bind(max_mbps as u32).execute(&db).await?;
        let settings = storage::settings(&db).await?;
        let easytier_peers = match std::env::var(mesh::PEERS_ENV) {
            Ok(value) => mesh::parse_peers(&value),
            Err(std::env::VarError::NotPresent) => Vec::new(),
            Err(std::env::VarError::NotUnicode(_)) => {
                anyhow::bail!("KFR_EASYTIER_PEERS must be UTF-8")
            }
        };
        let relay = Arc::new(Relay::with_audit_db(max_mbps, db.clone()));
        relay
            .max_mbps
            .store(u64::from(settings.relay_max_mbps_per_session), Relaxed);
        let relay_ws = Arc::new(relay_ws::RelayWs::new(relay.max_mbps.clone(), db.clone()));
        let udp_relay = Arc::new(udp_relay::UdpRelay::with_audit_db(
            relay.max_mbps.clone(),
            db.clone(),
        ));
        Ok(Arc::new(Self {
            db,
            udp_relay,
            relay,
            relay_ws,
            peers: Arc::new(Peers::default()),
            signal: Arc::new(signal_ws::SignalHub::default()),
            identity,
            easytier_peers,
            admin_token_hash: token_hash(admin_token),
            settings_write: Mutex::new(()),
            started: Instant::now(),
            info,
        }))
    }

    pub fn info(&self) -> &ServerInfo {
        &self.info
    }

    pub fn rendezvous(&self, udp: tokio::net::UdpSocket) -> Arc<rendezvous::Rendezvous> {
        Arc::new(rendezvous::Rendezvous::new(
            udp,
            self.db.clone(),
            self.identity.clone(),
            self.peers.clone(),
            self.info.relay_server.clone(),
        ))
    }

    pub fn router(self: &Arc<Self>, web_admin_dir: Option<&Path>) -> Router {
        api::router(self.clone(), web_admin_dir)
    }
}

const fn default_udp_relay_port() -> u16 {
    21118
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOTSTRAP: &str = "https://example.test:21114/api/v1/bootstrap";
    const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn access_code_is_single_line_and_contains_the_known_fingerprint() {
        let code = encode_access_code(BOOTSTRAP, "abc");
        let encoded = code.strip_prefix("kfr://").unwrap();
        assert!(
            encoded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        );
        let payload = URL_SAFE_NO_PAD.decode(encoded).unwrap();
        assert_eq!(
            String::from_utf8(payload).unwrap(),
            format!(r#"{{"u":"{BOOTSTRAP}","fp":"{SHA256_ABC}"}}"#)
        );
        assert_eq!(
            decode_access_code(&code).unwrap(),
            (BOOTSTRAP.into(), SHA256_ABC.into())
        );
        for malformed in ["", "kfr://!", "kfr://e30", "kfr://e30="] {
            assert!(decode_access_code(malformed).is_err());
        }
    }

    #[test]
    fn legacy_admin_info_defaults_to_the_standard_udp_port() {
        let legacy = serde_json::json!({
            "api_url":"https://example.test:21114",
            "bootstrap_url":BOOTSTRAP,
            "admin_url":"https://example.test:21114/admin",
            "id_server":"example.test:21116",
            "relay_server":"example.test:21117",
            "public_key":"abc",
            "ports":{"http":21114,"nat":21115,"id":21116,"relay":21117}
        });
        let info: ServerInfo = serde_json::from_value(legacy).unwrap();
        assert_eq!(info.ports.udp_relay, 21118);
        assert_eq!(info.access_code, "");
        assert_eq!(info.signal_ws_url, "");
        assert_eq!(info.derp_ws_url, "");
        assert_eq!(info.udp_relay_addr, "");
        assert_eq!(info.stun_addr, "");
    }
}
