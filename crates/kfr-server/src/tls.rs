use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::Router;
use hyper::{
    server::conn::http1,
    service::{Service, service_fn},
};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use kfr_protocol::{extensions::media::MEDIA_ALPN, signal::PACKET_RELAY_ALPN};
use rcgen::{CertificateParams, KeyPair, PKCS_ED25519, SanType};
use ring::{
    digest,
    rand::{SystemRandom, generate},
};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    server::ParsedCertificate,
};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};
use tokio_rustls::TlsAcceptor;

use crate::relay::derp::PeerIp;

pub(crate) const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const MAX_PENDING_TLS: usize = 128;
const CERT_FILE: &str = "kfrs-cert.pem";
const KEY_FILE: &str = "kfrs-key.pem";

pub struct TlsIdentity {
    config: ServerConfig,
    pub spki_sha256_hex: String,
}

impl TlsIdentity {
    pub fn https_config(&self) -> Arc<ServerConfig> {
        let mut config = self.config.clone();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Arc::new(config)
    }

    pub fn quic_config(&self) -> Result<quinn::ServerConfig> {
        let mut config = self.config.clone();
        config.alpn_protocols = vec![MEDIA_ALPN.to_vec(), PACKET_RELAY_ALPN.to_vec()];
        let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(config)?;
        Ok(quinn::ServerConfig::with_crypto(Arc::new(crypto)))
    }
}

pub fn load_or_generate_auto_tls(
    data_dir: &Path,
    public_ip: Option<IpAddr>,
    extra_ips: &[IpAddr],
) -> Result<TlsIdentity> {
    let tls_dir = data_dir.join("tls");
    if let Some(identity) = load_auto_tls(&tls_dir, public_ip)? {
        return Ok(identity);
    }

    let mut params = CertificateParams::new(vec!["localhost".to_owned()])?;
    let ips = [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ]
    .into_iter()
    .chain(public_ip)
    .chain(extra_ips.iter().copied());
    for ip in ips.filter(|ip| !ip.is_unspecified()) {
        let san = SanType::IpAddress(ip);
        if !params.subject_alt_names.contains(&san) {
            params.subject_alt_names.push(san);
        }
    }
    let key = KeyPair::generate_for(&PKCS_ED25519).context("generating server Ed25519 key")?;
    let cert = params
        .self_signed(&key)
        .context("generating server certificate")?;
    let staged = StagedDir::new(data_dir)?;
    write_synced(&staged.0.join(CERT_FILE), cert.pem().as_bytes(), false)?;
    write_synced(
        &staged.0.join(KEY_FILE),
        key.serialize_pem().as_bytes(),
        true,
    )?;
    sync_dir(&staged.0)?;

    // 一次发布整个目录，其他进程只能读取完整的证书和私钥。
    match fs::rename(&staged.0, &tls_dir) {
        Ok(()) => {
            sync_dir(data_dir)?;
            load_pem_tls(&tls_dir.join(CERT_FILE), &tls_dir.join(KEY_FILE))
        }
        Err(error) => load_auto_tls(&tls_dir, public_ip)?
            .ok_or(error)
            .with_context(|| format!("publishing TLS identity in {}", tls_dir.display())),
    }
}

pub fn load_pem_tls(cert_path: &Path, key_path: &Path) -> Result<TlsIdentity> {
    load_pem_tls_with_ip(cert_path, key_path, None)
}

fn load_pem_tls_with_ip(
    cert_path: &Path,
    key_path: &Path,
    public_ip: Option<IpAddr>,
) -> Result<TlsIdentity> {
    let chain = CertificateDer::pem_file_iter(cert_path)
        .with_context(|| format!("opening certificate chain {}", cert_path.display()))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("reading certificate chain {}", cert_path.display()))?;
    let leaf = chain.first().context("certificate chain is empty")?;
    let parsed = ParsedCertificate::try_from(leaf).context("parsing X.509 certificate")?;
    if let Some(ip) = public_ip {
        rustls::client::verify_server_name(&parsed, &ip.into()).with_context(|| format!(
            "auto TLS certificate {} does not cover the configured public IP; configure the matching IP or renew the certificate",
            cert_path.display(),
        ))?;
    }
    let fingerprint = digest::digest(&digest::SHA256, parsed.subject_public_key_info().as_ref());
    let key = PrivateKeyDer::from_pem_file(key_path)
        .with_context(|| format!("reading private key {}", key_path.display()))?;
    let config = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(chain, key)
    .context("configuring TLS identity")?;
    Ok(TlsIdentity {
        config,
        spki_sha256_hex: hex(fingerprint.as_ref()),
    })
}

