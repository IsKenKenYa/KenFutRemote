use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use hbb_common::{
    config::Config,
    tokio::{
        self,
        runtime::Handle,
        sync::{broadcast, mpsc, oneshot, watch},
        task::JoinHandle,
        time::timeout,
    },
};
use reqwest::Url;
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        WebPkiSupportedAlgorithms, ring::default_provider, verify_tls12_signature,
        verify_tls13_signature,
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_tungstenite::{
    Connector, connect_async_tls_with_config,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::{HeaderValue, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};

use super::{
    TransportTier, is_tailscale,
    udp_channel::{MediaEndpoint, UdpMediaChannel, canonical, unix_ms},
    usb_wired,
};
use crate::{api, config::ServerConfig};

const MAX_CANDIDATES: usize = 32;
const COMMAND_QUEUE: usize = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const INITIAL_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(8);
const HEARTBEAT: Duration = Duration::from_secs(10);
const CANDIDATE_REFRESH: Duration = Duration::from_secs(10);
const MAX_MESSAGE_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[repr(u8)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Usb,
    Lan,
    Tailscale,
    Ipv6,
    Srflx,
}

impl CandidateKind {
    pub(crate) fn priority(self) -> usize {
        match self {
            Self::Usb => 0,
            Self::Lan | Self::Tailscale => 1,
            Self::Ipv6 => 2,
            Self::Srflx => 3,
        }
    }

    pub fn tier(self) -> TransportTier {
        match self {
            Self::Usb => TransportTier::UsbWired,
            Self::Lan => TransportTier::LanDirect,
            Self::Tailscale => TransportTier::TailscaleVip,
            Self::Ipv6 => TransportTier::Ipv6Direct,
            Self::Srflx => TransportTier::Ipv4Punched,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Candidate {
    pub kind: CandidateKind,
    pub addr: SocketAddr,
}

impl Candidate {
    pub(crate) fn is_usable(&self) -> bool {
        let ip = self.addr.ip();
        self.addr.port() != 0
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && ip != IpAddr::V4(std::net::Ipv4Addr::BROADCAST)
    }

    pub(crate) fn tier_from_wire(kind: u8) -> Option<TransportTier> {
        [
            CandidateKind::Usb,
            CandidateKind::Lan,
            CandidateKind::Tailscale,
            CandidateKind::Ipv6,
            CandidateKind::Srflx,
        ]
        .get(usize::from(kind))
        .map(|kind| kind.tier())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct PunchStart {
    pub from_peer_id: String,
    pub session_id: String,
    pub candidates: Vec<Candidate>,
    pub start_at_unix_ms: u64,
}

#[derive(Clone)]
pub struct NegotiatedPunch {
    pub start: PunchStart,
    local_start_at_unix_ms: u64,
    endpoint: Arc<MediaEndpoint>,
    relay: Option<SocketAddr>,
    initiator: bool,
}

impl NegotiatedPunch {
    // 调用方必须将通知与已授权会话匹配，密钥只经已加密的控制连接交换。
    pub async fn open_media(&self, session_key: &[u8; 32]) -> std::io::Result<UdpMediaChannel> {
        self.endpoint
            .punch(
                &self.start,
                self.local_start_at_unix_ms,
                session_key,
                self.initiator,
                self.relay,
            )
            .await
    }
}

#[derive(PartialEq)]
pub struct SignalConfig {
    url: Url,
    token: String,
    peer_id: String,
    host: bool,
    stun: String,
    relay: String,
}

impl SignalConfig {
    pub fn new(
        api_url: &Url,
        signal_ws_url: &str,
        bearer_token: String,
        peer_id: String,
        host: bool,
        stun: String,
        relay: String,
    ) -> Result<Self, &'static str> {
        let url = Url::parse(signal_ws_url).map_err(|_| "invalid_signal_url")?;
        let expected_scheme = if api_url.scheme() == "https" {
            "wss"
        } else {
            "ws"
        };
        if url.scheme() != expected_scheme
            || url.host() != api_url.host()
            || url.port_or_known_default() != api_url.port_or_known_default()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("signal_url_not_on_account_origin");
        }
        if peer_id.is_empty() || peer_id == "0" || bearer_token.is_empty() {
            return Err("signal_identity_missing");
        }
        Ok(Self {
            url,
            token: bearer_token,
            peer_id,
            host,
            stun,
            relay,
        })
    }
}

#[derive(Clone)]
pub struct SignalClient {
    settings: watch::Sender<Option<Arc<SignalConfig>>>,
    ready: watch::Receiver<Option<Registration>>,
    inbound: broadcast::Sender<NegotiatedPunch>,
}

impl SignalClient {
    pub(crate) async fn matching_punch(
        incoming: &mut broadcast::Receiver<NegotiatedPunch>,
        peer_id: &str,
        session_id: &str,
    ) -> Result<NegotiatedPunch, &'static str> {
        timeout(REQUEST_TIMEOUT, async {
            loop {
                match incoming.recv().await {
                    Ok(punch) if punch.start.from_peer_id == peer_id
                        && punch.start.session_id == session_id => return Ok(punch),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Err("signal_stopped"),
                }
            }
        }).await.map_err(|_| "signal_punch_timeout")?
    }

    pub fn start(runtime: &Handle) -> (Self, JoinHandle<()>) {
        let (settings, changed) = watch::channel(None);
        let (published, ready) = watch::channel(None);
        let (inbound, _) = broadcast::channel(COMMAND_QUEUE);
        let task = runtime.spawn(run(changed, published, inbound.clone()));
        (
            Self {
                settings,
                ready,
                inbound,
            },
            task,
        )
    }

    pub fn configure(&self, config: Option<SignalConfig>) {
        self.settings.send_if_modified(|current| {
            if current.as_deref() == config.as_ref() {
                return false;
            }
            *current = config.map(Arc::new);
            true
        });
    }

    pub fn subscribe_incoming(&self) -> broadcast::Receiver<NegotiatedPunch> {
        self.inbound.subscribe()
    }

    pub async fn wait_for_candidates(&self) -> Result<Vec<Candidate>, &'static str> {
        let mut ready = self.ready.clone();
        let ready = timeout(REQUEST_TIMEOUT, ready.wait_for(Option::is_some))
            .await
            .map_err(|_| "signal_not_registered")?
            .map_err(|_| "signal_stopped")?;
        Ok(ready
            .as_ref()
            .ok_or("signal_not_registered")?
            .candidates
            .clone())
    }

    pub async fn request_punch(
        &self,
        target_peer_id: &str,
        session_id: &str,
        local_candidates: Vec<Candidate>,
    ) -> Result<NegotiatedPunch, &'static str> {
        let ready = self.ready.borrow().clone().ok_or("signal_not_registered")?;
        // 候选端口必须属于收取媒体的 socket。
        let port = ready
            .endpoint
            .local_port()
            .map_err(|_| "signal_udp_socket_unavailable")?;
        if local_candidates.len() > MAX_CANDIDATES
            || local_candidates.iter().any(|candidate| {
                !candidate.is_usable()
                    || (candidate.addr.port() != port && !ready.candidates.contains(candidate))
            })
        {
            return Err("invalid_local_candidates");
        }
        let (reply, response) = oneshot::channel();
        ready
            .commands
            .try_send(Request {
                peer: target_peer_id.into(),
                session: session_id.into(),
                candidates: local_candidates,
                reply,
            })
            .map_err(|_| "signal_queue_unavailable")?;
        timeout(REQUEST_TIMEOUT, response)
            .await
            .map_err(|_| "signal_punch_timeout")?
            .map_err(|_| "signal_disconnected")?
    }
}

#[derive(Clone)]
struct Registration {
    commands: mpsc::Sender<Request>,
    endpoint: Arc<MediaEndpoint>,
    candidates: Vec<Candidate>,
}

struct Request {
    peer: String,
    session: String,
    candidates: Vec<Candidate>,
    reply: Reply,
}

type Reply = oneshot::Sender<Result<NegotiatedPunch, &'static str>>;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Incoming {
    CandidatesAck { peer_id: String, count: usize },
    PunchStart(PunchStart),
    PunchError { session_id: String, error: String },
    Error,
    Pong { ts_unix_ms: u64 },
}

