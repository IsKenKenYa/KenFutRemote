use std::collections::VecDeque;
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::lan_direct::{LanBootstrapRequest, LanBootstrapResponse};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Endpoint, Incoming, TransportConfig};
use ring::rand;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::pin_store::encode_hex;
use super::{
    BootstrapError, BootstrapVerifier, LanDirect, SpkiFingerprint, parse_spki_fingerprint,
    spki_sha256,
};

pub const LAN_DIRECT_ALPN: &[u8] = b"kfr-lan-direct-v1";
const MAX_BOOTSTRAP_BYTES: usize = 4 * 1024;
const MAX_CONCURRENT_BOOTSTRAP_CONNECTIONS: usize = 32;
const SERVER_BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
pub struct LanDirectHostProfile {
    pub display_name: String,
    pub platform: DevicePlatform,
    /// GameStream's base HTTP port.
    pub media_port: u16,
}

/// Couples the TLS identity with the fingerprint advertised in bootstrap replies.
pub struct LanDirectServerConfig {
    quic: quinn::ServerConfig,
    fingerprint: SpkiFingerprint,
}

impl LanDirectServerConfig {
    pub fn new(
        cert_chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self> {
        let fingerprint = spki_sha256(
            cert_chain
                .first()
                .context("missing LAN Direct certificate")?,
        )?;
        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(cert_chain, key)
        .context("configuring LAN Direct TLS identity")?;
        tls.alpn_protocols = vec![LAN_DIRECT_ALPN.to_vec()];
        tls.send_tls13_tickets = 0;

        let mut quic = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        let mut transport = TransportConfig::default();
        let receive_window = (MAX_BOOTSTRAP_BYTES as u32 + 1).into();
        transport
            .max_concurrent_bidi_streams(1u8.into())
            .max_concurrent_uni_streams(0u8.into())
            .stream_receive_window(receive_window)
            .receive_window(receive_window)
            .datagram_receive_buffer_size(None);
        quic.transport_config(Arc::new(transport));
        Ok(Self { quic, fingerprint })
    }

    pub fn fingerprint_hex(&self) -> String {
        encode_hex(&self.fingerprint)
    }
}

/// Serve one bootstrap stream per TLS 1.3 connection until `shutdown` completes.
pub async fn serve_lan_direct(
    bind_addr: SocketAddr,
    server_config: LanDirectServerConfig,
    host_profile: LanDirectHostProfile,
    verifier: Arc<Mutex<BootstrapVerifier>>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    serve_lan_direct_with_sessions(bind_addr, server_config, host_profile, verifier, None, shutdown)
        .await
}

/// Same as `serve_lan_direct`, also recording newly issued `session_id`s into a bounded queue
/// so the local UI / media host can authorize matching `kfr-media-v1` peers via IPC.
pub async fn serve_lan_direct_with_sessions(
    bind_addr: SocketAddr,
    server_config: LanDirectServerConfig,
    host_profile: LanDirectHostProfile,
    verifier: Arc<Mutex<BootstrapVerifier>>,
    authorized_sessions: Option<Arc<Mutex<VecDeque<String>>>>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let endpoint = Endpoint::server(server_config.quic, bind_addr)
        .with_context(|| format!("binding LAN Direct QUIC endpoint at {bind_addr}"))?;
    tracing::info!(addr = %endpoint.local_addr()?, "LAN Direct bootstrap listening");
    serve_endpoint(
        endpoint,
        server_config.fingerprint,
        host_profile,
        verifier,
        authorized_sessions,
        shutdown,
    )
    .await;
    Ok(())
}

async fn serve_endpoint(
    endpoint: Endpoint,
    fingerprint: SpkiFingerprint,
    host: LanDirectHostProfile,
    verifier: Arc<Mutex<BootstrapVerifier>>,
    authorized_sessions: Option<Arc<Mutex<VecDeque<String>>>>,
    shutdown: impl Future<Output = ()>,
) {
    let mut tasks = JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { break };
                if tasks.len() >= MAX_CONCURRENT_BOOTSTRAP_CONNECTIONS {
                    incoming.refuse();
                    continue;
                }
                let host = host.clone();
                let verifier = Arc::clone(&verifier);
                let sessions = authorized_sessions.clone();
                tasks.spawn(async move {
                    let result = timeout(
                        SERVER_BOOTSTRAP_TIMEOUT,
                        respond(incoming, fingerprint, host, verifier, sessions),
                    )
                        .await
                        .context("LAN Direct bootstrap timed out")
                        .and_then(|result| result);
                    if let Err(error) = result {
                        tracing::debug!(%error, "LAN Direct bootstrap connection ended");
                    }
                });
            }
            _ = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    // Stop accepting new handshakes and give in-flight replies a brief window to flush.
    let _ = timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
    endpoint.close(0u8.into(), b"LAN Direct listener shutting down");
    tasks.shutdown().await;
    endpoint.wait_idle().await;
}

