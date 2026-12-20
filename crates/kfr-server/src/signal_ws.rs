use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{
        FromRequestParts, Query, State as Extract,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{header, request::Parts},
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use sodiumoxide::utils::memcmp;
use tokio::{
    sync::{Semaphore, mpsc},
    time::{Instant, MissedTickBehavior, interval, timeout_at},
};
use tokio_util::sync::CancellationToken;

use crate::{
    State,
    api::{ApiError, ApiResult, bearer_hash, session_user},
    identity::token_hash,
    storage::{now, valid_peer_id},
};

mod assembly;
mod punch;

use assembly::{AssemblyCaps, Control};
use punch::{Candidate, PunchRequest, valid_candidates};

pub(crate) const PATH: &str = "/api/v1/signal/ws";
const MAX_MESSAGE_BYTES: usize = 8 * 1024;
const OUTBOUND_QUEUE: usize = 16;
const CONNECTION_LIMIT: usize = 128;
const SESSION_RECHECK: Duration = Duration::from_secs(5);

pub struct SignalHub {
    peers: Mutex<HashMap<(String, bool), Peer>>,
    next_id: AtomicU64,
    connections: Arc<Semaphore>,
}

impl Default for SignalHub {
    fn default() -> Self {
        Self {
            peers: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
            connections: Arc::new(Semaphore::new(CONNECTION_LIMIT)),
        }
    }
}

impl SignalHub {
    pub fn remove(&self, peer_id: &str) {
        let mut peers = self.peers.lock().expect("signal peers lock poisoned");
        for host in [true, false] {
            if let Some(peer) = peers.remove(&(peer_id.to_owned(), host)) {
                peer.cancel.cancel();
            }
        }
    }

    pub(crate) fn revoke_token(&self, hash: &[u8]) {
        self.revoke_sessions(|session| memcmp(hash, &session.hash));
    }

    pub(crate) fn revoke_user(&self, id: &str) {
        self.revoke_sessions(|session| session.user_id == id);
    }

    fn revoke_sessions(&self, matches: impl Fn(&SignalSession) -> bool) {
        self.peers
            .lock()
            .expect("signal peers lock poisoned")
            .retain(|_, peer| {
                if peer.session.as_deref().is_some_and(&matches) {
                    peer.cancel.cancel();
                    return false;
                }
                true
            });
    }

    fn register(&self, id: (String, bool), peer: Peer) -> bool {
        let mut peers = self.peers.lock().expect("signal peers lock poisoned");
        match peers.entry(id) {
            Entry::Occupied(mut entry) => {
                let old = entry.get();
                if old.conn_id > peer.conn_id {
                    return false;
                }
                if old.conn_id != peer.conn_id {
                    old.cancel.cancel();
                }
                let mut peer = peer;
                if old.conn_id == peer.conn_id {
                    peer.assembly_caps = old.assembly_caps;
                }
                entry.insert(peer);
            }
            Entry::Vacant(entry) => {
                entry.insert(peer);
            }
        }
        true
    }
}

pub(crate) async fn upgrade(
    auth: SignalAuth,
    Extract(state): Extract<Arc<State>>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let permit = state
        .signal
        .connections
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::unavailable("Too many signaling connections"))?;
    Ok(ws
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            serve_socket(state, auth, socket).await;
        }))
}

pub(crate) struct SignalAuth {
    session: Option<Arc<SignalSession>>,
}

impl SignalAuth {
    pub(crate) fn actor(&self) -> String {
        self.session
            .as_ref()
            .map_or_else(|| "admin-token".into(), |s| s.user_id.clone())
    }
}

struct SignalSession {
    user_id: String,
    hash: Vec<u8>,
    expires_at: i64,
}

