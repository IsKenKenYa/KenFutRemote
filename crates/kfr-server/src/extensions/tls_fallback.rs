// SPDX-License-Identifier: AGPL-3.0-only
// Lightweight L3 TCP/TLS 443 relay fallback tunnel for strict firewalls where UDP is blocked.
// Shares the same one-use `RelayTickets`, `RelayRegistry`, token-bucket rate limiter,
// idle reclamation, and operator kick signal as the primary QUIC relay.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
pub use kfr_protocol::extensions::tls_fallback::{
    FRAME_HEADER_LEN, FallbackFrameKind, MAX_FALLBACK_FRAME_BYTES, TICKET_HEX_LEN,
    decode_frame_header, encode_frame_header,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::{Instant, sleep_until, timeout},
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::{
    relay::{RelayConfig, RelayRegistry, TokenBucket},
    signal::{RelayGrant, RelayTickets, decode_hex},
    storage::ServerStorage,
    unix_now,
};

pub struct TlsFallbackServer {
    listener: TcpListener,
    tls_acceptor: TlsAcceptor,
    tickets: RelayTickets,
    storage: Option<Arc<dyn ServerStorage>>,
    relay_cfg: RelayConfig,
    registry: RelayRegistry,
}

impl TlsFallbackServer {
    pub async fn bind(
        addr: SocketAddr,
        tls_config: Arc<rustls::ServerConfig>,
        tickets: RelayTickets,
        storage: Option<Arc<dyn ServerStorage>>,
        relay_cfg: RelayConfig,
        registry: RelayRegistry,
    ) -> Result<Self> {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("binding L3 TLS 1.3 fallback relay on {addr}"))?;
        Ok(Self {
            listener,
            tls_acceptor: TlsAcceptor::from(tls_config),
            tickets,
            storage,
            relay_cfg,
            registry,
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }

    pub async fn serve(self) -> Result<()> {
        tracing::info!(addr = %self.listener.local_addr()?, "L3 TLS 1.3 fallback relay listening");
        let waiting: WaitingMap = Arc::default();
        loop {
            let (tcp, _) = self.listener.accept().await?;
            let _ = tcp.set_nodelay(true);
            let acceptor = self.tls_acceptor.clone();
            let tickets = self.tickets.clone();
            let storage = self.storage.clone();
            let waiting = waiting.clone();
            let relay_cfg = self.relay_cfg;
            let registry = self.registry.clone();
            tokio::spawn(async move {
                if let Err(err) =
                    handle_peer(tcp, acceptor, tickets, storage, waiting, relay_cfg, registry).await
                {
                    tracing::trace!(%err, "L3 fallback peer ended");
                }
            });
        }
    }
}

struct FallbackPeer {
    stream: TlsStream<TcpStream>,
    grant: RelayGrant,
}

type WaitingMap = Arc<Mutex<HashMap<u64, (RelayGrant, oneshot::Sender<FallbackPeer>)>>>;

async fn handle_peer(
    tcp: TcpStream,
    acceptor: TlsAcceptor,
    tickets: RelayTickets,
    storage: Option<Arc<dyn ServerStorage>>,
    waiting: WaitingMap,
    relay_cfg: RelayConfig,
    registry: RelayRegistry,
) -> Result<()> {
    let mut stream = timeout(Duration::from_secs(5), acceptor.accept(tcp))
        .await
        .context("L3 fallback TLS 1.3 accept timed out")?
        .context("L3 fallback TLS 1.3 handshake failed")?;
    let grant = timeout(Duration::from_secs(5), async {
        let mut ticket_buf = [0u8; TICKET_HEX_LEN];
        stream.read_exact(&mut ticket_buf).await?;
        let id = std::str::from_utf8(&ticket_buf)?;
        ensure!(decode_hex::<32>(id).is_some(), "malformed fallback ticket");
        tickets
            .take(id, unix_now())
            .context("expired, used, or unknown fallback ticket")
    })
    .await
    .context("L3 fallback authentication timed out")??;

    let tag = grant.session_tag;
    let ticket = grant.ticket.clone();
    let other_rx = {
        let mut map = waiting
            .lock()
            .map_err(|_| anyhow::anyhow!("fallback waiting map poisoned"))?;
        let now = unix_now();
        map.retain(|_, (g, tx)| !tx.is_closed() && !g.ticket.is_expired(now));
        if let Some((first, sender)) = map.get(&tag) {
            let first = &first.ticket;
            ensure!(
                first.role != ticket.role
                    && first.session_id == ticket.session_id
                    && first.tenant_id == ticket.tenant_id
                    && first.host_device_id == ticket.host_device_id
                    && first.client_device_id == ticket.client_device_id
                    && first.requesting_user_id == ticket.requesting_user_id
                    && !first.is_expired(now),
                "fallback ticket does not match waiting peer"
            );
            ensure!(!sender.is_closed(), "fallback peer disconnected");
            let (_, sender) = map
                .remove(&tag)
                .ok_or_else(|| anyhow::anyhow!("fallback peer disappeared"))?;
            sender
                .send(FallbackPeer { stream, grant })
                .map_err(|_| anyhow::anyhow!("fallback peer disconnected"))?;
            return Ok(());
        }
        let (tx, rx) = oneshot::channel();
        map.insert(tag, (grant.clone(), tx));
        rx
    };

    let wait_budget = Duration::from_secs((ticket.expires_at_unix - unix_now()).max(0) as u64)
        .min(relay_cfg.orphan_wait_timeout);
    let matched = timeout(wait_budget, other_rx)
        .await
        .context("fallback peer did not attach in time")
        .and_then(|res| res.context("fallback peer dropped"));
    if let Ok(mut map) = waiting.lock() {
        map.remove(&tag);
    }
    let mut other = matched?;
    if let Some(storage) = &storage {
        let decision = storage
            .check_device_access(
                &ticket.requesting_user_id,
                &ticket.host_device_id,
                unix_now(),
            )
            .await?;
        ensure!(
            decision.allowed && decision.effective_max_relay_bitrate_kbps > 0,
            "device access revoked or expired before L3 fallback activation"
        );
    }

    // 配对成功后回写 8 字节大端 session_tag，协议语义与 QUIC 中转完全一致。
    stream.write_all(&tag.to_be_bytes()).await?;
    other.stream.write_all(&tag.to_be_bytes()).await?;

    let ticket_cap_kbps =
        u64::from(ticket.max_bitrate_kbps.min(other.grant.ticket.max_bitrate_kbps));
    let effective_max_kbps = match (relay_cfg.max_kbps_per_session, ticket_cap_kbps) {
        (0, cap) => cap,
        (cfg, 0) => cfg,
        (cfg, cap) => cfg.min(cap),
    };
    let a_allow_input = grant.send_datagrams && grant.ticket.allow_datagrams;
    let b_allow_input = other.grant.send_datagrams && other.grant.ticket.allow_datagrams;
    let guard = Arc::new(registry.register_session(
        tag,
        ticket.session_id,
        ticket.host_device_id,
        ticket.client_device_id,
        effective_max_kbps,
    ));

    bridge_framed_streams(
        stream,
        other.stream,
        a_allow_input,
        b_allow_input,
        relay_cfg.idle_timeout,
        effective_max_kbps,
        guard,
    )
    .await
}

async fn read_raw_frame<R: AsyncReadExt + Unpin>(
    reader: &mut R,
) -> Result<Option<(FallbackFrameKind, Vec<u8>)>> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let (kind, len) = decode_frame_header(header)
        .ok_or_else(|| anyhow::anyhow!("malformed or oversized fallback frame header"))?;
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    Ok(Some((kind, payload)))
}

async fn write_raw_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    kind: FallbackFrameKind,
    payload: &[u8],
) -> Result<()> {
    let header = encode_frame_header(kind, payload.len())
        .ok_or_else(|| anyhow::anyhow!("fallback frame exceeds max length"))?;
    writer.write_all(&header).await?;
    writer.write_all(payload).await?;
    Ok(())
}

