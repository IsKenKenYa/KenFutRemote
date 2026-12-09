//! 保持同一条端到端 QUIC 连接，切换底层中转或 WireGuard 数据报路径。

use std::{
    fmt,
    io::{self, IoSliceMut},
    net::{IpAddr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use kfr_protocol::signal::{PACKET_RELAY_MTU, PathCandidates, RelayPeerRole};
use quinn::{
    AsyncUdpSocket, Connection, Endpoint, EndpointConfig, ServerConfig, TokioRuntime, UdpPoller,
    udp::{RecvMeta, Transmit},
};
use serde::Serialize;
use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot},
    task::AbortHandle,
    time::{MissedTickBehavior, interval, timeout},
};
use tokio_tungstenite::tungstenite::Message;

use crate::udp::{UDP_SOCKET_BUFFER_BYTES, bind_udp_with_buffers};

use super::{
    p2p::{
        NatType, discover_srflx_and_nat_type, interface_candidates, mapped_candidate,
        symmetric_targets,
    },
    websocket::DerpSocket,
    wg_tunnel::{BUFFER_SIZE, TunnelOutput, WireGuardKey, WireGuardTunnel},
};

const QUEUE_CAPACITY: usize = 128;
const PROBE_INTERVAL: Duration = Duration::from_millis(10);
const STUN_TIMEOUT: Duration = Duration::from_millis(300);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const RELAY_KEEPALIVE: Duration = Duration::from_secs(2);
const PUNCH_TIMEOUT: Duration = Duration::from_secs(15);
const PORTS_PER_TICK: usize = 16;
const PROBE_COUNT: u8 = 64;
const PROBE_GRACE_TICKS: u8 = 30;
const MAX_PATH_CANDIDATES: usize = 16;
const MEDIA: u8 = 0;
const PROBE: u8 = 1;
const ACK: u8 = 2;
pub const PATH_MTU: u16 = PACKET_RELAY_MTU;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Derp,
    QuicRelay,
    Lan,
    TailscaleVip,
    EasyTierVip,
    WireGuardIpv6,
    WireGuardCone,
    WireGuardNat4,
}

impl Route {
    pub fn tag(self, hybrid: bool) -> &'static str {
        let tag = match self {
            Self::Derp => "DERP-Relay-PQ",
            Self::QuicRelay => "QUIC-Relay-PQ",
            Self::Lan => "LAN",
            Self::TailscaleVip => "Tailscale-VIP",
            Self::EasyTierVip => "EasyTier-VIP",
            Self::WireGuardIpv6 => "WG-P2P-IPv6-PQ",
            Self::WireGuardCone => "WG-P2P-Cone-PQ",
            Self::WireGuardNat4 => "WG-P2P-NAT4-PQ",
        };
        if hybrid {
            tag
        } else {
            tag.strip_suffix("-PQ").unwrap_or(tag)
        }
    }

    pub fn direct(ip: IpAddr) -> Option<Self> {
        match ip.to_canonical() {
            IpAddr::V4(ip) => match ip.octets() {
                [100, 64..=127, ..] => Some(Self::TailscaleVip),
                [10, 144, ..] => Some(Self::EasyTierVip),
                _ if ip.is_private() || ip.is_loopback() => Some(Self::Lan),
                _ => None,
            },
            IpAddr::V6(ip) if matches!(ip.segments(), [0xfd7a, 0x115c, 0xa1e0, ..]) => {
                Some(Self::TailscaleVip)
            }
            IpAddr::V6(ip) if ip.is_unique_local() || ip.is_loopback() => Some(Self::Lan),
            _ => None,
        }
    }

    fn wireguard(address: SocketAddr, nat_type: NatType) -> Self {
        Self::direct(address.ip()).unwrap_or_else(|| {
            match (address.ip().to_canonical(), nat_type) {
                (IpAddr::V6(_), _) => Self::WireGuardIpv6,
                (_, NatType::Symmetric) => Self::WireGuardNat4,
                _ => Self::WireGuardCone,
            }
        })
    }

    fn read(value: u8) -> Self {
        match value {
            x if x == Self::QuicRelay as u8 => Self::QuicRelay,
            x if x == Self::Lan as u8 => Self::Lan,
            x if x == Self::TailscaleVip as u8 => Self::TailscaleVip,
            x if x == Self::EasyTierVip as u8 => Self::EasyTierVip,
            x if x == Self::WireGuardIpv6 as u8 => Self::WireGuardIpv6,
            x if x == Self::WireGuardCone as u8 => Self::WireGuardCone,
            x if x == Self::WireGuardNat4 as u8 => Self::WireGuardNat4,
            _ => Self::Derp,
        }
    }
}

