mod admin;
mod api;
mod auth;
mod cli;
mod compat;
mod identity;
pub mod relay;
pub mod rendezvous;
mod storage;
mod tls;
pub mod wire;

use std::{
    path::Path,
    sync::{Arc, atomic::Ordering::Relaxed},
};

use anyhow::Result;
use axum::Router;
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
}

pub struct State {
    pub db: SqlitePool,
    pub relay: Arc<Relay>,
    pub peers: Arc<Peers>,
    identity: Arc<Identity>,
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
        let info = ServerInfo {
            api_url: url.as_str().trim_end_matches('/').into(),
            bootstrap_url: url.join("api/v1/bootstrap")?.to_string(),
            admin_url: url.join("admin")?.to_string(),
            id_server: format!("{host}:{}", ports.id),
            relay_server: format!("{host}:{}", ports.relay),
            public_key: identity.public_key.clone(),
            ports,
        };
        sqlx::query("INSERT INTO settings(id, relay_max_mbps_per_session) VALUES (1, ?) ON CONFLICT(id) DO NOTHING")
            .bind(max_mbps as u32).execute(&db).await?;
        let settings = storage::settings(&db).await?;
        let relay = Arc::new(Relay::new(max_mbps));
        relay
            .max_mbps
            .store(u64::from(settings.relay_max_mbps_per_session), Relaxed);
        Ok(Arc::new(Self {
            db,
            relay,
            peers: Arc::new(Peers::default()),
            identity,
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