async fn pump_direction(
    mut reader: ReadHalf<TlsStream<TcpStream>>,
    mut writer: WriteHalf<TlsStream<TcpStream>>,
    allow_input_frames: bool,
    limiter: Option<Arc<Mutex<TokenBucket>>>,
    guard: Arc<crate::relay::guard::ActiveSessionGuard>,
) -> Result<()> {
    while let Some((kind, payload)) = read_raw_frame(&mut reader).await? {
        if kind == FallbackFrameKind::Input && !allow_input_frames {
            continue;
        }
        let delay = limiter
            .as_ref()
            .and_then(|b| {
                b.lock()
                    .ok()
                    .map(|mut bucket| bucket.consume_or_delay(payload.len() + FRAME_HEADER_LEN))
            })
            .unwrap_or(Duration::ZERO);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        guard.record_bytes(payload.len() + FRAME_HEADER_LEN);
        write_raw_frame(&mut writer, kind, &payload).await?;
    }
    let _ = writer.shutdown().await;
    Ok(())
}

async fn bridge_framed_streams(
    a: TlsStream<TcpStream>,
    b: TlsStream<TcpStream>,
    a_allow_input: bool,
    b_allow_input: bool,
    idle_timeout: Duration,
    max_kbps: u64,
    guard: Arc<crate::relay::guard::ActiveSessionGuard>,
) -> Result<()> {
    let (a_read, a_write) = tokio::io::split(a);
    let (b_read, b_write) = tokio::io::split(b);
    let limiter = TokenBucket::from_kbps(max_kbps).map(|b| Arc::new(Mutex::new(b)));
    let mut kick_rx = guard.kick_receiver();

    // 两个方向各自持有独立的顺序帧读取状态，绝不在 select! 中取消已读入半截的 TCP 帧。
    let mut task_ab = tokio::spawn(pump_direction(
        a_read,
        b_write,
        a_allow_input,
        limiter.clone(),
        guard.clone(),
    ));
    let mut task_ba = tokio::spawn(pump_direction(
        b_read,
        a_write,
        b_allow_input,
        limiter,
        guard.clone(),
    ));

    let mut idle_deadline = Instant::now() + idle_timeout;
    loop {
        if *kick_rx.borrow() {
            break;
        }
        let idle_sleep = sleep_until(idle_deadline);
        tokio::pin!(idle_sleep);
        tokio::select! {
            _ = &mut idle_sleep => {
                let idle_secs = (unix_now() - guard.last_activity_unix()).max(0) as u64;
                if idle_secs < idle_timeout.as_secs() {
                    idle_deadline = Instant::now() + Duration::from_secs(idle_timeout.as_secs() - idle_secs);
                    continue;
                }
                guard.mark_idle_reclaimed();
                break;
            }
            changed = kick_rx.changed() => {
                if changed.is_err() || *kick_rx.borrow() {
                    break;
                }
            }
            _ = &mut task_ab => break,
            _ = &mut task_ba => break,
        }
    }
    task_ab.abort();
    task_ba.abort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use kfr_core::extensions::tls_fallback::{
        RelayTransportOutcome, TlsFallbackTunnel, connect_relay_with_l3_fallback,
    };
    use kfr_protocol::signal::{RelayPeerRole, RelayTicket};
    use rustls::{
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        server::ParsedCertificate,
    };

    use super::*;

    fn test_tls_config() -> (Arc<rustls::ServerConfig>, String) {
        let cert = CertificateDer::from_pem_slice(include_bytes!(
            "../../tests/fixtures/localhost-test-cert.pem"
        ))
        .unwrap();
        let parsed = ParsedCertificate::try_from(&cert).unwrap();
        let digest = ring::digest::digest(
            &ring::digest::SHA256,
            parsed.subject_public_key_info().as_ref(),
        );
        let spki_hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let key = PrivateKeyDer::from_pem_slice(include_bytes!(
            "../../tests/fixtures/localhost-test-key.pem"
        ))
        .unwrap();
        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
        (Arc::new(cfg), spki_hex)
    }

    #[tokio::test]
    async fn kfr_core_l3_fallback_scheduler_connects_forwards_frames_and_honors_kick() {
        let (tls_cfg, spki_hex) = test_tls_config();
        let tickets = RelayTickets::new(true);
        let registry = RelayRegistry::new();
        let host_ticket = RelayTicket {
            ticket_id: "c3".repeat(32),
            session_id: "fb-sess".into(),
            tenant_id: "default".into(),
            host_device_id: "dev-host".into(),
            client_device_id: "dev-client".into(),
            requesting_user_id: "u-1".into(),
            role: RelayPeerRole::Host,
            allow_datagrams: true,
            allow_reliable_streams: true,
            max_bitrate_kbps: 20_000,
            expires_at_unix: unix_now() + 30,
        };
        let client_ticket = RelayTicket {
            ticket_id: "d4".repeat(32),
            role: RelayPeerRole::Client,
            ..host_ticket.clone()
        };
        tickets
            .insert_pair(&host_ticket, &client_ticket, false, unix_now())
            .unwrap();

        let server = TlsFallbackServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            tls_cfg,
            tickets,
            None,
            RelayConfig::default(),
            registry.clone(),
        )
        .await
        .unwrap();
        let addr = server.local_addr().unwrap();
        let srv_task = tokio::spawn(server.serve());

        // 错误 SPKI 指纹必须被 TLS 1.3 握手拒绝
        assert!(
            TlsFallbackTunnel::connect(addr, &"00".repeat(32), &host_ticket.ticket_id)
                .await
                .is_err()
        );

        // 模拟 UDP QUIC Relay 不可达，验证 kfr-core 自动无缝回退至真 TLS 1.3 L3 隧道
        let host_fut = connect_relay_with_l3_fallback(
            Duration::from_millis(20),
            || async { Err::<(), _>(anyhow::anyhow!("udp blocked")) },
            Some(addr),
            &spki_hex,
            &host_ticket.ticket_id,
        );
        let client_fut = TlsFallbackTunnel::connect(addr, &spki_hex, &client_ticket.ticket_id);
        let (host_outcome, mut client) = tokio::try_join!(host_fut, client_fut).unwrap();
        let mut host = match host_outcome {
            RelayTransportOutcome::L3Fallback(t) => t,
            RelayTransportOutcome::Quic(_) => panic!("expected L3 fallback"),
        };
        assert_eq!(host.session_tag(), client.session_tag());

        host.send_frame(FallbackFrameKind::Control, b"media-hello-ok")
            .await
            .unwrap();
        let (kind, payload) = client.recv_frame().await.unwrap().unwrap();
        assert_eq!(kind, FallbackFrameKind::Control);
        assert_eq!(payload, b"media-hello-ok");

        host.send_frame(FallbackFrameKind::Video, b"hevc-idr-frame")
            .await
            .unwrap();
        let (kind, payload) = client.recv_frame().await.unwrap().unwrap();
        assert_eq!(kind, FallbackFrameKind::Video);
        assert_eq!(payload, b"hevc-idr-frame");

        client
            .send_frame(FallbackFrameKind::Input, b"mouse-click")
            .await
            .unwrap();
        let (kind, payload) = host.recv_frame().await.unwrap().unwrap();
        assert_eq!(kind, FallbackFrameKind::Input);
        assert_eq!(payload, b"mouse-click");

        assert!(registry.kick_session(host.session_tag()));
        let closed = timeout(Duration::from_secs(2), host.recv_frame())
            .await
            .unwrap();
        assert!(matches!(closed, Ok(None) | Err(_)));
        srv_task.abort();
    }
}
