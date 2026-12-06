use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use clap::{Parser, ValueEnum};
use kfr_protocol::extensions::media::MEDIA_ALPN;
use kfr_server::{
    api,
    relay::{self, RelayConfig, RelayNodeDescriptor, RelayRegistry},
    signal::{RelayEndpointInfo, RelayTickets, SignalService},
    storage::{ServerStorage, SqliteStorage},
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::server::ParsedCertificate;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Mode {
    All,
    Signal,
    Relay,
}

#[derive(Parser)]
#[command(version, about)]
struct Args {
    #[arg(long, value_enum, default_value = "all")]
    mode: Mode,
    #[arg(long, default_value = "127.0.0.1:4432")]
    api_bind: SocketAddr,
    #[arg(long, default_value = "0.0.0.0:4433")]
    relay_bind: SocketAddr,
    /// 对外通告的中转 QUIC 地址（默认回用 --relay-bind）。
    #[arg(long)]
    relay_public_addr: Option<String>,
    #[arg(long, default_value = "sqlite://kfrs.db")]
    database_url: String,
    #[arg(long, env = "KFR_ADMIN_TOKEN", hide_env_values = true)]
    admin_token: Option<String>,
    /// Explicitly allow unauthenticated operator management routes on loopback only (dev only).
    #[arg(long)]
    allow_insecure_local_admin: bool,
    /// Allow public self-registration via POST /api/v1/auth/register (disabled by default).
    #[arg(long)]
    allow_public_register: bool,
    /// Optional invite code allowing self-registration via POST /api/v1/auth/register.
    #[arg(long, env = "KFR_INVITE_CODE", hide_env_values = true)]
    invite_code: Option<String>,
    #[arg(long)]
    relay_cert: Option<PathBuf>,
    #[arg(long)]
    relay_key: Option<PathBuf>,
    /// 单中转会话带宽上限（kbps，0 表示仅受票据上限约束）。
    #[arg(long, default_value_t = 0)]
    relay_max_kbps_per_session: u64,
    /// 单中转会话无活动空闲回收超时（秒）。
    #[arg(long, default_value_t = 30)]
    relay_idle_timeout_secs: u64,
    /// 额外候选 Relay 节点（格式 `addr|spki_hex|region|latency_ms`，可重复传入）。
    #[arg(long = "relay-node")]
    relay_nodes: Vec<String>,
    /// 可选 L3 TCP/TLS 443 回退通道监听地址（适用于 UDP 被严格拦截的防火墙环境）。
    #[arg(long)]
    tls_fallback_bind: Option<SocketAddr>,
    /// Print the selected services and exit without opening sockets or SQLite.
    #[arg(long)]
    dry_run: bool,
}

fn parse_relay_nodes(raw: &[String]) -> Result<Vec<RelayNodeDescriptor>> {
    let mut out = Vec::with_capacity(raw.len());
    for (idx, item) in raw.iter().enumerate() {
        let parts: Vec<&str> = item.split('|').collect();
        ensure!(
            (2..=4).contains(&parts.len()),
            "invalid --relay-node '{item}': expected addr|spki_hex[|region[|latency_ms]]"
        );
        let addr_str = parts[0].trim();
        let parsed_addr: SocketAddr = addr_str
            .parse()
            .with_context(|| format!("invalid --relay-node socket address '{addr_str}'"))?;
        ensure!(
            !parsed_addr.ip().is_unspecified() && parsed_addr.port() != 0,
            "invalid --relay-node address '{addr_str}': must not be wildcard or port 0"
        );
        let spki = parts[1].trim().to_ascii_lowercase();
        ensure!(
            spki.len() == 64 && spki.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid --relay-node SPKI fingerprint '{spki}': expected 64 hex characters"
        );
        let region = parts
            .get(2)
            .copied()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("default")
            .to_owned();
        let latency_hint_ms = if let Some(raw_ms) = parts.get(3).filter(|s| !s.trim().is_empty()) {
            raw_ms
                .trim()
                .parse::<u32>()
                .with_context(|| format!("invalid --relay-node latency_ms '{raw_ms}'"))?
        } else {
            50
        };
        out.push(RelayNodeDescriptor {
            node_id: format!("relay-{}", idx + 1),
            relay_addr: parsed_addr.to_string(),
            relay_spki_pin_hex: spki,
            region,
            healthy: true,
            active_sessions: 0,
            max_sessions: 1024,
            latency_hint_ms,
        });
    }
    Ok(out)
}

fn relay_config(args: &Args) -> Result<(quinn::ServerConfig, Arc<rustls::ServerConfig>, RelayEndpointInfo)> {
    let cert = args
        .relay_cert
        .as_ref()
        .context("live relay mode requires --relay-cert (PEM certificate chain)")?;
    let key = args
        .relay_key
        .as_ref()
        .context("live relay mode requires --relay-key (PEM private key)")?;
    let cert = CertificateDer::pem_file_iter(cert)
        .context("opening relay certificate chain")?
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("reading relay certificate chain")?;
    let leaf = cert
        .first()
        .context("relay certificate chain must contain at least one certificate")?;
    let parsed = ParsedCertificate::try_from(leaf)
        .map_err(|e| anyhow::anyhow!("parsing relay X.509 certificate: {e}"))?;
    let spki_digest = ring::digest::digest(
        &ring::digest::SHA256,
        parsed.subject_public_key_info().as_ref(),
    );
    let relay_spki_pin_hex: String = spki_digest
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let relay_addr_raw = args
        .relay_public_addr
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| args.relay_bind.to_string());
    let relay_addr = if matches!(args.mode, Mode::All) {
        let parsed_relay_addr: SocketAddr = relay_addr_raw.parse().with_context(|| {
            format!(
                "invalid --relay-public-addr '{relay_addr_raw}': must be an explicit IP:port socket address"
            )
        })?;
        ensure!(
            !parsed_relay_addr.ip().is_unspecified() && parsed_relay_addr.port() != 0,
            "relay public address '{parsed_relay_addr}' must not be an unspecified wildcard address; pass --relay-public-addr <IP:PORT>"
        );
        parsed_relay_addr.to_string()
    } else {
        relay_addr_raw
    };
    let key = PrivateKeyDer::from_pem_file(key).context("reading relay private key")?;
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(cert, key)
    .context("configuring relay TLS identity")?;
    let fallback_tls = Arc::new(tls.clone());
    tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
    let server_cfg = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls)?,
    ));
    Ok((
        server_cfg,
        fallback_tls,
        RelayEndpointInfo {
            relay_addr,
            relay_spki_pin_hex,
        },
    ))
}

