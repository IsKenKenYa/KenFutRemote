use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::Router;
use clap::{Parser, ValueEnum};
use tokio::net::TcpListener;

use kfr_server::{
    api,
    relay::{self, RelayConfig, RelayNodeDescriptor, RelayRegistry},
    signal::{RelayEndpointInfo, RelayTickets, SignalService},
    storage::{ServerStorage, SqliteStorage},
    tls::{self, TlsIdentity},
};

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
    /// 对外通告的中转 IP:port 或 wss:// 地址。WebSocket 地址启用端到端 QUIC 数据包中转。
    #[arg(long)]
    relay_public_addr: Option<String>,
    /// Generate and persist a self-signed HTTPS/WSS identity.
    #[arg(long, env = "KFR_TLS_AUTO", conflicts_with_all = ["tls_cert", "tls_key"])]
    tls_auto: bool,
    /// Public IP for certificate SANs and relay advertisement.
    #[arg(long, env = "KFR_PUBLIC_IP")]
    public_ip: Option<IpAddr>,
    #[arg(long, env = "KFR_TLS_CERT", requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    #[arg(long, env = "KFR_TLS_KEY", requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    /// Directory for the generated identity and admin token (default: ./data).
    #[arg(long, env = "KFR_DATA_DIR")]
    data_dir: Option<PathBuf>,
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
    /// 原生 TLS WebSocket 监听地址，例如 0.0.0.0:443。
    #[arg(long, alias = "tls-fallback-bind")]
    derp_bind: Option<SocketAddr>,
    /// Print the selected services and exit without opening sockets or SQLite.
    #[arg(long)]
    dry_run: bool,
    /// Print the stored access details and exit without opening sockets or SQLite.
    #[arg(long, requires = "tls_auto", conflicts_with = "dry_run")]
    show_access_info: bool,
}

impl Args {
    fn relay_address(&self) -> String {
        self.relay_public_addr
            .as_ref()
            .filter(|addr| !addr.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| {
                self.public_ip
                    .map_or(self.relay_bind, |ip| {
                        SocketAddr::new(ip, self.relay_bind.port())
                    })
                    .to_string()
            })
    }

