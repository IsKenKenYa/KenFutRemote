use std::{
    collections::{HashMap, hash_map::Entry},
    io,
    net::{Ipv6Addr, SocketAddr, SocketAddrV6},
    sync::{Arc, Mutex},
    time::{Duration, Instant as FrameTime, SystemTime, UNIX_EPOCH},
};

use bytecodec::{DecodeExt, EncodeExt};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use hbb_common::{
    sodiumoxide::{
        self,
        crypto::{auth::hmacsha256, secretbox},
    },
    tokio::{
        self,
        net::{TcpStream, UdpSocket},
        sync::{broadcast, mpsc},
        task::JoinHandle,
        time::{Instant, timeout, timeout_at},
    },
};
use socket2::{Domain, Protocol, Socket, Type};
use stun_codec::{
    Message, MessageClass, MessageDecoder, MessageEncoder, TransactionId,
    rfc5389::{Attribute, attributes::XorMappedAddress, methods::BINDING},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{
        Message as WsMessage,
        client::IntoClientRequest,
        http::{HeaderValue, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};

use super::{
    TransportTier,
    pacer::Pacer,
    udp_fec::{
        DatagramError, FecStats, FrameReassembler, HEADER_LEN, MAX_DATAGRAM_LEN, SessionToken,
        VideoFrame, packetize,
    },
    ws_signal_client::{Candidate, PunchStart, WsRelayEndpoint, tls_connector},
};

const SOCKET_BUFFER: usize = 8 * 1024 * 1024;
const DIRECT_WINDOW: Duration = Duration::from_millis(600);
const MAX_START_DELAY: Duration = Duration::from_millis(20);
const PROBE_INTERVAL: Duration = Duration::from_millis(12);
const RELAY_WINDOW: Duration = Duration::from_secs(2);
const RELAY_RETRY: Duration = Duration::from_millis(25);
const RELAY_KEEPALIVE: Duration = Duration::from_secs(10);
const UPGRADE_INTERVAL: Duration = Duration::from_secs(4);
const MAX_UPGRADE_ATTEMPTS: u8 = 6;
const WS_RELAY_MAX_FRAME_BYTES: usize = 256 * 1024;
const RECEIVE_QUEUE: usize = 1024;
const RELAY_HEADER: usize = 24;
const REGISTER: u8 = 1;
const DATA: u8 = 2;
const KEEPALIVE: u8 = 3;
const REGISTER_ACK: u8 = 0x81;
const AUTH_HEADER: usize = 21 + secretbox::NONCEBYTES;
const AUTH_OVERHEAD: usize = AUTH_HEADER + secretbox::MACBYTES + 1;
const VERSION: u8 = 2;
const PROBE: u8 = 1;
const PROBE_ACK: u8 = 2;
const SELECT: u8 = 3;
const SELECT_ACK: u8 = 4;
const VIDEO: u8 = 5;
const CONFIRM: u8 = 6;
const MEDIA_HEARTBEAT: u8 = 7;
const MEDIA_RELAY_REQUEST: u8 = 8;
const MEDIA_LOSS_NOTIFY: u8 = 9;

type Packets = HashMap<SessionToken, mpsc::Sender<Packet>>;
#[cfg(test)]
type PacketFilter = Arc<Mutex<Option<Box<dyn FnMut(SocketAddr, &[u8]) -> bool + Send>>>>;

#[derive(Clone)]
struct Packet {
    from: SocketAddr,
    bytes: Vec<u8>,
}

/// 一个 UDP 端口承载该进程的候选地址与各路媒体会话。
pub struct MediaEndpoint {
    socket: Arc<UdpSocket>,
    inboxes: Arc<Mutex<Packets>>,
    stun_replies: broadcast::Sender<Packet>,
    receiver: JoinHandle<()>,
    #[cfg(test)]
    pub(super) drop_received: PacketFilter,
}

impl MediaEndpoint {
    pub fn open() -> io::Result<Arc<Self>> {
        Ok(Self::start(Self::bind()?))
    }

    pub(crate) fn bind() -> io::Result<UdpSocket> {
        let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_only_v6(false)?;
        if let Err(error) = socket.set_recv_buffer_size(SOCKET_BUFFER) {
            hbb_common::log::warn!(
                "Could not set the UDP receive buffer to 8 MiB: {}",
                error.kind()
            );
        }
        if let Err(error) = socket.set_send_buffer_size(SOCKET_BUFFER) {
            hbb_common::log::warn!(
                "Could not set the UDP send buffer to 8 MiB: {}",
                error.kind()
            );
        }
        socket.set_nonblocking(true)?;
        socket.bind(&SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0).into())?;
        UdpSocket::from_std(socket.into())
    }

    pub(crate) fn start(socket: UdpSocket) -> Arc<Self> {
        let socket = Arc::new(socket);
        let inboxes = Arc::new(Mutex::new(Packets::new()));
        let (stun_replies, _) = broadcast::channel(8);
        #[cfg(test)]
        let drop_received = PacketFilter::default();
        let receiver = tokio::spawn(receive_packets(
            socket.clone(),
            inboxes.clone(),
            stun_replies.clone(),
            #[cfg(test)]
            drop_received.clone(),
        ));
        Arc::new(Self {
            socket,
            inboxes,
            stun_replies,
            receiver,
            #[cfg(test)]
            drop_received,
        })
    }

    pub fn local_port(&self) -> io::Result<u16> {
        Ok(self.socket.local_addr()?.port())
    }

    pub async fn reflexive_address(&self, server: SocketAddr) -> io::Result<SocketAddr> {
        sodiumoxide::init().map_err(|_| io::Error::other("Could not initialize UDP randomness"))?;
        let mut nonce = [0; 12];
        sodiumoxide::randombytes::randombytes_into(&mut nonce);
        let id = TransactionId::new(nonce);
        let request = Message::<Attribute>::new(MessageClass::Request, BINDING, id);
        let request = MessageEncoder::new()
            .encode_into_bytes(request)
            .map_err(|_| io::Error::other("Could not encode STUN binding"))?;
        let mut replies = self.stun_replies.subscribe();
        self.socket.send_to(&request, dual_stack(server)).await?;
        timeout(Duration::from_millis(350), async {
            while let Ok(reply) = replies.recv().await {
                if reply.from != server {
                    continue;
                }
                let Ok(Ok(message)) =
                    MessageDecoder::<Attribute>::new().decode_from_bytes(&reply.bytes)
                else {
                    continue;
                };
                if message.class() == MessageClass::SuccessResponse
                    && message.method() == BINDING
                    && message.transaction_id() == id
                    && let Some(address) = message.get_attribute::<XorMappedAddress>()
                {
                    return Ok(canonical(address.address()));
                }
            }
            Err(io::Error::other("STUN receiver unavailable"))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "STUN binding timed out"))?
    }

    pub(crate) async fn punch(
        self: &Arc<Self>,
        start: &PunchStart,
        local_start_at_unix_ms: u64,
        session_key: &[u8; 32],
        initiator: bool,
        relay: Option<SocketAddr>,
        ws_relay: Option<WsRelayEndpoint>,
    ) -> io::Result<UdpMediaChannel> {
        let cipher = Cipher::new(session_key, &start.session_id, initiator)?;
        let route = Subscription::new(self.clone(), cipher.token)?;
        let mut punch = Punch {
            cipher,
            route,
            initiator,
        };
        let direct_candidates: Vec<Candidate> = start
            .candidates
            .iter()
            .copied()
            .filter(Candidate::is_usable)
            .take(32)
            .collect();
        let delay = Duration::from_millis(local_start_at_unix_ms.saturating_sub(unix_ms()));
        tokio::time::sleep(delay.min(MAX_START_DELAY)).await;
        match timeout_at(
            Instant::now() + DIRECT_WINDOW,
            punch.direct(&direct_candidates),
        )
        .await
        {
            Ok(Ok((destination, tier))) => {
                let tier = super::media_tier(destination, tier);
                Ok(UdpMediaChannel::new_udp(
                    punch,
                    destination,
                    tier,
                    relay,
                    ws_relay,
                    direct_candidates,
                ))
            }
            Ok(Err(error)) => Err(error),
            Err(_) => {
                if let Some(udp_relay) = relay {
                    if pair_relay(&mut punch.route, &punch.cipher.token, udp_relay, RELAY_WINDOW)
                        .await
                        .is_ok()
                    {
                        return Ok(UdpMediaChannel::new_udp(
                            punch,
                            udp_relay,
                            TransportTier::Relay,
                            relay,
                            ws_relay,
                            direct_candidates,
                        ));
                    }
                }
                if let Some(ref ws_endpoint) = ws_relay {
                    let (write, read, placeholder) =
                        connect_ws_relay(ws_endpoint, &punch.cipher.token, RELAY_WINDOW).await?;
                    return Ok(UdpMediaChannel::new_ws(
                        punch,
                        write,
                        read,
                        placeholder,
                        relay,
                        ws_relay,
                        direct_candidates,
                    ));
                }
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "No direct UDP reply and no reachable relay",
                ))
            }
        }
    }
}