impl FromRequestParts<Arc<State>> for SignalAuth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<State>) -> ApiResult<Self> {
        #[derive(Deserialize)]
        struct TokenQuery {
            token: String,
        }
        let hash = if parts.headers.contains_key(header::AUTHORIZATION) {
            bearer_hash(&parts.headers)?
        } else {
            let Query(TokenQuery { token }) =
                Query::try_from_uri(&parts.uri).map_err(|_| ApiError::unauthorized())?;
            if !(20..=512).contains(&token.len()) {
                return Err(ApiError::unauthorized());
            }
            token_hash(&token)
        };
        if memcmp(&hash, &state.admin_token_hash) {
            return Ok(Self { session: None });
        }
        let user = session_user(state, &hash)
            .await?
            .ok_or_else(ApiError::unauthorized)?;
        let expires_at = sqlx::query_scalar(
            "SELECT expires_at FROM sessions WHERE token_hash = ? AND expires_at > ?",
        )
        .bind(&hash)
        .bind(now())
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
        Ok(Self {
            session: Some(Arc::new(SignalSession {
                user_id: user.id,
                hash,
                expires_at,
            })),
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Incoming {
    Candidates {
        peer_id: String,
        candidates: Vec<Candidate>,
        #[serde(default = "default_host")]
        host: bool,
    },
    PunchRequest(PunchRequest),
    ApolloPairRequest(assembly::PairRequest),
    ApolloPairResponse(assembly::PairResponse),
    AssemblyCaps(AssemblyCaps),
    AssemblyCapsQuery {
        target_peer_id: String,
    },
    Ping,
}

fn default_host() -> bool {
    true
}

struct Peer {
    conn_id: u64,
    session: Option<Arc<SignalSession>>,
    candidates: Vec<Candidate>,
    assembly_caps: Option<AssemblyCaps>,
    outbound: mpsc::Sender<Outbound>,
    cancel: CancellationToken,
}

impl Peer {
    fn is_current(&self) -> bool {
        self.session
            .as_ref()
            .is_none_or(|session| session.expires_at > now())
    }
}

struct Outbound {
    value: Value,
    deadline: Option<Instant>,
}

struct Connection<'a> {
    state: &'a State,
    conn_id: u64,
    auth: SignalAuth,
    registration: Option<(String, bool)>,
    outbound: mpsc::Sender<Outbound>,
    cancel: CancellationToken,
}

impl Connection<'_> {
    async fn reply(&mut self, text: &str) -> ApiResult<Option<Value>> {
        let message = serde_json::from_str(text).map_err(|_| ApiError::bad("invalid_message"))?;
        match message {
            Incoming::Candidates {
                peer_id,
                candidates,
                host,
            } => self.register(peer_id, candidates, host).await.map(Some),
            Incoming::PunchRequest(request) => self.punch(request),
            Incoming::ApolloPairRequest(request) => self.relay_pair(Control::PairRequest(request)),
            Incoming::ApolloPairResponse(response) => {
                self.relay_pair(Control::PairResponse(response))
            }
            Incoming::AssemblyCaps(caps) => self.assembly(Control::PublishCaps(caps)),
            Incoming::AssemblyCapsQuery { target_peer_id } => {
                self.assembly(Control::QueryCaps(target_peer_id))
            }
            Incoming::Ping => Ok(Some(json!({"type":"pong", "ts_unix_ms":unix_ms()}))),
        }
    }

    async fn register(
        &mut self,
        peer_id: String,
        candidates: Vec<Candidate>,
        host: bool,
    ) -> ApiResult<Value> {
        if !valid_peer_id(&peer_id) || !valid_candidates(&candidates) {
            return Err(ApiError::bad("invalid_candidates"));
        }
        let registration = (peer_id.clone(), host);
        if self
            .registration
            .as_ref()
            .is_some_and(|current| current != &registration)
        {
            return Err(ApiError::bad("peer_id_changed"));
        }
        let _write = self.state.peers.writes.lock().await;
        if let Some(session) = &self.auth.session {
            let allowed: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM devices JOIN sessions USING(user_id)
                 JOIN users ON users.id = devices.user_id
                 WHERE peer_id = ? AND devices.user_id = ? AND sessions.token_hash = ?
                 AND sessions.expires_at > ? AND users.disabled = 0
                 AND NOT EXISTS(SELECT 1 FROM rendezvous_keys k WHERE k.peer_id = devices.peer_id
                     AND k.uuid != devices.rendezvous_uuid))",
            )
            .bind(&peer_id)
            .bind(&session.user_id)
            .bind(&session.hash)
            .bind(now())
            .fetch_one(&self.state.db)
            .await?;
            if !allowed {
                return Err(ApiError::forbidden("peer_unavailable"));
            }
        }
        let count = candidates.len();
        let peer = Peer {
            conn_id: self.conn_id,
            session: self.auth.session.clone(),
            candidates,
            assembly_caps: None,
            outbound: self.outbound.clone(),
            cancel: self.cancel.clone(),
        };
        if self.cancel.is_cancelled() || !self.state.signal.register(registration.clone(), peer) {
            return Err(ApiError::forbidden("peer_unavailable"));
        }
        if host {
            self.state.peers.heartbeat(&peer_id);
        }
        let reply = json!({"type":"candidates_ack", "peer_id":peer_id, "count":count});
        self.registration = Some(registration);
        Ok(reply)
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        let Some(id) = &self.registration else { return };
        let mut peers = self
            .state
            .signal
            .peers
            .lock()
            .expect("signal peers lock poisoned");
        if let Entry::Occupied(entry) = peers.entry(id.clone())
            && entry.get().conn_id == self.conn_id
        {
            entry.remove();
        }
    }
}