pub struct LocalPath {
    socket: UdpSocket,
    key: WireGuardKey,
    pub candidates: Vec<SocketAddr>,
    pub nat: NatType,
    pub mapped: Vec<SocketAddr>,
}

impl LocalPath {
    pub fn bind(bind: SocketAddr) -> Result<Self> {
        let socket = UdpSocket::from_std(bind_udp_with_buffers(bind, UDP_SOCKET_BUFFER_BYTES)?)?;
        let addr = socket.local_addr()?;
        let candidates = if addr.ip().is_unspecified() {
            Vec::new()
        } else {
            vec![addr]
        };
        Ok(Self {
            socket,
            key: WireGuardKey::generate()?,
            candidates,
            nat: NatType::Unknown,
            mapped: Vec::new(),
        })
    }

    pub async fn discover(stun_servers: &[SocketAddr]) -> Result<Self> {
        let mut local = Self::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)))?;
        let port = local.socket.local_addr()?.port();
        let (stun, mapped, interfaces) = tokio::join!(
            discover_srflx_and_nat_type(&local.socket, stun_servers, STUN_TIMEOUT),
            mapped_candidate(port),
            tokio::task::spawn_blocking(move || interface_candidates(port)),
        );
        local
            .candidates
            .extend(interfaces??.into_iter().map(|candidate| candidate.address));
        let mapping = mapped.inspect_err(|_| tracing::trace!("UDP mapping unavailable")).ok();
        let wan_candidates = mapping.into_iter().chain(stun.candidates);
        // 为公网映射留出位置，即使本机有很多网络接口。
        local.candidates.truncate(MAX_PATH_CANDIDATES.saturating_sub(wan_candidates.size_hint().0));
        for candidate in wan_candidates {
            if !local.candidates.contains(&candidate.address) {
                local.candidates.push(candidate.address);
            }
        }
        local.nat = stun.nat_type;
        local.mapped = stun.mapped_addresses;
        Ok(local)
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.key.public_key()
    }

    pub fn offer(&self) -> PathCandidates {
        PathCandidates {
            candidate_addrs: self.candidates.clone(),
            wireguard_public_key: self.public_key(),
            nat: self.nat,
            mapped: self.mapped.clone(),
        }
    }
}