impl Drop for MediaEndpoint {
    fn drop(&mut self) {
        self.receiver.abort();
    }
}

type WsRelaySocket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsRelaySink = SplitSink<WsRelaySocket, WsMessage>;
type WsRelayStream = SplitStream<WsRelaySocket>;

enum ChannelTransport {
    Udp {
        destination: SocketAddr,
    },
    Ws {
        write: WsRelaySink,
        read: WsRelayStream,
        placeholder: SocketAddr,
    },
}

pub struct UdpMediaChannel {
    cipher: Cipher,
    route: Subscription,
    transport: ChannelTransport,
    tier: TransportTier,
    pacer: Pacer,
    reassembler: FrameReassembler,
    last_completed: u64,
    skipped_frames: u64,
    packets_received: u64,
    relay: Option<SocketAddr>,
    ws_relay: Option<WsRelayEndpoint>,
    keepalive: Option<RelayKeepalive>,
    initiator: bool,
    direct_candidates: Vec<Candidate>,
    upgrade_challenge: Vec<u8>,
    upgrade_attempts: u8,
    next_upgrade_at: Option<Instant>,
}

pub(crate) enum ReceiveEvent {
    Frame(VideoFrame, bool),
    Loss,
    Heartbeat,
    RelayRequested,
    RouteChanged,
}