async fn run(
    mut settings: watch::Receiver<Option<Arc<SignalConfig>>>,
    ready: watch::Sender<Option<Registration>>,
    inbound: broadcast::Sender<NegotiatedPunch>,
) {
    let mut backoff = INITIAL_BACKOFF;
    loop {
        let config = settings.borrow_and_update().clone();
        if let Some(config) = config {
            let connected = tokio::select! {
                biased;
                changed = settings.changed() => {
                    ready.send_replace(None);
                    if changed.is_err() { break; }
                    backoff = INITIAL_BACKOFF;
                    continue;
                }
                reason = connection(&config, &ready, &inbound) => {
                    hbb_common::throttled_log!(Duration::from_secs(15), warn, "media signaling disconnected: {reason}");
                    ready.send_replace(None).is_some()
                }
            };
            if connected {
                backoff = INITIAL_BACKOFF;
            }
            tokio::select! {
                changed = settings.changed() => {
                    if changed.is_err() { break; }
                    backoff = INITIAL_BACKOFF;
                }
                _ = tokio::time::sleep(backoff) => backoff = (backoff * 2).min(MAX_BACKOFF),
            }
        } else if settings.changed().await.is_err() {
            break;
        }
    }
}

async fn connection(
    config: &SignalConfig,
    ready: &watch::Sender<Option<Registration>>,
    inbound: &broadcast::Sender<NegotiatedPunch>,
) -> &'static str {
    match serve(config, ready, inbound).await {
        Ok(()) => "socket_closed",
        Err(reason) => reason,
    }
}