pub struct MagicSock {
    local: SocketAddr,
    peer: SocketAddr,
    relay_tx: mpsc::Sender<Bytes>,
    direct_tx: mpsc::Sender<Bytes>,
    incoming: Mutex<mpsc::Receiver<Bytes>>,
    active: Arc<AtomicU8>,
    diagnostics: Arc<Mutex<PunchDiagnostics>>,
    relay: Route,
    peer_ip: Option<IpAddr>,
    upgrade: Mutex<Option<oneshot::Sender<Path>>>,
    workers: [AbortHandle; 2],
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct PunchDiagnostics {
    pub local_nat: NatType,
    pub local_candidate_count: usize,
    pub peer_candidate_count: usize,
    pub status: PunchStatus,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PunchStatus {
    Discovering,
    Exchanging,
    Probing,
    Connected,
    ProbeTimeout,
    Degraded,
    ExchangeFailed,
    DirectPathFailed,
    RelayClosed,
}

impl PunchDiagnostics {
    fn set_status(state: &Mutex<Self>, status: PunchStatus) {
        state.lock().expect("punch diagnostics lock poisoned").status = status;
    }
}

pub enum PacketRelay {
    Derp(Box<DerpSocket>),
    Quic {
        connection: Connection,
        peer_ip: Option<IpAddr>,
    },
}

impl From<DerpSocket> for PacketRelay {
    fn from(relay: DerpSocket) -> Self {
        Self::Derp(Box::new(relay))
    }
}

impl MagicSock {
    pub fn start(transport: impl Into<PacketRelay>, role: RelayPeerRole) -> Arc<Self> {
        let transport = transport.into();
        let (relay, peer_ip) = match &transport {
            PacketRelay::Derp(socket) => (Route::Derp, socket.peer_ip),
            PacketRelay::Quic { peer_ip, .. } => (Route::QuicRelay, *peer_ip),
        };
        let host = SocketAddr::from(([192, 0, 2, 1], 52_888));
        let client = SocketAddr::from(([192, 0, 2, 2], 52_888));
        let (local, peer) = match role {
            RelayPeerRole::Host => (host, client),
            RelayPeerRole::Client => (client, host),
        };
        let (relay_tx, relay_rx) = mpsc::channel(QUEUE_CAPACITY);
        let (direct_tx, direct_rx) = mpsc::channel(QUEUE_CAPACITY);
        let (incoming_tx, incoming_rx) = mpsc::channel(QUEUE_CAPACITY);
        let (path_tx, path_rx) = oneshot::channel::<Path>();
        let active = Arc::new(AtomicU8::new(relay as u8));
        let diagnostics = Arc::new(Mutex::new(PunchDiagnostics {
            local_nat: NatType::Unknown,
            local_candidate_count: 0,
            peer_candidate_count: 0,
            status: PunchStatus::Discovering,
        }));
        let direct_task = tokio::spawn({
            let active = active.clone();
            let incoming_tx = incoming_tx.clone();
            let diagnostics = diagnostics.clone();
            async move {
                if let Ok(path) = path_rx.await {
                    let result = path.run(direct_rx, incoming_tx, &active, relay, &diagnostics).await;
                    active.store(relay as u8, Ordering::Release);
                    if let Err(error) = result {
                        PunchDiagnostics::set_status(&diagnostics, PunchStatus::DirectPathFailed);
                        tracing::trace!(%error, "WireGuard path ended");
                    }
                }
            }
        });
        let stop_direct = direct_task.abort_handle();
        let relay_diagnostics = diagnostics.clone();
        let relay_task = tokio::spawn(async move {
            let result = match transport {
                PacketRelay::Derp(derp) => relay_packets(*derp, relay_rx, incoming_tx).await,
                PacketRelay::Quic { connection, .. } => {
                    quic_packets(connection, relay_rx, incoming_tx).await
                }
            };
            stop_direct.abort();
            PunchDiagnostics::set_status(&relay_diagnostics, PunchStatus::RelayClosed);
            if let Err(error) = result {
                tracing::trace!(%error, "MagicSock relay path ended");
            }
        });
        Arc::new(Self {
            local,
            peer,
            relay_tx,
            direct_tx,
            incoming: Mutex::new(incoming_rx),
            active,
            diagnostics,
            relay,
            peer_ip,
            upgrade: Mutex::new(Some(path_tx)),
            workers: [relay_task.abort_handle(), direct_task.abort_handle()],
        })
    }

    pub fn endpoint(self: &Arc<Self>, config: Option<ServerConfig>) -> Result<Endpoint> {
        let mut endpoint = EndpointConfig::default();
        endpoint.max_udp_payload_size(PATH_MTU)?;
        Ok(Endpoint::new_with_abstract_socket(
            endpoint,
            config,
            self.clone(),
            Arc::new(TokioRuntime),
        )?)
    }

    pub fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    pub fn route(&self) -> Route {
        Route::read(self.active.load(Ordering::Acquire))
    }

    pub fn diagnostics(&self) -> PunchDiagnostics {
        *self.diagnostics.lock().expect("punch diagnostics lock poisoned")
    }

    pub(crate) fn record_candidates(&self, local: &LocalPath) {
        let mut state = self.diagnostics.lock().expect("punch diagnostics lock poisoned");
        state.local_nat = local.nat;
        state.local_candidate_count = local.candidates.len();
        state.status = PunchStatus::Exchanging;
    }

    pub(crate) fn record_exchange_failure(&self) {
        PunchDiagnostics::set_status(&self.diagnostics, PunchStatus::ExchangeFailed);
    }

    pub fn upgrade(
        &self,
        local: LocalPath,
        remote: PathCandidates,
        preshared: Option<[u8; 32]>,
    ) -> Result<()> {
        let PathCandidates {
            candidate_addrs: mut candidates,
            wireguard_public_key,
            nat: peer_nat,
            mapped,
        } = remote;
        ensure!(
            !candidates.is_empty() && candidates.len() <= MAX_PATH_CANDIDATES,
            "invalid WireGuard candidate count"
        );
        ensure!(
            candidates.iter().all(|addr| addr.port() != 0
                && !addr.ip().is_multicast()
                && !addr.ip().is_unspecified()),
            "invalid WireGuard candidate address"
        );
        candidates.sort_by_key(|address| match Route::wireguard(*address, peer_nat) {
            Route::Lan | Route::TailscaleVip | Route::EasyTierVip => 0,
            Route::WireGuardIpv6 => 1,
            _ => 2,
        });
        let spray = if peer_nat == NatType::Symmetric {
            symmetric_targets(&mapped, self.peer_ip)?
        } else {
            Vec::new()
        };
        let dual_stack = local.socket.local_addr()?.is_ipv6();
        let route_nat = if local.nat == NatType::Symmetric {
            NatType::Symmetric
        } else {
            peer_nat
        };
        let tunnel = WireGuardTunnel::new(local.key, wireguard_public_key, preshared)?;
        {
            let mut state = self.diagnostics.lock().expect("punch diagnostics lock poisoned");
            state.local_nat = local.nat;
            state.local_candidate_count = local.candidates.len();
            state.peer_candidate_count = candidates.len();
            state.status = PunchStatus::Probing;
        }
        self.upgrade
            .lock()
            .expect("MagicSock upgrade lock poisoned")
            .take()
            .context("MagicSock path already configured")?
            .send(Path {
                socket: local.socket,
                tunnel,
                candidates,
                route_nat,
                spray: spray.into_iter(),
                dual_stack,
            })
            .map_err(|_| anyhow::anyhow!("MagicSock path worker stopped"))
    }
}

impl fmt::Debug for MagicSock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MagicSock")
            .field("route", &self.route())
            .finish()
    }
}