impl UdpMediaChannel {
    fn new_udp(
        punch: Punch,
        destination: SocketAddr,
        tier: TransportTier,
        relay: Option<SocketAddr>,
        ws_relay: Option<WsRelayEndpoint>,
        direct_candidates: Vec<Candidate>,
    ) -> Self {
        let token = punch.cipher.token;
        let keepalive = (tier == TransportTier::Relay)
            .then(|| RelayKeepalive::start(&punch.route, token, destination));
        let mut pacer = Pacer::default();
        pacer.set_unpaced(tier.unpaced());
        let next_upgrade_at = (tier == TransportTier::Relay && !direct_candidates.is_empty())
            .then(|| Instant::now() + UPGRADE_INTERVAL);
        let upgrade_challenge = sodiumoxide::randombytes::randombytes(16);
        Self {
            cipher: punch.cipher,
            route: punch.route,
            transport: ChannelTransport::Udp { destination },
            tier,
            pacer,
            reassembler: FrameReassembler::new(token, Duration::from_millis(100)),
            last_completed: 0,
            skipped_frames: 0,
            packets_received: 0,
            relay,
            ws_relay,
            keepalive,
            initiator: punch.initiator,
            direct_candidates,
            upgrade_challenge,
            upgrade_attempts: 0,
            next_upgrade_at,
        }
    }

    fn new_ws(
        punch: Punch,
        write: WsRelaySink,
        read: WsRelayStream,
        placeholder: SocketAddr,
        relay: Option<SocketAddr>,
        ws_relay: Option<WsRelayEndpoint>,
        direct_candidates: Vec<Candidate>,
    ) -> Self {
        let token = punch.cipher.token;
        let next_upgrade_at = (!direct_candidates.is_empty())
            .then(|| Instant::now() + UPGRADE_INTERVAL);
        let upgrade_challenge = sodiumoxide::randombytes::randombytes(16);
        Self {
            cipher: punch.cipher,
            route: punch.route,
            transport: ChannelTransport::Ws {
                write,
                read,
                placeholder,
            },
            tier: TransportTier::WsRelay,
            pacer: Pacer::default(),
            reassembler: FrameReassembler::new(token, Duration::from_millis(100)),
            last_completed: 0,
            skipped_frames: 0,
            packets_received: 0,
            relay,
            ws_relay,
            keepalive: None,
            initiator: punch.initiator,
            direct_candidates,
            upgrade_challenge,
            upgrade_attempts: 0,
            next_upgrade_at,
        }
    }

    pub fn destination(&self) -> SocketAddr {
        match &self.transport {
            ChannelTransport::Udp { destination } => *destination,
            ChannelTransport::Ws { placeholder, .. } => *placeholder,
        }
    }

    pub fn tier(&self) -> TransportTier {
        self.tier
    }

    pub(crate) fn can_fallback(&self) -> bool {
        !matches!(self.tier, TransportTier::Relay | TransportTier::WsRelay)
            && (self.relay.is_some() || self.ws_relay.is_some())
    }

    pub(crate) fn can_upgrade_direct(&self) -> bool {
        matches!(self.tier, TransportTier::Relay | TransportTier::WsRelay)
            && !self.direct_candidates.is_empty()
            && self.upgrade_attempts < MAX_UPGRADE_ATTEMPTS
    }

