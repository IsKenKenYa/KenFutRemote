use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use kfr_daemon::backend::apollo::ApolloBackend;
use kfr_daemon::backend::sunshine_macos::SunshineMacosBackend;
use kfr_daemon::backend::{HostPortFamily, HostStreamBackend};
use kfr_daemon::modules::lan_direct::{
    BootstrapVerifier, LAN_DIRECT_PORT, LanDirectHostProfile, LanDirectServerConfig, TofuPinStore,
    bootstrap_lan_direct, default_identity_dir, load_identity_files, load_or_generate_identity,
    parse_spki_fingerprint, serve_lan_direct_with_sessions,
};
use kfr_daemon::modules::local_ipc::{DaemonIpcState, default_ipc_endpoint, serve_local_ipc};
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::lan_direct::LanBootstrapRequest;
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Platform {
    Auto,
    Windows,
    Macos,
}

impl Platform {
    fn device_platform(self) -> Result<DevicePlatform> {
        match self {
            Self::Windows => Ok(DevicePlatform::Windows),
            Self::Macos => Ok(DevicePlatform::Macos),
            Self::Auto => DevicePlatform::parse(std::env::consts::OS)
                .context("unsupported LAN Direct device platform"),
        }
    }

    fn backend(self) -> Result<Box<dyn HostStreamBackend>> {
        let host = "127.0.0.1";
        match (self, std::env::consts::OS) {
            (Self::Windows, _) | (Self::Auto, "windows") => Ok(Box::new(ApolloBackend::new(host)?)),
            (Self::Macos, _) | (Self::Auto, "macos") => {
                Ok(Box::new(SunshineMacosBackend::new(host)?))
            }
            (Self::Auto, os) => bail!("automatic host selection is not supported on {os}"),
        }
    }
}

#[derive(Parser)]
#[command(version, about = "Attach to the local KenFutRemote streaming host")]
struct Args {
    #[arg(long, value_enum, default_value = "auto")]
    platform: Platform,
    /// Planned QUIC relay address. M1 does not connect to it yet.
    #[arg(long)]
    relay_addr: Option<SocketAddr>,
    /// Print the attachment plan without opening a socket.
    #[arg(long)]
    dry_run: bool,
    /// Listen for LAN Direct bootstrap over QUIC. A bare IP uses UDP port 52888.
    /// If --lan-direct-cert/--lan-direct-key are omitted, a persistent Ed25519 self-signed
    /// TLS 1.3 identity is auto-generated in --lan-direct-identity-dir.
    #[arg(long, group = "lan_direct_mode", value_parser = lan_direct_addr)]
    lan_direct_bind: Option<SocketAddr>,
    /// Six-digit bootstrap passcode for the LAN Direct host or client (prefer KFR_LAN_DIRECT_PASSCODE env or --lan-direct-passcode-file).
    #[arg(
        long,
        env = "KFR_LAN_DIRECT_PASSCODE",
        hide_env_values = true,
        value_name = "6-DIGITS",
        value_parser = six_digit_passcode,
        requires = "lan_direct_mode"
    )]
    lan_direct_passcode: Option<String>,
    /// Protected file containing the 6-digit passcode (recommended for unattended services so passcode never appears in argv/task XML).
    #[arg(long, value_name = "FILE", requires = "lan_direct_bind")]
    lan_direct_passcode_file: Option<PathBuf>,
    /// Start LAN Direct listener with incoming assistance disabled until explicitly opted in via local IPC.
    #[arg(long, requires = "lan_direct_bind")]
    lan_direct_start_disabled: bool,
    /// Optional path to the host's PEM certificate chain (auto-generated if omitted).
    #[arg(long, value_name = "PEM", requires = "lan_direct_bind", requires = "lan_direct_key")]
    lan_direct_cert: Option<PathBuf>,
    /// Optional path to the host's PEM private key (auto-generated if omitted).
    #[arg(long, value_name = "PEM", requires = "lan_direct_bind", requires = "lan_direct_cert")]
    lan_direct_key: Option<PathBuf>,
    /// Directory for auto-generated persistent LAN Direct TLS identity when cert/key are omitted.
    #[arg(long, value_name = "DIR", requires = "lan_direct_bind")]
    lan_direct_identity_dir: Option<PathBuf>,
    /// OS-native local IPC endpoint (Named Pipe on Windows, Unix Domain Socket on macOS/Linux).
    #[arg(long, value_name = "ENDPOINT", requires = "lan_direct_bind")]
    ipc_endpoint: Option<String>,
    /// Disable the local IPC server (useful for isolated tests or custom supervision).
    #[arg(long, requires = "lan_direct_bind")]
    no_ipc: bool,
    /// Serve standalone bootstrap without checking for a local streaming host.
    #[arg(long, requires = "lan_direct_bind")]
    skip_host_check: bool,
    /// Run a LAN Direct bootstrap client. A bare IP uses UDP port 52888.
    #[arg(long, group = "lan_direct_mode", value_parser = lan_direct_addr,
        requires = "lan_direct_passcode", conflicts_with = "dry_run")]
    lan_direct_connect: Option<SocketAddr>,
    /// Require this previously verified SPKI SHA-256 pin when connecting.
    #[arg(long, value_name = "HEX", requires = "lan_direct_connect")]
    lan_direct_pin: Option<String>,
    /// Optional JSON file path to persist and verify TOFU SPKI pins automatically across CLI runs.
    #[arg(long, value_name = "JSON", requires = "lan_direct_connect", conflicts_with = "lan_direct_pin")]
    lan_direct_pin_store: Option<PathBuf>,
}