impl Drop for MagicSock {
    fn drop(&mut self) {
        for worker in &self.workers {
            worker.abort();
        }
    }
}

#[derive(Debug)]
struct Writable;

impl UdpPoller for Writable {
    fn poll_writable(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncUdpSocket for MagicSock {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Writable)
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        if transmit.destination != self.peer || transmit.contents.len() > usize::from(PATH_MTU) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let direct = self.route() != self.relay;
        let tx = if direct {
            &self.direct_tx
        } else {
            &self.relay_tx
        };
        match tx.try_reserve() {
            // UDP 丢包语义保留给 QUIC 自己的拥塞控制。
            Ok(permit) => {
                permit.send(Bytes::copy_from_slice(transmit.contents));
                Ok(())
            }
            Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) if direct => {
                self.active.store(self.relay as u8, Ordering::Release);
                match self
                    .relay_tx
                    .try_send(Bytes::copy_from_slice(transmit.contents))
                {
                    Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        Err(io::ErrorKind::BrokenPipe.into())
                    }
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut incoming = self
            .incoming
            .lock()
            .expect("MagicSock receive lock poisoned");
        match incoming.poll_recv(cx) {
            Poll::Ready(Some(packet)) => {
                bufs[0][..packet.len()].copy_from_slice(&packet);
                meta[0] = RecvMeta {
                    addr: self.peer,
                    len: packet.len(),
                    stride: packet.len(),
                    ecn: None,
                    dst_ip: Some(self.local.ip()),
                };
                Poll::Ready(Ok(1))
            }
            Poll::Ready(None) => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            Poll::Pending => Poll::Pending,
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}

async fn relay_packets(
    relay: DerpSocket,
    mut outgoing: mpsc::Receiver<Bytes>,
    incoming: mpsc::Sender<Bytes>,
) -> Result<()> {
    let (mut sink, mut stream) = relay.socket.split();
    let send = async {
        let mut heartbeat = interval(RELAY_KEEPALIVE);
        loop {
            let message = tokio::select! {
                bytes = outgoing.recv() => match bytes {
                    Some(bytes) => Message::Binary(bytes),
                    None => break,
                },
                _ = heartbeat.tick() => Message::Ping(Bytes::new()),
            };
            timeout(WRITE_TIMEOUT, sink.send(message)).await??;
        }
        Ok::<(), anyhow::Error>(())
    };
    let receive = async {
        while let Some(message) = stream.next().await {
            match message? {
                Message::Binary(bytes)
                    if !bytes.is_empty() && bytes.len() <= usize::from(PATH_MTU) =>
                {
                    if let Err(mpsc::error::TrySendError::Closed(_)) = incoming.try_send(bytes) {
                        break;
                    }
                }
                Message::Binary(bytes) if bytes.is_empty() => {}
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Close(_) => break,
                _ => anyhow::bail!("invalid QUIC packet from DERP"),
            }
        }
        Ok(())
    };
    tokio::select! { result = send => result, result = receive => result }
}

async fn quic_packets(
    conn: Connection,
    mut outgoing: mpsc::Receiver<Bytes>,
    incoming: mpsc::Sender<Bytes>,
) -> Result<()> {
    let send = async {
        let mut heartbeat = interval(RELAY_KEEPALIVE);
        loop {
            let bytes = tokio::select! {
                bytes = outgoing.recv() => match bytes {
                    Some(bytes) => bytes,
                    None => break,
                },
                _ = heartbeat.tick() => Bytes::new(),
            };
            if conn
                .max_datagram_size()
                .is_some_and(|limit| bytes.len() <= limit)
            {
                conn.send_datagram(bytes)?;
            } else {
                timeout(WRITE_TIMEOUT, async {
                    let mut stream = conn.open_uni().await?;
                    stream.write_all(&bytes).await?;
                    stream.finish()?;
                    Ok::<(), anyhow::Error>(())
                })
                .await??;
            }
        }
        Ok(())
    };
    let recv = async {
        loop {
            let data = tokio::select! {
                datagram = conn.read_datagram() => datagram?,
                stream = conn.accept_uni() => timeout(WRITE_TIMEOUT, stream?.read_to_end(usize::from(PATH_MTU))).await??.into(),
            };
            ensure!(
                data.len() <= usize::from(PATH_MTU),
                "oversized QUIC relay packet"
            );
            if !data.is_empty()
                && let Err(mpsc::error::TrySendError::Closed(_)) = incoming.try_send(data)
            {
                break;
            }
        }
        Ok(())
    };
    tokio::select! { result = send => result, result = recv => result }
}

struct Path {
    socket: UdpSocket,
    tunnel: WireGuardTunnel,
    candidates: Vec<SocketAddr>,
    route_nat: NatType,
    spray: std::vec::IntoIter<SocketAddr>,
    dual_stack: bool,
}

impl Path {
    async fn run(
        mut self,
        mut outgoing: mpsc::Receiver<Bytes>,
        incoming: mpsc::Sender<Bytes>,
        active: &AtomicU8,
        fallback: Route,
        diagnostics: &Mutex<PunchDiagnostics>,
    ) -> Result<()> {
        let mut schedule = interval(PROBE_INTERVAL);
        schedule.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut peer = None;
        let mut window = ProbeWindow::default();
        let mut received = [0; BUFFER_SIZE];
        let mut encrypted = [0; BUFFER_SIZE];
        let mut frame = [0; PATH_MTU as usize + 1];
        let mut initiation = Bytes::new();
        let mut ticks: u32 = 0;
        let punch_deadline = tokio::time::Instant::now() + PUNCH_TIMEOUT;
        let mut path_confirmed = false;
        loop {
            tokio::select! {
                _ = schedule.tick() => {
                    if !path_confirmed && tokio::time::Instant::now() >= punch_deadline {
                        PunchDiagnostics::set_status(diagnostics, PunchStatus::ProbeTimeout);
                        return Ok(());
                    }
                    let tick = ticks;
                    ticks = ticks.wrapping_add(1);
                    if tick.is_multiple_of(100)
                        && let TunnelOutput::Network(bytes) = self.tunnel.tick(&mut encrypted)?
                    {
                        self.send_network(bytes, peer).await;
                    }
                    if !self.tunnel.ready() {
                        if let TunnelOutput::Network(bytes) = self.tunnel.initiate(&mut encrypted)? {
                            initiation = Bytes::copy_from_slice(bytes);
                        }
                        if !initiation.is_empty() && tick.is_multiple_of(8) {
                            self.send_network(&initiation, None).await;
                        }
                        if !initiation.is_empty() {
                            for _ in 0..PORTS_PER_TICK {
                                let Some(address) = self.spray.next() else { break };
                                self.send_network(&initiation, Some(address)).await;
                            }
                        }
                        continue;
                    }
                    if let Some(result) = window.advance() {
                        let route = peer.filter(|_| result).map_or(fallback, |address| Route::wireguard(address, self.route_nat));
                        active.store(route as u8, Ordering::Release);
                        if !result {
                            if peer.is_some() {
                                PunchDiagnostics::set_status(diagnostics, PunchStatus::Degraded);
                            }
                            peer = None;
                        }
                    }
                    if let Some(probe) = window.probe()
                        && let TunnelOutput::Network(bytes) = self.tunnel.send(&probe, &mut encrypted)?
                    {
                        self.send_network(bytes, peer).await;
                    }
                }
                packet = outgoing.recv() => {
                    let Some(packet) = packet else { return Ok(()) };
                    frame[1..packet.len() + 1].copy_from_slice(&packet);
                    if let Some(target) = peer
                        && let TunnelOutput::Network(bytes) = self.tunnel.send(&frame[..packet.len() + 1], &mut encrypted)?
                    {
                        self.send_network(bytes, Some(target)).await;
                    }
                }
                datagram = self.socket.recv_from(&mut received) => {
                    let (len, source) = datagram?;
                    match self.tunnel.receive(source.ip(), &received[..len], &mut encrypted) {
                        Ok(TunnelOutput::Network(bytes)) => self.send_network(bytes, Some(source)).await,
                        Ok(TunnelOutput::Payload([MEDIA, packet @ ..])) if !packet.is_empty() && packet.len() <= usize::from(PATH_MTU) => {
                            if let Err(mpsc::error::TrySendError::Closed(_)) = incoming.try_send(Bytes::copy_from_slice(packet)) {
                                return Ok(());
                            }
                        }
                        Ok(TunnelOutput::Payload([PROBE, round, sequence])) => {
                            let ack = [ACK, *round, *sequence];
                            if let TunnelOutput::Network(bytes) = self.tunnel.send(&ack, &mut encrypted)? {
                                self.send_network(bytes, Some(source)).await;
                            }
                        }
                        Ok(TunnelOutput::Payload([ACK, round, sequence]))
                            if peer.is_none_or(|current| current == source) && window.ack(*round, *sequence) =>
                        {
                            if peer.is_none() {
                                let route = Route::wireguard(source, self.route_nat);
                                active.store(route as u8, Ordering::Release);
                                PunchDiagnostics::set_status(diagnostics, PunchStatus::Connected);
                            }
                            peer = Some(source);
                            path_confirmed = true;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    async fn send_network(&self, bytes: &[u8], peer: Option<SocketAddr>) {
        for &address in peer
            .as_slice()
            .iter()
            .chain(self.candidates.iter().filter(|_| peer.is_none()))
        {
            let target = match address {
                SocketAddr::V4(v4) if self.dual_stack => {
                    SocketAddr::new(v4.ip().to_ipv6_mapped().into(), v4.port())
                }
                v6 => v6,
            };
            if let Err(error) = self.socket.send_to(bytes, target).await {
                tracing::trace!(kind = ?error.kind(), "WireGuard datagram could not be sent");
            }
        }
    }
}

#[derive(Default)]
struct ProbeWindow {
    round: u8,
    index: u8,
    acks: u64,
}

impl ProbeWindow {
    fn advance(&mut self) -> Option<bool> {
        if self.index < PROBE_COUNT + PROBE_GRACE_TICKS {
            return None;
        }
        let healthy =
            (u32::from(PROBE_COUNT) - self.acks.count_ones()) * 100 < u32::from(PROBE_COUNT) * 2;
        self.round = self.round.wrapping_add(1);
        self.index = 0;
        self.acks = 0;
        Some(healthy)
    }

    fn probe(&mut self) -> Option<[u8; 3]> {
        let sequence = self.index;
        self.index += 1;
        (sequence < PROBE_COUNT).then_some([PROBE, self.round, sequence])
    }

    fn ack(&mut self, round: u8, sequence: u8) -> bool {
        if round != self.round || sequence >= self.index.min(PROBE_COUNT) {
            return false;
        }
        self.acks |= 1u64 << sequence;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_lan_and_mesh_routes_before_using_an_overlay() {
        for (ip, expected) in [
            ("192.168.1.8", "LAN"),
            ("100.64.0.9", "Tailscale-VIP"),
            ("fd7a:115c:a1e0::9", "Tailscale-VIP"),
            ("10.144.0.8", "EasyTier-VIP"),
        ] {
            assert_eq!(
                Route::direct(ip.parse().unwrap()).map(|route| route.tag(true)),
                Some(expected)
            );
        }
        assert_eq!(Route::direct("192.0.2.10".parse().unwrap()), None);
        for (addr, nat, expected) in [
            (
                "[2001:db8::1]:53249",
                NatType::OpenInternet,
                "WG-P2P-IPv6-PQ",
            ),
            ("192.0.2.3:53249", NatType::Cone, "WG-P2P-Cone-PQ"),
            ("192.0.2.3:53249", NatType::Symmetric, "WG-P2P-NAT4-PQ"),
        ] {
            assert_eq!(
                Route::wireguard(addr.parse().unwrap(), nat).tag(true),
                expected
            );
        }
        assert_eq!(Route::Derp.tag(false), "DERP-Relay");
    }

    #[test]
    fn probe_threshold_rejects_two_losses_out_of_sixty_four() {
        for (lost, healthy) in [(1, true), (2, false)] {
            let mut window = ProbeWindow::default();
            for _ in 0..PROBE_COUNT + PROBE_GRACE_TICKS {
                if let Some([_, round, sequence]) = window.probe()
                    && sequence >= lost
                {
                    assert!(!window.ack(round.wrapping_add(1), sequence));
                    assert!(window.ack(round, sequence));
                    assert!(window.ack(round, sequence));
                }
            }
            assert_eq!(window.advance(), Some(healthy));
        }
    }
}
