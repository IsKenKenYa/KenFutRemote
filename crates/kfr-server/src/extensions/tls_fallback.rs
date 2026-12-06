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
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::{Instant, sleep_until, timeout},
};

use crate::{
    relay::{RelayConfig, RelayRegistry, TokenBucket},
    signal::{RelayGrant, RelayTickets, decode_hex},
    storage::ServerStorage,
    unix_now,
};

/// 单帧最大负载上限（4 MiB），防止恶意超长帧耗尽内存。
pub const MAX_FALLBACK_FRAME_BYTES: usize = 4 * 1024 * 1024;
const TICKET_HEX_LEN: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum FallbackFrameKind {
    Control = 0,
    Video = 1,
    Audio = 2,
    Input = 3,
}

impl FallbackFrameKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Control),
            1 => Some(Self::Video),
            2 => Some(Self::Audio),
            3 => Some(Self::Input),
            _ => None,
        }
    }
}

pub struct TlsFallbackServer {
    listener: TcpListener,
    tickets: RelayTickets,
    storage: Option<Arc<dyn ServerStorage>>,
    relay_cfg: RelayConfig,
    registry: RelayRegistry,
}

impl TlsFallbackServer {
    pub async fn bind(
        addr: SocketAddr,
        tickets: RelayTickets,
        storage: Option<Arc<dyn ServerStorage>>,
        relay_cfg: RelayConfig,
        registry: RelayRegistry,
    ) -> Result<Self> {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("binding L3 TLS/TCP fallback relay on {addr}"))?;
        Ok(Self {
            listener,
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
        tracing::info!(addr = %self.listener.local_addr()?, "L3 TCP/TLS fallback relay listening");
        let waiting: WaitingMap = Arc::default();
        loop {
            let (stream, _) = self.listener.accept().await?;
            let _ = stream.set_nodelay(true);
            let tickets = self.tickets.clone();
            let storage = self.storage.clone();
            let waiting = waiting.clone();
            let relay_cfg = self.relay_cfg;
            let registry = self.registry.clone();
            tokio::spawn(async move {
                if let Err(err) =
                    handle_peer(stream, tickets, storage, waiting, relay_cfg, registry).await
                {
                    tracing::trace!(%err, "L3 fallback peer ended");
                }
            });
        }
    }
}

struct FallbackPeer {
    stream: TcpStream,
    grant: RelayGrant,
}

type WaitingMap = Arc<Mutex<HashMap<u64, (RelayGrant, oneshot::Sender<FallbackPeer>)>>>;

async fn handle_peer(
    mut stream: TcpStream,
    tickets: RelayTickets,
    storage: Option<Arc<dyn ServerStorage>>,
    waiting: WaitingMap,
    relay_cfg: RelayConfig,
    registry: RelayRegistry,
) -> Result<()> {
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

async fn read_raw_frame<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; 5];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    ensure!(
        len <= MAX_FALLBACK_FRAME_BYTES,
        "fallback frame length {len} exceeds maximum {MAX_FALLBACK_FRAME_BYTES}"
    );
    let kind = header[4];
    ensure!(
        FallbackFrameKind::from_u8(kind).is_some(),
        "unknown fallback frame kind {kind}"
    );
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    Ok(Some((kind, payload)))
}

async fn write_raw_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    kind: u8,
    payload: &[u8],
) -> Result<()> {
    ensure!(
        payload.len() <= MAX_FALLBACK_FRAME_BYTES,
        "fallback frame exceeds max length"
    );
    let mut header = [0u8; 5];
    header[..4].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    header[4] = kind;
    writer.write_all(&header).await?;
    writer.write_all(payload).await?;
    Ok(())
}

