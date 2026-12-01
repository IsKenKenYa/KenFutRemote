use std::net::SocketAddr;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use kfr_daemon::backend::HostStreamBackend;
use kfr_daemon::backend::apollo::ApolloBackend;
use kfr_daemon::backend::sunshine_macos::SunshineMacosBackend;

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Platform {
    Auto,
    Windows,
    Macos,
}

impl Platform {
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

#[derive(Debug, Parser)]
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
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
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
    tokio::signal::ctrl_c()
        .await
        .context("waiting for shutdown signal")
}