pub async fn serve_https(
    mut listener: TcpListener,
    tls: Arc<ServerConfig>,
    router: Router,
) -> Result<()> {
    let acceptor = TlsAcceptor::from(tls);
    let pending = Arc::new(Semaphore::new(MAX_PENDING_TLS));
    loop {
        let permit = pending.clone().acquire_owned().await?;
        let (socket, peer) = axum::serve::Listener::accept(&mut listener).await;
        if let Err(error) = socket.set_nodelay(true) {
            tracing::trace!(kind = ?error.kind(), "configuring HTTPS TCP socket failed");
            continue;
        }
        let acceptor = acceptor.clone();
        let service = TowerToHyperService::new(router.clone());
        let peer = PeerIp(peer.ip().to_canonical());
        tokio::spawn(async move {
            let handshake = timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(socket)).await;
            drop(permit);
            let result = async {
                let stream = handshake??;
                http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(TLS_HANDSHAKE_TIMEOUT)
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |mut request: hyper::Request<_>| {
                            request.extensions_mut().insert(peer);
                            service.call(request)
                        }),
                    )
                    .with_upgrades()
                    .await?;
                Ok::<(), anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                tracing::trace!(%error, "HTTPS connection ended");
            }
        });
    }
}

pub fn load_or_generate_admin_token(data_dir: &Path) -> Result<String> {
    let path = data_dir.join("admin-token");
    if let Some(token) = read_admin_token(&path)? {
        return Ok(token);
    }
    let random = generate::<[u8; 32]>(&SystemRandom::new())
        .map_err(|_| anyhow::anyhow!("generating admin token failed"))?;
    let token = hex(&random.expose());
    let staged = StagedDir::new(data_dir)?;
    let staged_token = staged.0.join("admin-token");
    write_synced(&staged_token, token.as_bytes(), true)?;
    // hard_link 发布完整文件，多个进程同时启动时不会覆盖已发布的令牌。
    match fs::hard_link(staged_token, &path) {
        Ok(()) => {
            sync_dir(data_dir)?;
            Ok(token)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            read_admin_token(&path)?.context("admin token disappeared during startup")
        }
        Err(error) => {
            Err(error).with_context(|| format!("publishing admin token in {}", data_dir.display()))
        }
    }
}

pub fn format_access_info_box(
    api_addr: SocketAddr,
    spki_sha256_hex: Option<&str>,
    admin_token: Option<&str>,
    invite_code: Option<&str>,
    relay_port: Option<u16>,
    derp_port: Option<u16>,
) -> String {
    let scheme = if spki_sha256_hex.is_some() {
        "https"
    } else {
        "http"
    };
    let mut lines = vec![
        "One-Click Client Access Info".to_owned(),
        format!("Access URL     {scheme}://{api_addr}"),
    ];
    for (label, value) in [
        ("SPKI SHA-256", spki_sha256_hex),
        ("Admin token", admin_token),
        ("Invite code", invite_code),
    ] {
        if let Some(value) = value {
            let mut displayed = String::with_capacity(value.len());
            for c in value.chars() {
                if c.is_control() {
                    displayed.extend(c.escape_default());
                } else {
                    displayed.push(c);
                }
            }
            lines.push(format!("{label:<14} {displayed}"));
        }
    }
    let mut ports = vec![format!("TCP {}", api_addr.port())];
    if let Some(port) = relay_port {
        ports.push(format!("UDP {port}"));
    }
    if let Some(port) = derp_port {
        ports.push(format!("TCP {port}"));
    }
    lines.push(format!("Cloud firewall {}", ports.join(", ")));
    let width = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or_default();
    let border = "─".repeat(width + 2);
    let body = lines
        .into_iter()
        .map(|line| format!("│ {line:<width$} │\n"))
        .collect::<String>();
    format!("╭{border}╮\n{body}╰{border}╯")
}

fn load_auto_tls(tls_dir: &Path, public_ip: Option<IpAddr>) -> Result<Option<TlsIdentity>> {
    let cert = tls_dir.join(CERT_FILE);
    let key = tls_dir.join(KEY_FILE);
    let cert_exists = cert.try_exists()?;
    let key_exists = key.try_exists()?;
    if !cert_exists && !key_exists {
        return Ok(None);
    }
    ensure!(
        key_exists && (cert_exists || cert.try_exists()?),
        "incomplete TLS identity in {}: restore both {CERT_FILE} and {KEY_FILE}",
        tls_dir.display()
    );
    load_pem_tls_with_ip(&cert, &key, public_ip.filter(|ip| !ip.is_unspecified())).map(Some)
}

fn read_admin_token(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(token) => {
            let token = token.trim();
            ensure!(
                !token.is_empty(),
                "admin token file {} is empty",
                path.display()
            );
            Ok(Some(token.to_owned()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading admin token {}", path.display())),
    }
}

fn write_synced(path: &Path, contents: &[u8], secret: bool) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if secret { 0o600 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = secret;
    let mut file = options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    file.write_all(contents)?;
    file.sync_all()?;
    Ok(())
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct StagedDir(PathBuf);

impl StagedDir {
    fn new(parent: &Path) -> Result<Self> {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating data directory {}", parent.display()))?;
        let nonce = generate::<[u8; 16]>(&SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("generating staging directory name failed"))?;
        let path = parent.join(format!(".kfrs-{}", hex(&nonce.expose())));
        fs::create_dir(&path)
            .with_context(|| format!("creating staging directory {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for StagedDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, path = %self.0.display(), "cleaning up staged identity failed");
        }
    }
}