    pub(crate) async fn fallback_to_relay(&mut self, peer_timeout: Duration) -> io::Result<()> {
        if !self.can_fallback() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "UDP media timed out",
            ));
        }
        if let Some(relay) = self.relay {
            if pair_relay(
                &mut self.route,
                &self.cipher.token,
                relay,
                RELAY_WINDOW + peer_timeout,
            )
            .await
            .is_ok()
            {
                self.transport = ChannelTransport::Udp { destination: relay };
                self.tier = TransportTier::Relay;
                self.pacer = Pacer::default();
                self.keepalive = Some(RelayKeepalive::start(&self.route, self.cipher.token, relay));
                if !self.direct_candidates.is_empty() {
                    self.next_upgrade_at = Some(Instant::now() + UPGRADE_INTERVAL);
                }
                return Ok(());
            }
        }
        if let Some(ref ws_endpoint) = self.ws_relay {
            let (write, read, placeholder) =
                connect_ws_relay(ws_endpoint, &self.cipher.token, RELAY_WINDOW + peer_timeout)
                    .await?;
            self.transport = ChannelTransport::Ws {
                write,
                read,
                placeholder,
            };
            self.tier = TransportTier::WsRelay;
            self.pacer = Pacer::default();
            self.keepalive = None;
            if !self.direct_candidates.is_empty() {
                self.next_upgrade_at = Some(Instant::now() + UPGRADE_INTERVAL);
            }
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "No relay path succeeded",
        ))
    }

    pub fn stats(&self) -> FecStats {
        self.reassembler.stats()
    }

    pub(crate) fn frame_sequence_gaps(&self) -> u64 {
        self.skipped_frames
    }

    pub(crate) fn packets_received(&self) -> u64 {
        self.packets_received
    }

    pub(crate) async fn heartbeat(&mut self) -> io::Result<()> {
        let packet = self.cipher.seal(MEDIA_HEARTBEAT, &[]);
        self.send_wire(packet).await?;
        self.maybe_probe_direct_upgrade().await;
        Ok(())
    }

    async fn maybe_probe_direct_upgrade(&mut self) {
        if !self.can_upgrade_direct() {
            return;
        }
        let Some(next) = self.next_upgrade_at else {
            return;
        };
        if Instant::now() < next {
            return;
        }
        self.upgrade_attempts = self.upgrade_attempts.saturating_add(1);
        self.next_upgrade_at = if self.upgrade_attempts < MAX_UPGRADE_ATTEMPTS {
            Some(Instant::now() + UPGRADE_INTERVAL)
        } else {
            None
        };
        for (index, candidate) in self.direct_candidates.iter().enumerate() {
            let mut body = self.upgrade_challenge.clone();
            body.push(index as u8);
            let probe = self.cipher.seal(PROBE, &body);
            self.route.probe(&probe, candidate.addr).await;
        }
    }

    pub(crate) async fn request_relay(&self) {
        if let ChannelTransport::Udp { destination } = &self.transport {
            let packet = self.cipher.seal(MEDIA_RELAY_REQUEST, &[]);
            self.route.probe(&packet, *destination).await;
        }
    }

    pub(crate) async fn notify_loss(&mut self) {
        let packet = self.cipher.seal(MEDIA_LOSS_NOTIFY, &[]);
        if let Err(error) = self.send_wire(packet).await {
            hbb_common::log::trace!("UDP loss notify failed: {}", error.kind());
        }
    }

    fn wrap(&self, packet: Vec<u8>) -> Vec<u8> {
        if self.tier != TransportTier::Relay {
            return packet;
        }
        let mut wrapped = Vec::with_capacity(RELAY_HEADER + packet.len());
        wrapped.extend_from_slice(&relay_header(DATA, &self.cipher.token));
        wrapped.extend(packet);
        wrapped
    }

    async fn send_wire(&mut self, packet: Vec<u8>) -> io::Result<()> {
        match &mut self.transport {
            ChannelTransport::Udp { destination } => {
                let destination = *destination;
                let wire = self.wrap(packet);
                self.route.send(&wire, destination).await
            }
            ChannelTransport::Ws { write, .. } => write
                .send(WsMessage::Binary(packet.into()))
                .await
                .map_err(|error| io::Error::new(io::ErrorKind::BrokenPipe, error.to_string())),
        }
    }

    pub async fn send_frame(
        &mut self,
        frame: &VideoFrame,
        parity_shards: usize,
        wire_mtu: usize,
        target_bps: u64,
        frame_interval: Duration,
    ) -> io::Result<()> {
        let framing = if self.tier == TransportTier::Relay {
            RELAY_HEADER
        } else {
            0
        };
        let mtu = wire_mtu
            .checked_sub(framing + AUTH_OVERHEAD)
            .filter(|_| wire_mtu <= MAX_DATAGRAM_LEN)
            .ok_or(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid UDP media MTU",
            ))?;
        let packets = packetize(
            &self.cipher.token,
            frame.frame_id,
            frame.keyframe,
            &frame.payload,
            parity_shards,
            mtu,
        )
        .map_err(fec_error)?;
        let packets = packets
            .into_iter()
            .map(|packet| self.cipher.seal(VIDEO, &packet))
            .collect();
        self.pacer
            .push_frame(FrameTime::now(), packets, target_bps, frame_interval);
        if self.tier.unpaced() {
            while let Some(packet) = self.pacer.poll(FrameTime::now()) {
                self.send_wire(packet).await?;
            }
            return Ok(());
        }
        while let Some(deadline) = self.pacer.poll_timeout() {
            tokio::time::sleep_until(deadline.into()).await;
            while let Some(packet) = self.pacer.poll(FrameTime::now()) {
                self.send_wire(packet).await?;
            }
        }
        Ok(())
    }

    pub async fn receive_frame(&mut self) -> io::Result<VideoFrame> {
        loop {
            if let ReceiveEvent::Frame(frame, _) = self.receive_event().await? {
                return Ok(frame);
            }
        }
    }

    async fn handle_upgrade_packet(&mut self, packet: Packet) -> io::Result<bool> {
        let Some(message) = self.cipher.open(&packet.bytes) else {
            return Ok(false);
        };
        let [kind, proof @ .., index] = message.as_slice() else {
            return Ok(false);
        };
        if proof.len() != self.upgrade_challenge.len() {
            return Ok(false);
        }
        let body = &message[1..];
        match *kind {
            PROBE => {
                self.route
                    .probe(&self.cipher.seal(PROBE_ACK, body), packet.from)
                    .await;
                Ok(false)
            }
            PROBE_ACK if self.initiator && proof == self.upgrade_challenge.as_slice() => {
                let Some(candidate) = self.direct_candidates.get(usize::from(*index)) else {
                    return Ok(false);
                };
                let confirm = self
                    .cipher
                    .seal(CONFIRM, &[proof, &[candidate.kind as u8]].concat());
                for _ in 0..3 {
                    let _ = self.route.send(&confirm, packet.from).await;
                }
                let upgraded_tier = super::media_tier(packet.from, candidate.kind.tier());
                self.switch_to_direct(packet.from, upgraded_tier);
                Ok(true)
            }
            CONFIRM if !self.initiator => {
                let Some(tier) = Candidate::tier_from_wire(*index) else {
                    return Ok(false);
                };
                let upgraded_tier = super::media_tier(packet.from, tier);
                self.switch_to_direct(packet.from, upgraded_tier);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn switch_to_direct(&mut self, destination: SocketAddr, tier: TransportTier) {
        self.transport = ChannelTransport::Udp { destination };
        self.tier = tier;
        self.keepalive = None;
        self.next_upgrade_at = None;
        self.pacer = Pacer::default();
        self.pacer.set_unpaced(tier.unpaced());
    }

    pub(crate) async fn receive_event(&mut self) -> io::Result<ReceiveEvent> {
        loop {
            let expiry = self.reassembler.next_expiry();
            let raw_plaintext = match &mut self.transport {
                ChannelTransport::Udp { destination } => {
                    let destination = *destination;
                    let packet = if let Some(deadline) = expiry {
                        match timeout_at(deadline.into(), self.route.recv()).await {
                            Ok(packet) => packet?,
                            Err(_) => {
                                self.reassembler.expire(FrameTime::now());
                                return Ok(ReceiveEvent::Loss);
                            }
                        }
                    } else {
                        self.route.recv().await?
                    };
                    if packet.from != destination {
                        if self.tier == TransportTier::Relay
                            && self.handle_upgrade_packet(packet).await?
                        {
                            return Ok(ReceiveEvent::RouteChanged);
                        }
                        continue;
                    }
                    let bytes = if self.tier == TransportTier::Relay {
                        let Some(bytes) = packet
                            .bytes
                            .strip_prefix(&relay_header(DATA, &self.cipher.token))
                        else {
                            continue;
                        };
                        bytes
                    } else {
                        &packet.bytes
                    };
                    self.cipher.open(bytes)
                }
                ChannelTransport::Ws { read, .. } => {
                    let listen_udp = !self.direct_candidates.is_empty();
                    let next = tokio::select! {
                        biased;
                        packet = self.route.recv(), if listen_udp => {
                            let packet = packet?;
                            if self.handle_upgrade_packet(packet).await? {
                                return Ok(ReceiveEvent::RouteChanged);
                            }
                            continue;
                        }
                        _ = async {
                            match expiry {
                                Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                                None => std::future::pending::<()>().await,
                            }
                        }, if expiry.is_some() => {
                            self.reassembler.expire(FrameTime::now());
                            return Ok(ReceiveEvent::Loss);
                        }
                        msg = read.next() => msg,
                    };
                    let Some(msg) = next else {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "WebSocket relay closed",
                        ));
                    };
                    match msg
                        .map_err(|error| io::Error::new(io::ErrorKind::BrokenPipe, error.to_string()))?
                    {
                        WsMessage::Binary(bytes) => self.cipher.open(&bytes),
                        WsMessage::Close(_) => {
                            return Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "WebSocket relay closed by peer",
                            ));
                        }
                        _ => continue,
                    }
                }
            };
            let Some(plaintext) = raw_plaintext else {
                continue;
            };
            match plaintext.split_first() {
                Some((&VIDEO, shard)) if shard.len() >= HEADER_LEN => {
                    self.packets_received += 1;
                    let dropped = self.reassembler.stats().frames_dropped;
                    if let Some(frame) = self
                        .reassembler
                        .push(FrameTime::now(), shard)
                        .map_err(fec_error)?
                    {
                        let skipped = frame.frame_id.saturating_sub(self.last_completed).saturating_sub(1);
                        self.last_completed = frame.frame_id;
                        self.skipped_frames += skipped;
                        self.reassembler.discard_before(frame.frame_id.saturating_add(1));
                        return Ok(ReceiveEvent::Frame(frame, skipped != 0));
                    }
                    if self.reassembler.stats().frames_dropped != dropped {
                        return Ok(ReceiveEvent::Loss);
                    }
                }
                Some((&MEDIA_HEARTBEAT, [])) => return Ok(ReceiveEvent::Heartbeat),
                Some((&MEDIA_RELAY_REQUEST, [])) => return Ok(ReceiveEvent::RelayRequested),
                Some((&MEDIA_LOSS_NOTIFY, [])) => return Ok(ReceiveEvent::Loss),
                _ => {}
            }
        }
    }
}

