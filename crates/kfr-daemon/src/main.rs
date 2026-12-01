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
    bootstrap_lan_direct, parse_spki_fingerprint, serve_lan_direct,
};
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::lan_direct::LanBootstrapRequest;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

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
    #[arg(long, group = "lan_direct_mode", value_parser = lan_direct_addr,
        requires_all = ["lan_direct_passcode", "lan_direct_cert", "lan_direct_key"])]
    lan_direct_bind: Option<SocketAddr>,
    /// Six-digit bootstrap passcode for the LAN Direct host or client (prefer KFR_LAN_DIRECT_PASSCODE env).
    #[arg(
        long,
        env = "KFR_LAN_DIRECT_PASSCODE",
        hide_env_values = true,
        value_name = "6-DIGITS",
        value_parser = six_digit_passcode,
        requires = "lan_direct_mode"
    )]
    lan_direct_passcode: Option<String>,
    /// Path to the host's PEM certificate chain.
    #[arg(long, value_name = "PEM", requires = "lan_direct_bind")]
    lan_direct_cert: Option<PathBuf>,
    /// Path to the host's PEM private key.
    #[arg(long, value_name = "PEM", requires = "lan_direct_bind")]
    lan_direct_key: Option<PathBuf>,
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
    let cert = args
        .lan_direct_cert
        .as_ref()
        .context("missing LAN Direct certificate path")?;
    let key = args
        .lan_direct_key
        .as_ref()
        .context("missing LAN Direct private key path")?;
    let chain = CertificateDer::pem_file_iter(cert)
        .context("opening LAN Direct certificate chain")?
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("reading LAN Direct certificate chain")?;
    let key = PrivateKeyDer::from_pem_file(key).context("reading LAN Direct private key")?;
    let config = LanDirectServerConfig::new(chain, key)?;
    let host = LanDirectHostProfile {
        display_name: device_name(platform),
        platform,
        gamestream_port,
    };
    let passcode = args
        .lan_direct_passcode
        .as_deref()
        .context("missing LAN Direct passcode")?;
    let verifier = Arc::new(Mutex::new(BootstrapVerifier::new(passcode)?));
    let mut signal = Ok(());
    serve_lan_direct(bind, config, host, verifier, async {
        signal = tokio::signal::ctrl_c().await;
    })
    .await?;
    signal.context("waiting for shutdown signal")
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