    fn relay_settings(&self) -> RelayConfig {
        RelayConfig {
            max_kbps_per_session: self.relay_max_kbps_per_session,
            idle_timeout: Duration::from_secs(self.relay_idle_timeout_secs.max(5)),
            ..RelayConfig::default()
        }
    }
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

fn relay_info(
    args: &Args,
    relay_identity: &TlsIdentity,
    api_identity: Option<&TlsIdentity>,
) -> Result<RelayEndpointInfo> {
    let relay_addr_raw = args.relay_address();
    let mut identity = relay_identity;
    let relay_addr = if relay_addr_raw.starts_with("wss://") {
        let uri: hyper::Uri = relay_addr_raw
            .parse()
            .context("invalid WebSocket relay origin")?;
        ensure!(
            uri.host().is_some() && uri.path() == "/" && uri.query().is_none(),
            "relay WebSocket address must be a wss:// origin"
        );
        if let Some(api_identity) = api_identity
            && uri.port_u16().unwrap_or(443) == args.api_bind.port()
        {
            identity = api_identity;
        }
        relay_addr_raw
    } else if matches!(args.mode, Mode::All) {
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
    Ok(RelayEndpointInfo {
        relay_addr,
        relay_spki_pin_hex: identity.spki_sha256_hex.clone(),
    })
}

fn api_admin_token(args: &Args, data_dir: &Path) -> Result<Option<String>> {
    let admin_token = match &args.admin_token {
        Some(token) => Some(token.clone()),
        None if args.tls_auto => Some(tls::load_or_generate_admin_token(data_dir)?),
        None => None,
    };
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
    Ok(admin_token)
}

fn access_info(
    args: &Args,
    identity: &TlsIdentity,
    admin_token: Option<&str>,
    api_addr: SocketAddr,
    relay_port: Option<u16>,
    derp_port: Option<u16>,
) -> String {
    let host = args.public_ip.unwrap_or_else(|| {
        if !api_addr.ip().is_unspecified() {
            api_addr.ip()
        } else if api_addr.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        }
    });
    tls::format_access_info_box(
        SocketAddr::new(host, api_addr.port()),
        Some(&identity.spki_sha256_hex),
        admin_token,
        args.invite_code.as_deref(),
        relay_port,
        derp_port,
    )
}

async fn serve_api(
    listener: TcpListener,
    tls: Option<Arc<rustls::ServerConfig>>,
    router: Router,
) -> Result<()> {
    if let Some(config) = tls {
        tls::serve_https(listener, config, router).await
    } else {
        axum::serve(listener, router)
            .await
            .context("serving HTTP API")
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(
        args.public_ip.is_none_or(|ip| !ip.is_unspecified()),
        "--public-ip must be a specific IP address"
    );
    if args.dry_run {
        println!(
            "mode={:?} api_bind={} relay_bind={} (dry run)",
            args.mode, args.api_bind, args.relay_bind
        );
        return Ok(());
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let data_dir = args.data_dir.as_deref().unwrap_or(Path::new("./data"));
    if args.show_access_info {
        let identity = tls::load_pem_tls(
            &data_dir.join("tls/kfrs-cert.pem"),
            &data_dir.join("tls/kfrs-key.pem"),
        )?;
        let stored_token;
        let token = if let Some(token) = &args.admin_token {
            token
        } else {
            stored_token = std::fs::read_to_string(data_dir.join("admin-token"))
                .context("reading stored admin token")?;
            stored_token.trim()
        };
        println!(
            "{}",
            access_info(
                &args,
                &identity,
                Some(token),
                args.api_bind,
                (args.mode != Mode::Signal).then_some(args.relay_bind.port()),
                args.derp_bind.map(|addr| addr.port()),
            )
        );
        return Ok(());
    }
    let api_identity = if args.tls_auto {
        let mut ips = vec![args.api_bind.ip(), args.relay_bind.ip()];
        ips.extend(args.derp_bind.map(|addr| addr.ip()));
        Some(tls::load_or_generate_auto_tls(
            data_dir,
            args.public_ip,
            &ips,
        )?)
    } else if let (Some(cert), Some(key)) = (&args.tls_cert, &args.tls_key) {
        Some(tls::load_pem_tls(cert, key)?)
    } else {
        None
    };
    ensure!(
        args.derp_bind.is_none()
            || args.mode == Mode::All
            || (args.mode == Mode::Relay && api_identity.is_some()),
        "--derp-bind requires --mode all or --mode relay with HTTPS enabled"
    );
    let relay_override = match (&args.relay_cert, &args.relay_key, args.mode) {
        (_, _, Mode::Signal) | (None, None, _) => None,
        (Some(cert), Some(key), _) => Some(tls::load_pem_tls(cert, key)?),
        _ => anyhow::bail!("--relay-cert and --relay-key must be supplied together"),
    };
    let relay_identity = if args.mode == Mode::Signal {
        None
    } else {
        Some(relay_override.as_ref().or(api_identity.as_ref()).context(
            "live relay mode requires --relay-cert and --relay-key or an HTTPS TLS identity",
        )?)
    };
    let relay_info = relay_identity
        .map(|identity| relay_info(&args, identity, api_identity.as_ref()))
        .transpose()?
        .unwrap_or_default();
    let endpoint = relay_identity
        .map(|identity| relay::bind(args.relay_bind, identity.quic_config()?))
        .transpose()?;
    let tickets = RelayTickets::new(args.mode == Mode::All);
    let relay_registry = RelayRegistry::new();
    let extra_nodes = parse_relay_nodes(&args.relay_nodes)?;
    let relay_cfg = args.relay_settings();
    if args.mode == Mode::Relay {
        tracing::warn!("standalone relay has no ticket issuer; use --mode all to relay sessions");
        if api_identity.is_none() {
            let endpoint = endpoint.context("standalone relay endpoint is missing")?;
            return relay::serve_endpoint_with_options(
                endpoint,
                tickets,
                None,
                relay_cfg,
                relay_registry,
            )
            .await;
        }
    }

    let admin_token = api_admin_token(&args, data_dir)?;
    let storage = Arc::new(SqliteStorage::connect(&args.database_url).await?);
    storage.ensure_default_tenant().await?;
    let storage: Arc<dyn ServerStorage> = storage;
    let router = api::router_with_relay_registry(
        storage.clone(),
        SignalService::new(storage.clone(), tickets.clone()),
        admin_token.clone(),
        api::AuthPolicy {
            allow_public_register: args.allow_public_register,
            invite_code: args.invite_code.clone(),
        },
        relay_info,
        relay_registry.clone(),
        extra_nodes,
    )
    .layer(axum::Extension(relay_cfg));
    let listener = TcpListener::bind(args.api_bind)
        .await
        .context("binding API listener")?;
    let api_addr = listener.local_addr()?;
    let derp = if let Some(addr) = args.derp_bind {
        let identity = relay_identity.context("--derp-bind requires a relay TLS identity")?;
        let listener = TcpListener::bind(addr)
            .await
            .context("binding WebSocket TLS listener")?;
        Some((listener, identity.https_config()))
    } else {
        None
    };
    tracing::info!(addr = %api_addr, https = api_identity.is_some(), "API listening");
    if let Some(identity) = &api_identity {
        let relay_port = endpoint
            .as_ref()
            .map(quinn::Endpoint::local_addr)
            .transpose()?
            .map(|addr| addr.port());
        let derp_port = derp
            .as_ref()
            .map(|(listener, _)| listener.local_addr())
            .transpose()?
            .map(|addr| addr.port());
        println!(
            "{}",
            access_info(
                &args,
                identity,
                admin_token.as_deref(),
                api_addr,
                relay_port,
                derp_port,
            )
        );
    }
    tokio::try_join!(
        serve_api(
            listener,
            api_identity.as_ref().map(TlsIdentity::https_config),
            router.clone()
        ),
        async {
            if let Some((listener, config)) = derp {
                relay::derp::serve_tls(listener, config, router).await?;
            }
            Ok(())
        },
        async {
            if let Some(endpoint) = endpoint {
                let relay_storage = (args.mode == Mode::All).then_some(storage);
                relay::serve_endpoint_with_options(
                    endpoint,
                    tickets,
                    relay_storage,
                    relay_cfg,
                    relay_registry,
                )
                .await?;
            }
            Ok(())
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_ip_sets_default_relay_address_and_explicit_address_wins() {
        for (ip, expected) in [
            ("192.0.2.4", "192.0.2.4:5443"),
            ("2001:db8::4", "[2001:db8::4]:5443"),
        ] {
            let mut args =
                Args::try_parse_from(["kfrs", "--public-ip", ip, "--relay-bind", "0.0.0.0:5443"])
                    .unwrap();
            assert_eq!(args.relay_address(), expected);
            args.relay_public_addr = Some("wss://example.test:8443".into());
            assert_eq!(args.relay_address(), "wss://example.test:8443");
        }
    }
}