async fn connect_ws_relay(
    endpoint: &WsRelayEndpoint,
    token: &SessionToken,
    window: Duration,
) -> io::Result<(WsRelaySink, WsRelayStream, SocketAddr)> {
    let mut url = endpoint.url.clone();
    let uuid: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("uuid", &uuid);
        if !endpoint.peer_id.is_empty() {
            pairs.append_pair("peer_id", &endpoint.peer_id);
        }
    }
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid WS relay URL"))?;
    let mut auth = HeaderValue::from_str(&format!("Bearer {}", endpoint.token))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid WS relay token"))?;
    auth.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, auth);
    let limits = WebSocketConfig::default()
        .max_message_size(Some(WS_RELAY_MAX_FRAME_BYTES))
        .max_frame_size(Some(WS_RELAY_MAX_FRAME_BYTES));
    let (socket, _) = timeout(
        window,
        connect_async_tls_with_config(request, Some(limits), true, tls_connector(&url)),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "WS relay connect timed out"))?
    .map_err(|error| io::Error::new(io::ErrorKind::ConnectionRefused, error.to_string()))?;
    let port = url.port_or_known_default().unwrap_or(443);
    let placeholder = SocketAddr::from(([127, 0, 0, 1], port));
    let (write, read) = socket.split();
    Ok((write, read, placeholder))
}

