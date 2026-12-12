use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use axum::serve::ListenerExt;
use clap::{Args, Parser, Subcommand};
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, UdpSocket};

use crate::{
    Ports, ServerInfo, State,
    auth::hash_password,
    default_udp_relay_port,
    identity::{publish_once, random_token, replace_private_file},
    storage::{
        self, DEFAULT_INVITE_HOURS, DEFAULT_INVITE_USES, DEFAULT_RELAY_MBPS, MAX_RELAY_MBPS,
        valid_password,
    },
    tls,
};

const DATA_DIR: &str = "./data";
const ADMIN_INFO: &str = "admin-info.json";
const ADMIN_TOKEN: &str = "admin-token";
const ADMIN_HINT: &str = "Use the configured password or the one shown on interactive first startup. To set a new password, run kfrs admin reset-password.";
const SERVICE_ADMIN_HINT: &str = "Use the password set in the service configuration or shown by the installer. To set a new password, run kfrs admin reset-password.";
const RESET_HINT: &str =
    "Use the password from the latest reset, or run kfrs admin reset-password.";

#[derive(Parser)]
#[command(name = "kfrs", version, about = "KenFutRemote unified server")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Serve(Serve),
    Admin {
        #[command(subcommand)]
        command: AdminCommand,
    },
    Invite {
        #[command(subcommand)]
        command: InviteCommand,
    },
}

#[derive(Args)]
struct Serve {
    #[arg(long, env = "PUBLIC_HOST", default_value = "localhost")]
    public_host: String,
    #[arg(long, env = "KFR_TLS_AUTO", value_parser = clap::builder::BoolishValueParser::new())]
    tls_auto: bool,
    #[arg(long, env = "KFR_TLS_CERT", requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    #[arg(long, env = "KFR_TLS_KEY", requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    #[arg(long, default_value = DATA_DIR)]
    data_dir: PathBuf,
    #[arg(long, default_value_t = 21114)]
    http_port: u16,
    /// Override the listen address for HTTP and HTTPS.
    #[arg(long, env = "KFR_HTTP_BIND")]
    http_bind: Option<IpAddr>,
    #[arg(long, default_value_t = 21116)]
    id_port: u16,
    /// NAT-test TCP port (defaults to ID port minus one).
    #[arg(long)]
    nat_port: Option<u16>,
    #[arg(long, default_value_t = 21117)]
    relay_port: u16,
    #[arg(long, env = "KFR_UDP_RELAY_PORT", default_value_t = default_udp_relay_port())]
    udp_relay_port: u16,
    #[arg(long, env = "KFR_RELAY_MAX_MBPS_PER_SESSION", default_value_t = DEFAULT_RELAY_MBPS, value_parser = clap::value_parser!(u64).range(1..=MAX_RELAY_MBPS))]
    relay_max_mbps_per_session: u64,
    #[arg(long)]
    web_admin_dir: Option<PathBuf>,
    #[arg(long, env = "KFR_HIDE_INITIAL_PASSWORD", value_parser = clap::builder::BoolishValueParser::new())]
    hide_initial_password: bool,
}

#[derive(Subcommand)]
enum AdminCommand {
    Info(Output),
    ResetPassword {
        #[command(flatten)]
        output: Output,
        #[arg(long)]
        password: Option<String>,
    },
}

#[derive(Subcommand)]
enum InviteCommand {
    Create {
        #[command(flatten)]
        output: Output,
        #[arg(long, default_value_t = DEFAULT_INVITE_USES, value_parser = clap::value_parser!(u32).range(1..))]
        uses: u32,
        #[arg(long, default_value_t = DEFAULT_INVITE_HOURS, value_parser = clap::value_parser!(u32).range(1..))]
        ttl_hours: u32,
    },
}

#[derive(Args)]
struct Output {
    #[arg(long, default_value = DATA_DIR)]
    data_dir: PathBuf,
    #[arg(long)]
    json: bool,
}

#[derive(Deserialize, Serialize)]
struct AdminInfo {
    #[serde(flatten)]
    server: ServerInfo,
    username: String,
    initial_credential_hint: String,
}