async fn serve_socket(state: Arc<State>, auth: SignalAuth, socket: WebSocket) {
    let (mut writer, mut reader) = socket.split();
    let (outbound, mut queued) = mpsc::channel(OUTBOUND_QUEUE);
    let cancel = CancellationToken::new();
    let session = auth.session.clone();
    let mut connection = Connection {
        state: &state,
        conn_id: state.signal.next_id.fetch_add(1, Relaxed),
        auth,
        registration: None,
        outbound,
        cancel: cancel.clone(),
    };
    let read = async {
        while let Some(incoming) = reader.next().await {
            match incoming {
                Ok(Message::Text(text)) => {
                    let reply = match connection.reply(text.as_str()).await {
                        Ok(Some(value)) => value,
                        Ok(None) => continue,
                        Err(error) => json!({"type":"error", "error":error.message()}),
                    };
                    if connection
                        .outbound
                        .try_send(Outbound {
                            value: reply,
                            deadline: None,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(Message::Close(_)) => break,
                Err(_) => {
                    tracing::trace!("reading signaling WebSocket failed");
                    break;
                }
                Ok(_) => {}
            }
        }
    };
    let write = async {
        while let Some(Outbound { value, deadline }) = queued.recv().await {
            let message = Message::Text(value.to_string().into());
            let sent = if let Some(deadline) = deadline {
                if Instant::now() >= deadline {
                    tracing::trace!("signaling message missed its send deadline");
                    break;
                }
                match timeout_at(deadline, writer.send(message)).await {
                    Ok(sent) => sent,
                    Err(_) => break,
                }
            } else {
                writer.send(message).await
            };
            if sent.is_err() {
                tracing::trace!("writing signaling WebSocket failed");
                break;
            }
        }
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => {},
        _ = watch_session(&state, session.as_deref()), if session.is_some() => {},
        _ = write => {},
        _ = read => {},
    }
}

async fn watch_session(state: &State, session: Option<&SignalSession>) {
    let Some(session) = session else { return };
    let expires_in_ms = (session.expires_at as u64)
        .saturating_mul(1_000)
        .saturating_sub(unix_ms());
    let revalidate = async {
        let mut check = interval(SESSION_RECHECK);
        check.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            check.tick().await;
            // CLI 可在另一个进程撤销登录会话。
            if !matches!(session_user(state, &session.hash).await, Ok(Some(_))) {
                return;
            }
        }
    };
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(expires_in_ms)) => {},
        _ = revalidate => {},
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