async fn pump_direction(
    mut reader: tokio::net::tcp::OwnedReadHalf,
    mut writer: tokio::net::tcp::OwnedWriteHalf,
    allow_input_frames: bool,
    limiter: Option<Arc<Mutex<TokenBucket>>>,
    guard: Arc<crate::relay::guard::ActiveSessionGuard>,
) -> Result<()> {
    while let Some((kind, payload)) = read_raw_frame(&mut reader).await? {
        if kind == FallbackFrameKind::Input as u8 && !allow_input_frames {
            continue;
        }
        let delay = limiter
            .as_ref()
            .and_then(|b| b.lock().ok().map(|mut bucket| bucket.consume_or_delay(payload.len() + 5)))
            .unwrap_or(Duration::ZERO);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        guard.record_bytes(payload.len() + 5);
        write_raw_frame(&mut writer, kind, &payload).await?;
    }
    let _ = writer.shutdown().await;
    Ok(())
}

async fn bridge_framed_streams(
    a: TcpStream,
    b: TcpStream,
    a_allow_input: bool,
    b_allow_input: bool,
    idle_timeout: Duration,
    max_kbps: u64,
    guard: Arc<crate::relay::guard::ActiveSessionGuard>,
) -> Result<()> {
    let (a_read, a_write) = a.into_split();
    let (b_read, b_write) = b.into_split();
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

/// 客户端 L3 回退隧道句柄，用于 UDP 完全受阻环境下的帧与控制消息收发。
pub struct TlsFallbackTunnel {
    stream: TcpStream,
    session_tag: u64,
}

impl TlsFallbackTunnel {
    pub async fn connect(addr: SocketAddr, ticket_id: &str) -> Result<Self> {
        ensure!(
            ticket_id.len() == TICKET_HEX_LEN && decode_hex::<32>(ticket_id).is_some(),
            "invalid fallback ticket_id"
        );
        let mut stream = TcpStream::connect(addr).await?;
        let _ = stream.set_nodelay(true);
        stream.write_all(ticket_id.as_bytes()).await?;
        let mut tag_buf = [0u8; 8];
        stream.read_exact(&mut tag_buf).await?;
        Ok(Self {
            stream,
            session_tag: u64::from_be_bytes(tag_buf),
        })
    }

    pub fn session_tag(&self) -> u64 {
        self.session_tag
    }

    pub async fn send_frame(&mut self, kind: FallbackFrameKind, payload: &[u8]) -> Result<()> {
        write_raw_frame(&mut self.stream, kind as u8, payload).await
    }

    pub async fn recv_frame(&mut self) -> Result<Option<(FallbackFrameKind, Vec<u8>)>> {
        let Some((raw_kind, payload)) = read_raw_frame(&mut self.stream).await? else {
            return Ok(None);
        };
        let kind = FallbackFrameKind::from_u8(raw_kind)
            .ok_or_else(|| anyhow::anyhow!("unknown frame kind {raw_kind}"))?;
        Ok(Some((kind, payload)))
    }
}

#[cfg(test)]
mod tests {
    use kfr_protocol::signal::{RelayPeerRole, RelayTicket};

    use super::*;

    #[tokio::test]
    async fn l3_fallback_pairs_forwards_frames_and_supports_operator_kick() {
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
            tickets,
            None,
            RelayConfig::default(),
            registry.clone(),
        )
        .await
        .unwrap();
        let addr = server.local_addr().unwrap();
        let srv_task = tokio::spawn(server.serve());

        let (mut host, mut client) = tokio::try_join!(
            TlsFallbackTunnel::connect(addr, &host_ticket.ticket_id),
            TlsFallbackTunnel::connect(addr, &client_ticket.ticket_id),
        )
        .unwrap();
        assert_eq!(host.session_tag(), client.session_tag());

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

        // Operator kick closes the active L3 session immediately
        assert!(registry.kick_session(host.session_tag()));
        let closed = timeout(Duration::from_secs(2), host.recv_frame())
            .await
            .unwrap();
        assert!(matches!(closed, Ok(None) | Err(_)));
        srv_task.abort();
    }
}