pub async fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Serve(options) => {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .try_init()
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            serve(options).await
        }
        Command::Admin {
            command: AdminCommand::Info(output),
        } => {
            let info = read_admin_info(&output.data_dir).await?;
            if output.json {
                println!("{}", serde_json::to_string(&info)?);
            } else {
                println!("{}", info_box(&info, None));
            }
            Ok(())
        }
        Command::Admin {
            command: AdminCommand::ResetPassword { output, password },
        } => {
            let mut info = read_admin_info(&output.data_dir).await?;
            let db = storage::open(&output.data_dir, false).await?;
            let generated = password.is_none();
            let password = match password {
                Some(password) => password,
                None => random_token(24)?,
            };
            ensure!(valid_password(&password), "use a password of 8–1024 bytes");
            let hash = hash_password(password.clone()).await?;
            let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
            let admin: String = sqlx::query_scalar(
                "UPDATE users SET password_hash = ?, role = 'admin', disabled = 0 WHERE username = 'admin' RETURNING id"
            ).bind(hash).fetch_optional(&mut *tx).await?.context("admin account missing; run kfrs serve")?;
            sqlx::query("DELETE FROM sessions WHERE user_id = ?")
                .bind(&admin)
                .execute(&mut *tx)
                .await?;
            storage::audit(&mut tx, "cli", "admin.reset-password", &admin).await?;
            tx.commit().await?;
            info.initial_credential_hint = RESET_HINT.into();
            write_admin_info(&output.data_dir, &info).await?;
            if output.json {
                let result = serde_json::json!({
                    "username": "admin", "password": generated.then_some(password), "initial_credential_hint": RESET_HINT
                });
                println!("{}", result);
            } else if generated {
                println!("Admin password reset. New password: {password}");
            } else {
                println!("Admin password reset.");
            }
            Ok(())
        }
        Command::Invite {
            command:
                InviteCommand::Create {
                    output,
                    uses,
                    ttl_hours,
                },
        } => {
            let db = storage::open(&output.data_dir, false).await?;
            let mut tx = db.begin().await?;
            let invite = storage::create_invite(&mut tx, "cli", uses, ttl_hours, None).await?;
            tx.commit().await?;
            if output.json {
                println!("{}", serde_json::to_string(&invite)?);
            } else {
                println!(
                    "Invite code: {}\nRemaining uses: {}\nExpires (Unix): {}",
                    invite.code, invite.remaining_uses, invite.expires_at
                );
            }
            Ok(())
        }
    }
}

async fn serve(options: Serve) -> Result<()> {
    let host = normalize_host(&options.public_host)?;
    let bind = if host.parse::<Ipv6Addr>().is_ok() {
        IpAddr::V6(Ipv6Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    };
    let http_bind = options.http_bind.unwrap_or(match host.as_str() {
        "localhost" | "127.0.0.1" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        "::1" => IpAddr::V6(Ipv6Addr::LOCALHOST),
        _ => bind,
    });
    let http = TcpListener::bind((http_bind, options.http_port))
        .await
        .context("binding HTTP port")?;
    let id = TcpListener::bind((bind, options.id_port))
        .await
        .context("binding rendezvous TCP port")?;
    let id_port = id.local_addr()?.port();
    let udp = UdpSocket::bind((bind, id_port))
        .await
        .context("binding rendezvous UDP port")?;
    let nat_port = options
        .nat_port
        .unwrap_or_else(|| options.id_port.saturating_sub(1));
    let nat = TcpListener::bind((bind, nat_port))
        .await
        .context("binding NAT-test port")?;
    let relay = TcpListener::bind((bind, options.relay_port))
        .await
        .context("binding relay port")?;
    let udp_relay = UdpSocket::bind((bind, options.udp_relay_port))
        .await
        .context("binding UDP relay port")?;
    let ports = Ports {
        http: http.local_addr()?.port(),
        id: id_port,
        nat: nat.local_addr()?.port(),
        relay: relay.local_addr()?.port(),
        udp_relay: udp_relay.local_addr()?.port(),
    };
    tokio::fs::create_dir_all(&options.data_dir).await?;
    let (tls, token) = startup_files(&options, &host).await?;
    let state = State::open(
        &options.data_dir,
        &url_host(&host),
        ports,
        tls.is_some(),
        options.relay_max_mbps_per_session,
        &token,
    )
    .await?;
    let password = std::env::var_os("KFR_ADMIN_PASSWORD")
        .map(|value| {
            value
                .into_string()
                .map_err(|_| anyhow::anyhow!("KFR_ADMIN_PASSWORD must be UTF-8"))
        })
        .transpose()?;
    initialize_admin(
        &state,
        &options.data_dir,
        password,
        options.hide_initial_password,
    )
    .await?;
    let router = state.router(options.web_admin_dir.as_deref());
    let rendezvous = state.rendezvous(udp);
    let relay_loop = state.relay.clone();
    let web = async {
        match tls {
            Some(tls) => tls::serve(http, tls, router).await,
            None => {
                let http = http.tap_io(|socket| {
                    if let Err(error) = socket.set_nodelay(true) {
                        tracing::trace!(kind = ?error.kind(), "setting TCP_NODELAY failed");
                    }
                });
                axum::serve(http, router).await.map_err(Into::into)
            }
        }
    };
    tokio::select! {
        result = web => result,
        result = rendezvous.serve_udp() => result,
        result = rendezvous.clone().serve_tcp(id, false) => result,
        result = rendezvous.clone().serve_tcp(nat, true) => result,
        result = relay_loop.serve(relay) => result,
        result = state.udp_relay.clone().serve(udp_relay) => result,
        signal = tokio::signal::ctrl_c() => signal.map_err(Into::into),
    }
}

async fn startup_files(
    options: &Serve,
    host: &str,
) -> Result<(Option<Arc<rustls::ServerConfig>>, String)> {
    let dir = options.data_dir.clone();
    let host = host.to_owned();
    let tls_auto = options.tls_auto;
    let cert = options.tls_cert.clone();
    let key = options.tls_key.clone();
    tokio::task::spawn_blocking(move || {
        let tls = match (cert, key) {
            (Some(cert), Some(key)) => Some(tls::load_custom(&cert, &key)?),
            (None, None) => tls_auto.then(|| tls::load(&dir, &host)).transpose()?,
            _ => anyhow::bail!("--tls-cert and --tls-key must be provided together"),
        };
        let path = dir.join(ADMIN_TOKEN);
        if !path.try_exists()? {
            publish_once(&path, random_token(32)?.as_bytes())?;
        }
        let token = std::fs::read_to_string(path)?.trim().to_owned();
        ensure!(
            (20..=512).contains(&token.len()),
            "invalid admin token length"
        );
        Ok((tls, token))
    })
    .await?
}

async fn initialize_admin(
    state: &State,
    dir: &Path,
    override_password: Option<String>,
    hide_initial_password: bool,
) -> Result<()> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users WHERE role = 'admin' AND disabled = 0)",
    )
    .fetch_one(&mut *tx)
    .await?;
    let mut info = AdminInfo {
        server: state.info().clone(),
        username: "admin".into(),
        initial_credential_hint: if hide_initial_password {
            SERVICE_ADMIN_HINT
        } else {
            ADMIN_HINT
        }
        .into(),
    };
    if exists {
        if dir.join(ADMIN_INFO).try_exists()? {
            info.initial_credential_hint = read_admin_info(dir).await?.initial_credential_hint;
        }
        write_admin_info(dir, &info).await?;
        tx.commit().await?;
        return Ok(());
    }
    let password = match override_password {
        Some(password) => password,
        None => random_token(24)?,
    };
    ensure!(
        valid_password(&password),
        "KFR_ADMIN_PASSWORD must be 8–1024 bytes"
    );
    let hash = hash_password(password.clone()).await?;
    let user = storage::insert_user(&mut tx, "admin", &hash, "admin").await?;
    storage::audit(&mut tx, "startup", "admin.initialize", &user.id).await?;
    write_admin_info(dir, &info).await?;
    tx.commit().await?;
    println!(
        "{}",
        info_box(&info, (!hide_initial_password).then_some(password.as_str()))
    );
    Ok(())
}