fn lan_direct_addr(value: &str) -> Result<SocketAddr, String> {
    value
        .parse::<SocketAddr>()
        .or_else(|_| {
            value
                .parse::<IpAddr>()
                .map(|ip| SocketAddr::new(ip, LAN_DIRECT_PORT))
        })
        .map_err(|_| "expected an IP address or socket address".to_owned())
}

fn six_digit_passcode(value: &str) -> Result<String, String> {
    if value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(value.to_owned())
    } else {
        Err("passcode must contain exactly six ASCII digits".into())
    }
}

fn device_name(platform: DevicePlatform) -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|name| !name.trim().is_empty())
        .or_else(|| {
            let output = Command::new("hostname").output().ok()?;
            let hostname = String::from_utf8(output.stdout).ok()?;
            let hostname = hostname.trim();
            (output.status.success() && !hostname.is_empty()).then(|| hostname.to_owned())
        })
        .unwrap_or_else(|| platform.as_str().to_owned())
}

async fn serve_bootstrap(
    args: &Args,
    bind: SocketAddr,
    platform: DevicePlatform,
    gamestream_port: u16,
) -> Result<()> {
    let identity = match (&args.lan_direct_cert, &args.lan_direct_key) {
        (Some(cert), Some(key)) => load_identity_files(cert, key)?,
        _ => {
            let dir = args
                .lan_direct_identity_dir
                .clone()
                .unwrap_or_else(default_identity_dir);
            load_or_generate_identity(&dir)?
        }
    };
    let spki_hex = identity.fingerprint_hex();
    let config = LanDirectServerConfig::new(identity.cert_chain, identity.private_key)?;
    let host = LanDirectHostProfile {
        display_name: device_name(platform),
        platform,
        gamestream_port,
    };
    let passcode = if let Some(path) = args.lan_direct_passcode_file.as_ref() {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading LAN Direct passcode file {}", path.display()))?;
        let trimmed = raw.trim().to_owned();
        six_digit_passcode(&trimmed).map_err(anyhow::Error::msg)?
    } else {
        args.lan_direct_passcode
            .clone()
            .context("missing LAN Direct passcode (--lan-direct-passcode / KFR_LAN_DIRECT_PASSCODE / --lan-direct-passcode-file)")?
    };
    let mut verifier_inner = BootstrapVerifier::new(&passcode)?;
    if args.lan_direct_start_disabled {
        verifier_inner.set_incoming_enabled(false);
    }
    let verifier = Arc::new(Mutex::new(verifier_inner));
    let authorized_sessions = Arc::new(Mutex::new(VecDeque::new()));
    let shutdown = Arc::new(Notify::new());
    let cert_path_str = identity.cert_path.to_string_lossy().into_owned();
    let key_path_str = identity.key_path.to_string_lossy().into_owned();

    let ipc_task = if !args.no_ipc {
        let ipc_ep = args
            .ipc_endpoint
            .clone()
            .unwrap_or_else(default_ipc_endpoint);
        let ipc_state = Arc::new(DaemonIpcState {
            bind_addr: bind,
            spki_sha256_hex: spki_hex.clone(),
            platform: platform.as_str().to_owned(),
            cert_path: cert_path_str,
            key_path: key_path_str,
            verifier: Arc::clone(&verifier),
            authorized_sessions: Arc::clone(&authorized_sessions),
            shutdown: Arc::clone(&shutdown),
        });
        Some(tokio::spawn(async move {
            if let Err(err) = serve_local_ipc(ipc_ep, ipc_state).await {
                tracing::warn!(%err, "local IPC server exited with error");
            }
        }))
    } else {
        None
    };

    tracing::info!(
        %bind,
        spki_sha256 = %spki_hex,
        cert = %identity.cert_path.display(),
        "LAN Direct host identity ready"
    );

    let shutdown_wait = Arc::clone(&shutdown);
    serve_lan_direct_with_sessions(
        bind,
        config,
        host,
        verifier,
        Some(authorized_sessions),
        async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    shutdown_wait.notify_waiters();
                }
                _ = shutdown_wait.notified() => {}
            }
        },
    )
    .await?;

    shutdown.notify_waiters();
    if let Some(handle) = ipc_task {
        let _ = handle.await;
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(endpoint) = args.lan_direct_connect {
        let mut pin_store = args
            .lan_direct_pin_store
            .as_deref()
            .map(TofuPinStore::load)
            .transpose()?;
        let pin = if let Some(ref store) = pin_store {
            store.pin(endpoint)
        } else {
            args.lan_direct_pin
                .as_deref()
                .map(parse_spki_fingerprint)
                .transpose()?
        };
        let platform = args.platform.device_platform()?;
        let request = LanBootstrapRequest {
            passcode: args
                .lan_direct_passcode
                .context("missing LAN Direct passcode")?,
            client_device_id: device_name(platform),
            client_platform: platform,
            client_display_name: None,
            client_ed25519_pub_hex: None,
            pair_permanently: false,
            auth_timestamp_unix: None,
            auth_nonce_hex: None,
            auth_signature_hex: None,
        };
        let (response, fingerprint) =
            bootstrap_lan_direct(endpoint, pin, &request, Duration::from_secs(5)).await?;
        if let (Some(store), Some(store_path)) =
            (pin_store.as_mut(), args.lan_direct_pin_store.as_deref())
        {
            store.record(endpoint, fingerprint)?;
            store.save(store_path)?;
        }
        println!("{}", serde_json::to_string(&response)?);
        return Ok(());
    }
    if let Some(bind) = args.lan_direct_bind
        && args.skip_host_check
        && !args.dry_run
    {
        tracing_subscriber::fmt().init();
        return serve_bootstrap(
            &args,
            bind,
            args.platform.device_platform()?,
            HostPortFamily::default().http,
        )
        .await;
    }

    let backend = args.platform.backend()?;
    let platform = backend.platform().as_str();
    let local_http = backend.host().addr(backend.ports().http);
    if args.dry_run {
        let relay = args
            .relay_addr
            .map_or_else(|| "none".to_owned(), |addr| addr.to_string());
        println!("platform={platform} local_http={local_http} relay_addr={relay}");
        return Ok(());
    }

    tracing_subscriber::fmt().init();
    backend.check_ready().await?;
    tracing::info!(platform, %local_http, relay_addr = ?args.relay_addr, "local host listener ready; relay is not attached");
    if let Some(bind) = args.lan_direct_bind {
        return serve_bootstrap(&args, bind, backend.platform(), backend.ports().http).await;
    }
    tokio::signal::ctrl_c()
        .await
        .context("waiting for shutdown signal")
}