async fn serve(
    config: &SignalConfig,
    ready: &watch::Sender<Option<Registration>>,
    inbound: &broadcast::Sender<NegotiatedPunch>,
) -> Result<(), &'static str> {
    let mut request = config
        .url
        .as_str()
        .into_client_request()
        .map_err(|_| "invalid_signal_url")?;
    let mut authorization = HeaderValue::from_str(&format!("Bearer {}", config.token))
        .map_err(|_| "invalid_signal_token")?;
    authorization.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, authorization);
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (socket, _) = timeout(
        REQUEST_TIMEOUT,
        connect_async_tls_with_config(request, Some(limits), true, tls_connector(&config.url)),
    )
    .await
    .map_err(|_| "signal_connect_timeout")?
    .map_err(|_| "signal_connect_failed")?;
    let (mut write, mut read) = socket.split();
    let endpoint = MediaEndpoint::open().map_err(|_| "signal_udp_bind_failed")?;
    let (commands, mut queue) = mpsc::channel::<Request>(COMMAND_QUEUE);
    let mut pending = HashMap::<String, (String, Reply)>::new();
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    let mut ping_sent_at = None;
    let mut clock = None;
    let mut candidates = Vec::new();
    let mut relay = None;
    let (updates, mut update) = mpsc::channel(1);
    let discover = refresh_candidates(config, &endpoint, updates);
    tokio::pin!(discover);
    loop {
        let message = tokio::select! {
            _ = &mut discover => return Err("signal_candidate_discovery_stopped"),
            updated = update.recv() => {
                let (new_candidates, new_relay) = updated.ok_or("signal_candidate_discovery_stopped")?;
                relay = new_relay;
                candidates = new_candidates;
                json!({"type":"candidates", "peer_id":config.peer_id, "host":config.host, "candidates":candidates})
            }
            _ = heartbeat.tick() => {
                if ping_sent_at.is_some() { return Err("signal_heartbeat_timeout"); }
                ping_sent_at = Some(unix_ms());
                json!({"type":"ping"})
            }
            Some(request) = queue.recv() => {
                pending.retain(|_, (_, reply)| !reply.is_closed());
                if pending.len() >= COMMAND_QUEUE || pending.contains_key(&request.session) {
                    request.reply.send(Err("signal_session_busy")).ok();
                    continue;
                }
                let message = json!({"type":"punch_request", "target_peer_id":request.peer,
                    "session_id":request.session, "candidates":request.candidates});
                pending.insert(request.session, (request.peer, request.reply));
                message
            }
            incoming = read.next() => {
                let Some(Ok(message)) = incoming else { return Err("signal_read_failed"); };
                match message {
                    Message::Text(text) => match serde_json::from_str::<Incoming>(&text) {
                        Ok(Incoming::CandidatesAck { peer_id, count }) if peer_id == config.peer_id && count == candidates.len() => {
                            ready.send_replace(Some(Registration { candidates:candidates.clone(), endpoint:endpoint.clone(), commands:commands.clone() }));
                        }
                        Ok(Incoming::Pong { ts_unix_ms }) => {
                            if let Some(sent_at) = ping_sent_at.take() {
                                clock = Some((ts_unix_ms, sent_at.midpoint(unix_ms())));
                            }
                        }
                        Ok(Incoming::PunchStart(mut start)) => {
                            start.candidates = scoped_candidates(start.candidates, &candidates);
                            let reply = pending.remove(&start.session_id);
                            let local_start_at_unix_ms = clock.map_or(start.start_at_unix_ms, |(server, local)| {
                                local.saturating_add(start.start_at_unix_ms.saturating_sub(server))
                                    .saturating_sub(server.saturating_sub(start.start_at_unix_ms))
                            });
                            let punch = NegotiatedPunch { start, local_start_at_unix_ms, endpoint:endpoint.clone(), relay, initiator:reply.is_some() };
                            if let Some((peer, reply)) = reply {
                                let result = if peer == punch.start.from_peer_id { Ok(punch) } else { Err("signal_peer_mismatch") };
                                reply.send(result).ok();
                            } else if config.host {
                                inbound.send(punch).ok();
                            }
                        }
                        Ok(Incoming::PunchError { session_id, error }) => {
                            if let Some((_, reply)) = pending.remove(&session_id) {
                                let reason = match error.as_str() {
                                    "peer_offline" => "signal_peer_offline",
                                    "peer_busy" => "signal_peer_busy",
                                    _ => "signal_punch_rejected",
                                };
                                reply.send(Err(reason)).ok();
                            }
                        }
                        Ok(Incoming::Error) => return Err("signal_request_rejected"),
                        _ => {}
                    },
                    Message::Ping(_) => {
                        timeout(REQUEST_TIMEOUT, write.flush()).await.map_err(|_| "signal_write_timeout")?
                            .map_err(|_| "signal_write_failed")?;
                    }
                    Message::Close(_) => return Ok(()),
                    _ => {}
                }
                continue;
            }
        };
        timeout(
            REQUEST_TIMEOUT,
            write.send(Message::Text(message.to_string().into())),
        )
        .await
        .map_err(|_| "signal_write_timeout")?
        .map_err(|_| "signal_write_failed")?;
    }
}

