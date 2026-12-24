use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use hbb_common::{
    config::Config,
    tokio::{
        self,
        runtime::Handle,
        sync::{Notify, broadcast, mpsc, oneshot, watch},
        task::JoinHandle,
        time::timeout,
    },
};
use reqwest::Url;
use serde::Deserialize;

use super::udp_channel::{MediaEndpoint, UdpMediaChannel};
use crate::{api, config::ServerConfig};

mod assembly;
mod candidates;
mod connection;

pub use assembly::AssemblyCaps;
use assembly::{PairRequest, PeerCaps, SharedAssembly};
pub use candidates::{Candidate, CandidateKind};
pub(crate) use connection::tls_connector;
use connection::connection;

const MAX_CANDIDATES: usize = 32;
const COMMAND_QUEUE: usize = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const INITIAL_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(8);
#[derive(Clone, Debug, Deserialize)]
pub struct PunchStart {
    pub from_peer_id: String,
    pub session_id: String,
    pub candidates: Vec<Candidate>,
    pub start_at_unix_ms: u64,
}

#[derive(Clone, PartialEq)]
pub(crate) struct WsRelayEndpoint {
    pub(crate) url: Url,
    pub(crate) token: String,
    pub(crate) peer_id: String,
}

#[derive(Clone)]
pub struct NegotiatedPunch {
    pub start: PunchStart,
    local_start_at_unix_ms: u64,
    endpoint: Arc<MediaEndpoint>,
    relay: Option<SocketAddr>,
    ws_relay: Option<WsRelayEndpoint>,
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
                self.ws_relay.clone(),
            )
            .await
    }
}

#[derive(PartialEq)]
pub struct SignalConfig {
    api_url: Url,
    url: Url,
    token: String,
    peer_id: String,
    host: bool,
    stun: String,
    relay: String,
    derp_ws_url: Option<Url>,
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
            api_url: api_url.clone(),
            url,
            token: bearer_token,
            peer_id,
            host,
            stun,
            relay,
            derp_ws_url: None,
        })
    }

    pub fn with_derp_ws_url(mut self, raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return self;
        }
        let expected_scheme = if self.api_url.scheme() == "https" {
            "wss"
        } else {
            "ws"
        };
        if let Ok(parsed) = Url::parse(trimmed)
            && parsed.scheme() == expected_scheme
            && parsed.host() == self.api_url.host()
            && parsed.port_or_known_default() == self.api_url.port_or_known_default()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none()
        {
            self.derp_ws_url = Some(parsed);
        }
        self
    }

    pub(crate) fn ws_relay_endpoint(&self) -> Option<WsRelayEndpoint> {
        self.derp_ws_url.clone().map(|url| WsRelayEndpoint {
            url,
            token: self.token.clone(),
            peer_id: self.peer_id.clone(),
        })
    }
}