struct RelayKeepalive(JoinHandle<()>);

impl RelayKeepalive {
    fn start(route: &Subscription, token: SessionToken, destination: SocketAddr) -> Self {
        let socket = route.endpoint.socket.clone();
        Self(tokio::spawn(async move {
            let packet = relay_header(KEEPALIVE, &token);
            loop {
                tokio::time::sleep(RELAY_KEEPALIVE).await;
                if let Err(error) = socket.send_to(&packet, dual_stack(destination)).await {
                    hbb_common::log::trace!("UDP relay keepalive: {}", error.kind());
                }
            }
        }))
    }
}

impl Drop for RelayKeepalive {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Punch {
    cipher: Cipher,
    route: Subscription,
    initiator: bool,
}

impl Punch {
    async fn direct(
        &mut self,
        candidates: &[Candidate],
    ) -> io::Result<(SocketAddr, TransportTier)> {
        let mut candidates: Vec<_> = candidates
            .iter()
            .copied()
            .filter(Candidate::is_usable)
            .take(32)
            .collect();
        candidates.sort_by_key(|candidate| candidate.kind);
        let challenge = sodiumoxide::randombytes::randombytes(16);
        let probes: Vec<_> = candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| {
                let mut body = challenge.clone();
                body.push(index as u8);
                (
                    candidate.kind.priority(),
                    candidate.addr,
                    self.cipher.seal(PROBE, &body),
                )
            })
            .collect();
        let mut selection: Option<(SocketAddr, usize, Vec<u8>)> = None;
        let mut nomination = None;
        let mut tick = tokio::time::interval(PROBE_INTERVAL / 6);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut group = 0;
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if let Some((address, _, select)) = &selection {
                        if group == 0 { self.route.probe(select, *address).await; }
                    } else {
                        for (_, address, probe) in probes.iter().filter(|(priority, _, _)| *priority == group) {
                            self.route.probe(probe, *address).await;
                        }
                    }
                    group = (group + 1) % 6;
                }
                packet = self.route.recv() => {
                    let packet = packet?;
                    let Some(message) = self.cipher.open(&packet.bytes) else { continue };
                    let [kind, proof @ .., index] = message.as_slice() else { continue };
                    if proof.len() != challenge.len() { continue; }
                    let body = &message[1..];
                    let index = usize::from(*index);
                    match *kind {
                        PROBE => self.route.probe(&self.cipher.seal(PROBE_ACK, body), packet.from).await,
                        PROBE_ACK if self.initiator && proof == challenge && selection.is_none() => {
                            let Some(candidate) = candidates.get(index) else { continue };
                            // 选用实际回复的地址，保留候选类型以便显示传输方式。
                            let select = self.cipher.seal(SELECT, &[proof, &[candidate.kind as u8]].concat());
                            self.route.probe(&select, packet.from).await;
                            selection = Some((packet.from, index, select));
                        }
                        SELECT if !self.initiator => {
                            let Some(tier) = Candidate::tier_from_wire(index as u8) else { continue };
                            nomination = Some((packet.from, tier, body.to_vec()));
                            let ack = self.cipher.seal(SELECT_ACK, body);
                            self.route.probe(&ack, packet.from).await;
                        }
                        SELECT_ACK if proof == challenge => {
                            if let Some((address, selected, _)) = &selection
                                && *address == packet.from && candidates[*selected].kind as u8 == index as u8
                            {
                                let confirm = self.cipher.seal(CONFIRM, body);
                                for _ in 0..3 { self.route.send(&confirm, packet.from).await?; }
                                return Ok((*address, candidates[*selected].kind.tier()));
                            }
                        }
                        CONFIRM if !self.initiator => {
                            if let Some((address, tier, selected)) = &nomination
                                && *address == packet.from && selected == body
                            {
                                return Ok((*address, *tier));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

}

async fn pair_relay(
    route: &mut Subscription, token: &SessionToken, relay: SocketAddr, window: Duration,
) -> io::Result<()> {
    let register = relay_header(REGISTER, token);
    let mut paired = relay_header(REGISTER_ACK, token);
    paired[5] = 1;
    let mut retry = tokio::time::interval(RELAY_RETRY);
    timeout_at(Instant::now() + window, async {
        loop {
            tokio::select! {
                _ = retry.tick() => route.send(&register, relay).await?,
                packet = route.recv() => {
                    let packet = packet?;
                    if packet.from == relay && packet.bytes == paired { return Ok(()); }
                }
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "UDP relay did not pair"))?
}

struct Cipher {
    token: SessionToken,
    send: secretbox::Key,
    receive: secretbox::Key,
}

impl Cipher {
    fn new(key: &[u8; 32], session_id: &str, initiator: bool) -> io::Result<Self> {
        sodiumoxide::init().map_err(|_| io::Error::other("Could not initialize UDP encryption"))?;
        let key = hmacsha256::Key(
            hmacsha256::authenticate(session_id.as_bytes(), &hmacsha256::Key(*key)).0,
        );
        let derive = |label: &[u8]| hmacsha256::authenticate(label, &key).0;
        let mut token = [0; 16];
        token.copy_from_slice(&derive(b"kfr-udp-v2 relay token")[..16]);
        let controller_key = secretbox::Key(derive(b"kfr-udp-v2 controller"));
        let host_key = secretbox::Key(derive(b"kfr-udp-v2 host"));
        let (send, receive) = if initiator {
            (controller_key, host_key)
        } else {
            (host_key, controller_key)
        };
        Ok(Self {
            token,
            send,
            receive,
        })
    }

    fn seal(&self, kind: u8, payload: &[u8]) -> Vec<u8> {
        let nonce = secretbox::gen_nonce();
        let mut bytes = Vec::with_capacity(AUTH_OVERHEAD + payload.len());
        bytes.extend_from_slice(b"KFRF");
        bytes.push(VERSION);
        bytes.extend_from_slice(&self.token);
        bytes.extend_from_slice(nonce.as_ref());
        bytes.resize(AUTH_HEADER + secretbox::MACBYTES, 0);
        bytes.push(kind);
        bytes.extend_from_slice(payload);
        let tag = secretbox::seal_detached(
            &mut bytes[AUTH_HEADER + secretbox::MACBYTES..],
            &nonce,
            &self.send,
        );
        bytes[AUTH_HEADER..AUTH_HEADER + secretbox::MACBYTES].copy_from_slice(tag.as_ref());
        bytes
    }

    fn open(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        if bytes.len() < AUTH_OVERHEAD || &bytes[..5] != b"KFRF\x02" || bytes[5..21] != self.token {
            return None;
        }
        let nonce = secretbox::Nonce::from_slice(&bytes[21..AUTH_HEADER])?;
        secretbox::open(&bytes[AUTH_HEADER..], &nonce, &self.receive).ok()
    }
}

struct Subscription {
    endpoint: Arc<MediaEndpoint>,
    token: SessionToken,
    packets: mpsc::Receiver<Packet>,
}

impl Subscription {
    fn new(endpoint: Arc<MediaEndpoint>, token: SessionToken) -> io::Result<Self> {
        let (send, packets) = mpsc::channel(RECEIVE_QUEUE);
        match endpoint
            .inboxes
            .lock()
            .map_err(|_| io::Error::other("UDP routing unavailable"))?
            .entry(token)
        {
            Entry::Occupied(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "UDP session already exists",
                ));
            }
            Entry::Vacant(entry) => {
                entry.insert(send);
            }
        }
        Ok(Self {
            endpoint,
            token,
            packets,
        })
    }

    async fn recv(&mut self) -> io::Result<Packet> {
        self.packets.recv().await.ok_or(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "UDP receiver stopped",
        ))
    }

    async fn send(&self, packet: &[u8], address: SocketAddr) -> io::Result<()> {
        self.endpoint
            .socket
            .send_to(packet, dual_stack(address))
            .await?;
        Ok(())
    }

    async fn probe(&self, packet: &[u8], address: SocketAddr) {
        if let Err(error) = self.send(packet, address).await {
            hbb_common::log::trace!("UDP candidate probe: {}", error.kind());
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Ok(mut inboxes) = self.endpoint.inboxes.lock() {
            inboxes.remove(&self.token);
        }
    }
}

async fn receive_packets(
    socket: Arc<UdpSocket>,
    inboxes: Arc<Mutex<Packets>>,
    stun_replies: broadcast::Sender<Packet>,
    #[cfg(test)] drop_received: PacketFilter,
) {
    let mut buffer = vec![0; MAX_DATAGRAM_LEN + 1];
    loop {
        let (size, from) = match socket.recv_from(&mut buffer).await {
            Ok(packet) => packet,
            Err(error) => {
                hbb_common::log::warn!("UDP media receive stopped: {}", error.kind());
                break;
            }
        };
        let bytes = &buffer[..size];
        #[cfg(test)]
        if drop_received.lock().unwrap().as_mut().is_some_and(|drop| drop(canonical(from), bytes)) {
            continue;
        }
        if bytes.get(..2) == Some(&[1, 1]) && bytes.get(4..8) == Some(&[0x21, 0x12, 0xa4, 0x42]) {
            if stun_replies.receiver_count() != 0 && size <= 1024 {
                stun_replies
                    .send(Packet {
                        from: canonical(from),
                        bytes: bytes.to_vec(),
                    })
                    .ok();
            }
            continue;
        }
        let token = match bytes.get(..5) {
            Some(b"KFRF\x02") => bytes.get(5..21),
            Some(b"KFRU\x02" | b"KFRU\x81") => bytes.get(8..24),
            _ => None,
        };
        let Some(token) = token.and_then(|token| <&SessionToken>::try_from(token).ok()) else {
            continue;
        };
        let Ok(inboxes) = inboxes.lock() else { return };
        if let Some(queue) = inboxes.get(token)
            && let Ok(slot) = queue.try_reserve()
        {
            slot.send(Packet {
                from: canonical(from),
                bytes: bytes.to_vec(),
            });
        }
    }
    if let Ok(mut inboxes) = inboxes.lock() {
        inboxes.clear();
    }
}

fn relay_header(kind: u8, token: &SessionToken) -> [u8; RELAY_HEADER] {
    let mut header = [0; RELAY_HEADER];
    header[..4].copy_from_slice(b"KFRU");
    header[4] = kind;
    header[8..].copy_from_slice(token);
    header
}

pub(crate) fn dual_stack(address: SocketAddr) -> SocketAddr {
    match address {
        SocketAddr::V4(address) => {
            SocketAddrV6::new(address.ip().to_ipv6_mapped(), address.port(), 0, 0).into()
        }
        SocketAddr::V6(_) => address,
    }
}

pub(crate) fn canonical(address: SocketAddr) -> SocketAddr {
    match address {
        SocketAddr::V6(v6) if v6.ip().to_ipv4_mapped().is_some() => {
            SocketAddr::new(v6.ip().to_canonical(), v6.port())
        }
        _ => address,
    }
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn fec_error(error: DatagramError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("UDP video: {error:?}"))
}

#[cfg(test)]
#[path = "udp_channel_tests.rs"]
mod tests;