async fn serve_api(
    args: &Args,
    storage: Arc<dyn ServerStorage>,
    tickets: RelayTickets,
    relay_info: RelayEndpointInfo,
    relay_registry: RelayRegistry,
    extra_nodes: Vec<RelayNodeDescriptor>,
) -> Result<()> {
    let admin_token = args.admin_token.clone();
    ensure!(
        admin_token
            .as_ref()
            .is_none_or(|token| !token.trim().is_empty()),
        "--admin-token must not be empty"
    );
    if admin_token.is_none() {
        ensure!(
            args.api_bind.ip().is_loopback() && args.allow_insecure_local_admin,
            "management API requires --admin-token / KFR_ADMIN_TOKEN (or --allow-insecure-local-admin on loopback for dev)"
        );
        tracing::warn!(
            "loopback management API has no operator token (--allow-insecure-local-admin); do NOT expose via reverse proxy"
        );
    }
    let router = api::router_with_relay_registry(
        storage.clone(),
        SignalService::new(storage, tickets),
        admin_token,
        api::AuthPolicy {
            allow_public_register: args.allow_public_register,
            invite_code: args.invite_code.clone(),
        },
        relay_info,
        relay_registry,
        extra_nodes,
    );
    let listener = tokio::net::TcpListener::bind(args.api_bind)
        .await
        .context("binding HTTP API")?;
    tracing::info!(addr = %listener.local_addr()?, "HTTP API listening");
    axum::serve(listener, router)
        .await
        .context("serving HTTP API")
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    if args.dry_run {
        println!(
            "mode={:?} api_bind={} relay_bind={} (dry run)",
            args.mode, args.api_bind, args.relay_bind
        );
        return Ok(());
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let tickets = RelayTickets::new(args.mode == Mode::All);
    let relay_registry = RelayRegistry::new();
    let extra_nodes = parse_relay_nodes(&args.relay_nodes)?;
    let relay_cfg = RelayConfig {
        max_kbps_per_session: args.relay_max_kbps_per_session,
        idle_timeout: Duration::from_secs(args.relay_idle_timeout_secs.max(5)),
        ..RelayConfig::default()
    };
    match args.mode {
        Mode::All => {
            let (config, fallback_tls, relay_info) = relay_config(&args)?;
            let storage = Arc::new(SqliteStorage::connect(&args.database_url).await?);
            storage.ensure_default_tenant().await?;
            let storage_dyn: Arc<dyn ServerStorage> = storage;
            let fallback_storage = storage_dyn.clone();
            let fallback_tickets = tickets.clone();
            let fallback_registry = relay_registry.clone();
            let fallback_bind = args.tls_fallback_bind;
            let fallback_task = async move {
                if let Some(addr) = fallback_bind {
                    let server = kfr_server::extensions::tls_fallback::TlsFallbackServer::bind(
                        addr,
                        fallback_tls,
                        fallback_tickets,
                        Some(fallback_storage),
                        relay_cfg,
                        fallback_registry,
                    )
                    .await?;
                    server.serve().await
                } else {
                    std::future::pending::<Result<()>>().await
                }
            };
            tokio::try_join!(
                serve_api(
                    &args,
                    storage_dyn.clone(),
                    tickets.clone(),
                    relay_info,
                    relay_registry.clone(),
                    extra_nodes,
                ),
                relay::serve_with_options(
                    args.relay_bind,
                    config,
                    tickets.clone(),
                    Some(storage_dyn),
                    relay_cfg,
                    relay_registry.clone(),
                ),
                fallback_task
            )?;
        }
        Mode::Signal => {
            let storage = Arc::new(SqliteStorage::connect(&args.database_url).await?);
            storage.ensure_default_tenant().await?;
            serve_api(
                &args,
                storage,
                tickets,
                RelayEndpointInfo::default(),
                relay_registry,
                extra_nodes,
            )
            .await?;
        }
        Mode::Relay => {
            let (config, _, _) = relay_config(&args)?;
            tracing::warn!(
                "standalone relay has no ticket issuer; use --mode all to relay sessions"
            );
            relay::serve_with_options(
                args.relay_bind,
                config,
                tickets,
                None,
                relay_cfg,
                relay_registry,
            )
            .await?;
        }
    }
    Ok(())
}