#[derive(Clone)]
pub struct SignalClient {
    settings: watch::Sender<Option<Arc<SignalConfig>>>,
    ready: watch::Receiver<Option<Registration>>,
    mesh_refresh: Arc<Notify>,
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
                    Ok(punch)
                        if punch.start.from_peer_id == peer_id
                            && punch.start.session_id == session_id =>
                    {
                        return Ok(punch);
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Err("signal_stopped"),
                }
            }
        })
        .await
        .map_err(|_| "signal_punch_timeout")?
    }

    pub fn start(runtime: &Handle) -> (Self, JoinHandle<()>) {
        Self::start_with_assembly(runtime, None)
    }

    pub(crate) fn start_with_assembly(
        runtime: &Handle,
        assembly: Option<SharedAssembly>,
    ) -> (Self, JoinHandle<()>) {
        let (settings, changed) = watch::channel(None);
        let (published, ready) = watch::channel(None);
        let (inbound, _) = broadcast::channel(COMMAND_QUEUE);
        let mesh_refresh = Arc::new(Notify::new());
        let task = runtime.spawn(run(
            changed,
            published,
            inbound.clone(),
            assembly,
            mesh_refresh.clone(),
        ));
        (
            Self {
                settings,
                ready,
                mesh_refresh,
                inbound,
            },
            task,
        )
    }

    pub fn configure(&self, config: Option<SignalConfig>) {
        let changed = self.settings.send_if_modified(|current| {
            if current.as_deref() == config.as_ref() {
                return false;
            }
            *current = config.map(Arc::new);
            true
        });
        if !changed {
            self.mesh_refresh.notify_one();
        }
    }

    pub fn peer_caps(&self) -> std::collections::HashMap<String, AssemblyCaps> {
        self.ready
            .borrow()
            .as_ref()
            .map_or_else(Default::default, |registration| {
                assembly::peer_caps(&registration.peer_caps)
            })
    }

    pub async fn request_remote_apollo_pin(
        &self,
        target_peer_id: &str,
        pin: &str,
        client_name: &str,
        timeout_after: Duration,
    ) -> Result<(), String> {
        let queue = self
            .ready
            .borrow()
            .as_ref()
            .and_then(|registration| registration.pairs.clone())
            .ok_or("Assembly signaling is not registered")?;
        let (request, reply) = PairRequest::new(target_peer_id, pin, client_name)?;
        queue
            .try_send(request)
            .map_err(|_| "Apollo pairing queue is unavailable")?;
        timeout(timeout_after, reply)
            .await
            .map_err(|_| "Apollo pairing timed out")?
            .map_err(|_| "Assembly signaling disconnected")?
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
    pairs: Option<mpsc::Sender<PairRequest>>,
    peer_caps: PeerCaps,
}

struct Request {
    peer: String,
    session: String,
    candidates: Vec<Candidate>,
    reply: Reply,
}

type Reply = oneshot::Sender<Result<NegotiatedPunch, &'static str>>;

async fn run(
    mut settings: watch::Receiver<Option<Arc<SignalConfig>>>,
    ready: watch::Sender<Option<Registration>>,
    inbound: broadcast::Sender<NegotiatedPunch>,
    assembly: Option<SharedAssembly>,
    mesh_refresh: Arc<Notify>,
) {
    let mut backoff = INITIAL_BACKOFF;
    loop {
        let config = settings.borrow_and_update().clone();
        if let Some(config) = config {
            let active = Arc::new(AtomicBool::new(true));
            let disconnected = tokio::select! {
                biased;
                changed = settings.changed() => changed.map(|()| None),
                reason = connection(&config, &ready, &inbound, assembly.as_ref(), &mesh_refresh, &active) => Ok(Some(reason)),
            };
            active.store(false, Ordering::Release);
            let registered = ready.send_replace(None).is_some();
            if let Some(assembly) = &assembly {
                let current = assembly.clone();
                match tokio::task::spawn_blocking(move || current.lock().unwrap().stop_mesh()).await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        hbb_common::log::warn!("Could not stop assembly mesh: {error}")
                    }
                    Err(_) => break,
                }
            }
            match disconnected {
                Ok(Some(reason)) => {
                    hbb_common::throttled_log!(
                        Duration::from_secs(15),
                        warn,
                        "media signaling disconnected: {reason}"
                    );
                }
                Ok(None) => {
                    backoff = INITIAL_BACKOFF;
                    continue;
                }
                Err(_) => break,
            }
            if registered {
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
static PROCESS: Mutex<Option<Process>> = Mutex::new(None);

struct Process {
    client: SignalClient,
    worker: JoinHandle<()>,
    host: bool,
}

pub(crate) fn start_process(runtime: &Handle, host: bool, assembly: Option<SharedAssembly>) {
    librustdesk::kfr_video::register(super::video_session::open);
    let (client, worker) = SignalClient::start_with_assembly(runtime, assembly);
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
            Ok(signal) => Some(signal.with_derp_ws_url(&config.derp_ws_url)),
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
        self.ready
            .borrow()
            .as_ref()
            .map(|registration| registration.endpoint.clone())
    }
}