async fn respond(
    incoming: Incoming,
    fingerprint: SpkiFingerprint,
    host: LanDirectHostProfile,
    verifier: Arc<Mutex<BootstrapVerifier>>,
    authorized_sessions: Option<Arc<Mutex<VecDeque<String>>>>,
) -> Result<()> {
    let connection = incoming
        .await
        .context("accepting LAN Direct TLS handshake")?;
    let (mut send, mut recv) = connection.accept_bi().await?;
    let bytes = recv.read_to_end(MAX_BOOTSTRAP_BYTES).await?;
    let request: LanBootstrapRequest =
        serde_json::from_slice(&bytes).context("invalid LAN Direct request JSON")?;
    let verdict = tokio::task::spawn_blocking(move || {
        let mut verifier = verifier
            .lock()
            .map_err(|_| anyhow!("LAN Direct passcode verifier unavailable"))?;
        Ok::<_, anyhow::Error>(verifier.verify(&request.passcode))
    })
    .await??;
    let (session_id, reason) = match verdict {
        Ok(()) => {
            let id = rand::generate::<[u8; 16]>(&rand::SystemRandom::new())
                .map_err(|_| anyhow!("could not generate LAN Direct session ID"))?;
            let sid = encode_hex(&id.expose());
            if let Some(queue) = authorized_sessions
                && let Ok(mut guard) = queue.lock()
            {
                if guard.len() >= 32 {
                    guard.pop_front();
                }
                guard.push_back(sid.clone());
            }
            (Some(sid), None)
        }
        Err(BootstrapError::IncorrectPasscode) => (None, Some("incorrect_passcode".into())),
        Err(BootstrapError::RateLimited(_)) => (None, Some("rate_limited".into())),
        Err(BootstrapError::IncomingDisabled) => (None, Some("incoming_disabled".into())),
        Err(error) => return Err(error.into()),
    };
    let response = LanBootstrapResponse {
        accepted: session_id.is_some(),
        host_display_name: host.display_name,
        host_platform: host.platform,
        media_port: host.media_port,
        spki_sha256_hex: encode_hex(&fingerprint),
        host_ed25519_pub_hex: None,
        session_id,
        reason,
        paired: false,
    };
    send.write_all(&serde_json::to_vec(&response)?).await?;
    send.finish()?;
    // Keep the connection alive until the reply is acknowledged or the peer closes.
    let _ = send.stopped().await;
    Ok(())
}

/// Return the reply and the TLS-proven fingerprint, including on passcode rejection.
/// The timeout covers the handshake and the complete response.
pub async fn bootstrap_lan_direct(
    endpoint_addr: SocketAddr,
    stored_pin: Option<SpkiFingerprint>,
    request: &LanBootstrapRequest,
    deadline: Duration,
) -> Result<(LanBootstrapResponse, SpkiFingerprint)> {
    let bytes = serde_json::to_vec(request)?;
    ensure!(
        bytes.len() <= MAX_BOOTSTRAP_BYTES,
        "LAN Direct request exceeds 4 KiB"
    );

    let verifier = Arc::new(LanDirect::with_endpoint(endpoint_addr, stored_pin));
    let mut tls = verifier.client_config()?;
    tls.alpn_protocols = vec![LAN_DIRECT_ALPN.to_vec()];
    let quic = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    let local_addr = match endpoint_addr {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    };
    let mut endpoint =
        Endpoint::client(local_addr).context("binding LAN Direct client endpoint")?;
    endpoint.set_default_client_config(quic);

    timeout(deadline, async {
        let connecting = endpoint.connect(endpoint_addr, &endpoint_addr.ip().to_string())?;
        let connection = connecting
            .await
            .context("LAN Direct TLS handshake failed")
            .map_err(|error| verifier.mismatch.get().copied().map_or(error, Into::into))?;
        let fingerprint = verifier
            .pin()?
            .context("LAN Direct handshake did not establish a pin")?;
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&bytes).await?;
        send.finish()?;
        let response = recv.read_to_end(MAX_BOOTSTRAP_BYTES).await?;
        let response: LanBootstrapResponse =
            serde_json::from_slice(&response).context("invalid LAN Direct response JSON")?;
        ensure!(
            parse_spki_fingerprint(&response.spki_sha256_hex)? == fingerprint,
            "LAN Direct response fingerprint does not match the TLS identity"
        );
        Ok((response, fingerprint))
    })
    .await
    .context("LAN Direct bootstrap timed out")?
}

#[cfg(test)]
mod loopback_tests;