async fn refresh_candidates(
    config: &SignalConfig,
    endpoint: &MediaEndpoint,
    updates: mpsc::Sender<(Vec<Candidate>, Option<SocketAddr>)>,
) {
    let Ok(port) = endpoint.local_port() else {
        return;
    };
    let mut interval = tokio::time::interval(CANDIDATE_REFRESH);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let (stun, relay, local) = tokio::join!(
            resolve(&config.stun),
            resolve(&config.relay),
            tokio::task::spawn_blocking(move || local_candidates(port))
        );
        let Ok(mut candidates) = local else { return };
        let mut reflexive = None;
        for server in [stun, relay].into_iter().flatten() {
            if let Ok(address) = endpoint.reflexive_address(server).await {
                reflexive = Some(Candidate {
                    kind: CandidateKind::Srflx,
                    addr: address,
                });
                break;
            }
        }
        candidates.truncate(MAX_CANDIDATES - usize::from(reflexive.is_some()));
        candidates.extend(reflexive);
        if updates.send((candidates, relay)).await.is_err() {
            return;
        }
    }
}

async fn resolve(host: &str) -> Option<SocketAddr> {
    if host.is_empty() {
        return None;
    }
    let addresses: Vec<_> = timeout(REQUEST_TIMEOUT, tokio::net::lookup_host(host))
        .await
        .ok()?
        .ok()?
        .map(canonical)
        .collect();
    addresses
        .iter()
        .copied()
        .find(SocketAddr::is_ipv4)
        .or_else(|| addresses.first().copied())
}

fn local_candidates(port: u16) -> Vec<Candidate> {
    let usb: HashSet<_> = match usb_wired::enumerate() {
        Ok(interfaces) => interfaces
            .into_iter()
            .map(|interface| interface.ip)
            .collect(),
        Err(error) => {
            hbb_common::throttled_log!(
                Duration::from_secs(30),
                warn,
                "USB media interface discovery failed: {}",
                error.kind()
            );
            HashSet::new()
        }
    };
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(error) => {
            hbb_common::throttled_log!(
                Duration::from_secs(30),
                warn,
                "Media interface discovery failed: {}",
                error.kind()
            );
            return Vec::new();
        }
    };
    let mut candidates: Vec<_> = interfaces
        .into_iter()
        .filter(|interface| interface.is_oper_up() && !interface.is_loopback())
        .filter_map(|interface| {
            let ip = interface.ip();
            let mut addr = SocketAddr::new(ip, port);
            if let SocketAddr::V6(v6) = &mut addr
                && v6.ip().is_unicast_link_local()
            {
                v6.set_scope_id(interface.index?);
            }
            let kind = match ip {
                _ if usb.contains(&ip) => CandidateKind::Usb,
                _ if is_tailscale(ip) => CandidateKind::Tailscale,
                IpAddr::V4(_) => CandidateKind::Lan,
                IpAddr::V6(ip) if ip.segments()[0] & 0xe000 == 0x2000 => CandidateKind::Ipv6,
                _ => return None,
            };
            Some(Candidate { kind, addr })
        })
        .filter(Candidate::is_usable)
        .collect();
    candidates.sort_by_key(|candidate| (candidate.kind, candidate.addr));
    candidates.dedup();
    candidates
}