async fn read_admin_info(dir: &Path) -> Result<AdminInfo> {
    let contents = tokio::fs::read(dir.join(ADMIN_INFO))
        .await
        .context("reading admin-info.json; run kfrs serve to initialize the server")?;
    Ok(serde_json::from_slice(&contents)?)
}

async fn write_admin_info(dir: &Path, info: &AdminInfo) -> Result<()> {
    let path = dir.join(ADMIN_INFO);
    let bytes = serde_json::to_vec_pretty(info)?;
    tokio::task::spawn_blocking(move || replace_private_file(&path, &bytes)).await?
}

fn info_box(info: &AdminInfo, password: Option<&str>) -> String {
    let server = &info.server;
    let ports = &server.ports;
    let lines = [
        "KenFutRemote server access".into(),
        format!("Bootstrap URL    {}", server.bootstrap_url),
        format!("Access Code      {}", server.access_code),
        format!("Admin URL        {}", server.admin_url),
        format!("Admin Username   {}", info.username),
        match password {
            Some(password) => format!(
                "Initial Password {}",
                password
                    .chars()
                    .flat_map(|c| if c.is_control() {
                        c.escape_default().collect::<Vec<_>>()
                    } else {
                        vec![c]
                    })
                    .collect::<String>()
            ),
            None => format!("Password         {}", info.initial_credential_hint),
        },
        format!("Public Key       {}", server.public_key),
        format!(
            "Ports            HTTP {} / ID {} TCP+UDP / NAT {} / Relay {} / UDP Relay {}",
            ports.http, ports.id, ports.nat, ports.relay, ports.udp_relay
        ),
    ];
    let width = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or_default();
    let bar = "─".repeat(width + 2);
    let body: String = lines
        .iter()
        .map(|line| format!("│ {line:<width$} │\n"))
        .collect();
    format!("╭{bar}╮\n{body}╰{bar}╯")
}

fn normalize_host(host: &str) -> Result<String> {
    let host = host.trim_matches(['[', ']']);
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ip.to_string());
    }
    match url::Host::parse(host)? {
        url::Host::Domain(host) if !host.is_empty() => Ok(host),
        other => Ok(other.to_string()),
    }
}

fn url_host(host: &str) -> String {
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}