fn scoped_candidates(remote: Vec<Candidate>, local: &[Candidate]) -> Vec<Candidate> {
    let usb_scopes: HashSet<_> = local
        .iter()
        .filter_map(|candidate| match candidate.addr {
            SocketAddr::V6(addr)
                if candidate.kind == CandidateKind::Usb && addr.scope_id() != 0 =>
            {
                Some(addr.scope_id())
            }
            _ => None,
        })
        .collect();
    let mut candidates = Vec::new();
    for candidate in remote {
        if let SocketAddr::V6(addr) = candidate.addr
            && addr.ip().is_unicast_link_local()
        {
            // IPv6 scope ID 只在各自设备上有效。
            candidates.extend(usb_scopes.iter().map(|scope| Candidate {
                addr: std::net::SocketAddrV6::new(*addr.ip(), addr.port(), 0, *scope).into(),
                ..candidate
            }));
        } else {
            candidates.push(candidate);
        }
    }
    candidates.sort_by_key(|candidate| (candidate.kind, candidate.addr));
    candidates.dedup();
    candidates.truncate(MAX_CANDIDATES);
    candidates
}

fn tls_connector(url: &Url) -> Option<Connector> {
    if url.scheme() != "wss"
        || !url
            .host_str()
            .is_some_and(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok())
    {
        return None;
    }
    // 与 API 一致，仅 IP 地址允许自签证书，TLS 握手仍验证服务器持有证书私钥。
    let provider = default_provider();
    let verifier = IpCertificate(provider.signature_verification_algorithms);
    let tls = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Some(Connector::Rustls(Arc::new(tls)))
}

#[derive(Debug)]
struct IpCertificate(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for IpCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if !matches!(name, ServerName::IpAddress(_)) {
            return Err(TlsError::General("Expected an IP TLS endpoint".into()));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, signature, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, signature, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

static PROCESS: Mutex<Option<Process>> = Mutex::new(None);

struct Process {
    client: SignalClient,
    worker: JoinHandle<()>,
    host: bool,
}

pub(crate) fn start_process(runtime: &Handle, host: bool) {
    librustdesk::kfr_video::register(super::video_session::open);
    let (client, worker) = SignalClient::start(runtime);
    if let Ok(mut process) = PROCESS.lock() {
        if let Some(previous) = process.replace(Process {
            client,
            worker,
            host,
        }) {
            previous.worker.abort();
        }
    }
    refresh();
}

pub(crate) fn stop_process() {
    if let Ok(mut process) = PROCESS.lock()
        && let Some(process) = process.take()
    {
        process.worker.abort();
    }
}

#[cfg(windows)]
pub(crate) fn set_host_mode(host: bool) {
    if let Ok(mut process) = PROCESS.lock()
        && let Some(process) = process.as_mut()
    {
        process.host = host;
    }
    refresh();
}

pub fn process_client() -> Option<SignalClient> {
    PROCESS
        .lock()
        .ok()?
        .as_ref()
        .map(|process| process.client.clone())
}

pub(crate) fn refresh() {
    let Ok(process) = PROCESS.lock() else { return };
    let Some(process) = process.as_ref() else {
        return;
    };
    let settings = api::signed_in_server().and_then(|(server, token)| {
        let config = ServerConfig::get();
        if config.signal_ws_url.is_empty() {
            return None;
        }
        match SignalConfig::new(
            &server,
            &config.signal_ws_url,
            token,
            Config::get_id(),
            process.host,
            config.stun_addr,
            config.udp_relay_addr,
        ) {
            Ok(config) => Some(config),
            Err(reason) => {
                hbb_common::log::warn!("media signaling configuration rejected: {reason}");
                None
            }
        }
    });
    process.client.configure(settings);
}

#[cfg(test)]
impl SignalClient {
    pub(super) fn media_endpoint(&self) -> Option<Arc<MediaEndpoint>> {
        self.ready.borrow().as_ref().map(|registration| registration.endpoint.clone())
    }
}
