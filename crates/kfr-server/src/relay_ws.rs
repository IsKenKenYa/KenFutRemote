use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use axum::{
    extract::{
        Query, State as Extract,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use sqlx::SqlitePool;
use tokio::{
    sync::{Semaphore, oneshot},
    time::{Instant, MissedTickBehavior, interval, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    State,
    api::{ApiError, ApiResult},
    relay::{SessionSnapshot, TokenBucket, session_audit_target, valid_uuid},
    signal_ws::SignalAuth,
    storage::{now, record_audit, valid_peer_id},
};

pub(crate) const PATH: &str = "/api/v1/relay/ws";

const MAX_RELAY_FRAME_BYTES: usize = 1024 * 1024;
const MAX_CONNECTIONS: usize = 2048;
const MAX_ORPHANS: usize = 1024;
const MAX_ACTIVE: usize = 1024;
const ORPHAN_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(250);

pub struct RelayWs {
    slots: Mutex<HashMap<String, Slot>>,
    max_mbps: Arc<AtomicU64>,
    connections: Arc<Semaphore>,
    next_waiter_id: AtomicU64,
    clock: Instant,
    db: SqlitePool,
}

enum Slot {
    Waiting(WaitingPeer),
    Active(Arc<WsSession>),
}

struct WaitingPeer {
    waiter_id: u64,
    peer_id: String,
    since: Instant,
    cancel: CancellationToken,
    tx: oneshot::Sender<PairedPeer>,
}

struct PairedPeer {
    socket: WebSocket,
    session: Arc<WsSession>,
}

struct WsSession {
    cancel: CancellationToken,
    peer_ids: [String; 2],
    started_at: i64,
    activity_ms: AtomicU64,
    tx_bytes: AtomicU64,
    rx_bytes: AtomicU64,
    rates: Mutex<RateSample>,
}

struct RateSample {
    at: Instant,
    tx: u64,
    rx: u64,
    tx_bps: u64,
    rx_bps: u64,
}

impl RelayWs {
    pub fn new(max_mbps: Arc<AtomicU64>, db: SqlitePool) -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            max_mbps,
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            next_waiter_id: AtomicU64::new(1),
            clock: Instant::now(),
            db,
        }
    }

    pub fn snapshot(&self) -> Vec<SessionSnapshot> {
        self.slots
            .lock()
            .expect("ws relay registry lock poisoned")
            .iter()
            .filter_map(|(id, slot)| {
                let Slot::Active(session) = slot else {
                    return None;
                };
                if session.cancel.is_cancelled() {
                    return None;
                }
                let sample = session.rates.lock().expect("ws relay sample lock poisoned");
                Some(SessionSnapshot {
                    id: id.clone(),
                    peer_ids: session.peer_ids.clone(),
                    started_at: session.started_at,
                    tx_bytes: session.tx_bytes.load(Relaxed),
                    rx_bytes: session.rx_bytes.load(Relaxed),
                    tx_bps: sample.tx_bps,
                    rx_bps: sample.rx_bps,
                })
            })
            .collect()
    }

    pub fn disconnect(&self, id: &str) -> bool {
        let mut slots = self.slots.lock().expect("ws relay registry lock poisoned");
        match slots.get(id) {
            Some(Slot::Active(session)) if !session.cancel.is_cancelled() => {
                session.cancel.cancel();
                true
            }
            Some(Slot::Waiting(waiter)) => {
                waiter.cancel.cancel();
                slots.remove(id);
                true
            }
            _ => false,
        }
    }

    pub fn disconnect_peer(&self, peer_id: &str) {
        self.slots
            .lock()
            .expect("ws relay registry lock poisoned")
            .retain(|_, slot| match slot {
                Slot::Waiting(waiter) => {
                    if waiter.peer_id == peer_id {
                        waiter.cancel.cancel();
                        return false;
                    }
                    true
                }
                Slot::Active(session) => {
                    if session.peer_ids.iter().any(|id| id == peer_id) {
                        session.cancel.cancel();
                    }
                    true
                }
            });
    }

    fn elapsed_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    fn is_active(&self, uuid: &str) -> bool {
        matches!(
            self.slots
                .lock()
                .expect("ws relay registry lock poisoned")
                .get(uuid),
            Some(Slot::Active(_))
        )
    }

    fn register_or_pair(
        &self,
        uuid: &str,
        peer_id: String,
        socket: WebSocket,
    ) -> PairingOutcome {
        let mut current_socket = socket;
        loop {
            let mut slots = self.slots.lock().expect("ws relay registry lock poisoned");
            slots.retain(|_, slot| match slot {
                Slot::Waiting(waiter) => waiter.since.elapsed() < ORPHAN_TIMEOUT,
                Slot::Active(_) => true,
            });
            match slots.get(uuid) {
                Some(Slot::Active(_)) => return PairingOutcome::Rejected(Box::new(current_socket)),
                Some(Slot::Waiting(_)) => {
                    let active_count = slots
                        .values()
                        .filter(|slot| matches!(slot, Slot::Active(_)))
                        .count();
                    if active_count >= MAX_ACTIVE {
                        return PairingOutcome::Rejected(Box::new(current_socket));
                    }
                    let Some(Slot::Waiting(waiter)) = slots.remove(uuid) else {
                        continue;
                    };
                    let session = Arc::new(WsSession {
                        cancel: CancellationToken::new(),
                        peer_ids: [waiter.peer_id, peer_id.clone()],
                        started_at: now(),
                        activity_ms: AtomicU64::new(self.elapsed_ms()),
                        tx_bytes: AtomicU64::new(0),
                        rx_bytes: AtomicU64::new(0),
                        rates: Mutex::new(RateSample {
                            at: Instant::now(),
                            tx: 0,
                            rx: 0,
                            tx_bps: 0,
                            rx_bps: 0,
                        }),
                    });
                    slots.insert(uuid.to_owned(), Slot::Active(session.clone()));
                    drop(slots);
                    match waiter.tx.send(PairedPeer {
                        socket: current_socket,
                        session: session.clone(),
                    }) {
                        Ok(()) => return PairingOutcome::HandedOff(session),
                        Err(returned) => {
                            let mut slots =
                                self.slots.lock().expect("ws relay registry lock poisoned");
                            if matches!(
                                slots.get(uuid),
                                Some(Slot::Active(existing)) if Arc::ptr_eq(existing, &session)
                            ) {
                                slots.remove(uuid);
                            }
                            current_socket = returned.socket;
                        }
                    }
                }
                None => {
                    let waiting_count = slots
                        .values()
                        .filter(|slot| matches!(slot, Slot::Waiting(_)))
                        .count();
                    if waiting_count >= MAX_ORPHANS {
                        return PairingOutcome::Rejected(Box::new(current_socket));
                    }
                    let waiter_id = self.next_waiter_id.fetch_add(1, Relaxed);
                    let cancel = CancellationToken::new();
                    let (tx, rx) = oneshot::channel();
                    slots.insert(
                        uuid.to_owned(),
                        Slot::Waiting(WaitingPeer {
                            waiter_id,
                            peer_id,
                            since: Instant::now(),
                            cancel: cancel.clone(),
                            tx,
                        }),
                    );
                    return PairingOutcome::Waiting {
                        waiter_id,
                        socket: Box::new(current_socket),
                        cancel,
                        rx,
                    };
                }
            }
        }
    }

    fn remove_waiter(&self, uuid: &str, waiter_id: u64) {
        let mut slots = self.slots.lock().expect("ws relay registry lock poisoned");
        if matches!(
            slots.get(uuid),
            Some(Slot::Waiting(waiter)) if waiter.waiter_id == waiter_id
        ) {
            slots.remove(uuid);
        }
    }
}

enum PairingOutcome {
    Waiting {
        waiter_id: u64,
        socket: Box<WebSocket>,
        cancel: CancellationToken,
        rx: oneshot::Receiver<PairedPeer>,
    },
    HandedOff(Arc<WsSession>),
    Rejected(Box<WebSocket>),
}

#[derive(Deserialize)]
pub(crate) struct RelayQuery {
    uuid: String,
    #[serde(default)]
    peer_id: Option<String>,
}

pub(crate) async fn upgrade(
    auth: SignalAuth,
    Extract(state): Extract<Arc<State>>,
    Query(query): Query<RelayQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if !valid_uuid(&query.uuid) {
        return Err(ApiError::bad("Invalid relay UUID"));
    }
    let peer_id = match query.peer_id {
        Some(id) if !id.is_empty() => {
            if !valid_peer_id(&id) {
                return Err(ApiError::bad("Invalid peer ID"));
            }
            id
        }
        _ => String::new(),
    };
    if state.relay_ws.is_active(&query.uuid) {
        return Err(ApiError::conflict("Relay UUID already active"));
    }
    let permit = state
        .relay_ws
        .connections
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::unavailable("Too many relay connections"))?;
    let actor = auth.actor();
    let uuid = query.uuid;
    Ok(ws
        .max_message_size(MAX_RELAY_FRAME_BYTES)
        .max_frame_size(MAX_RELAY_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            serve_ws_relay(state, uuid, peer_id, actor, socket).await;
        }))
}

async fn serve_ws_relay(
    state: Arc<State>,
    uuid: String,
    peer_id: String,
    actor: String,
    socket: WebSocket,
) {
    match state.relay_ws.register_or_pair(&uuid, peer_id, socket) {
        PairingOutcome::Rejected(mut rejected) => {
            close_socket(&mut rejected).await;
        }
        PairingOutcome::HandedOff(session) => {
            session.cancel.cancelled().await;
        }
        PairingOutcome::Waiting {
            waiter_id,
            mut socket,
            cancel,
            rx,
        } => {
            let paired = tokio::select! {
                res = rx => res.ok(),
                _ = cancel.cancelled() => None,
                () = sleep(ORPHAN_TIMEOUT) => None,
            };
            let Some(second) = paired else {
                state.relay_ws.remove_waiter(&uuid, waiter_id);
                close_socket(&mut socket).await;
                return;
            };
            bridge_sockets(state, uuid, actor, *socket, second.socket, second.session).await;
        }
    }
}

async fn bridge_sockets(
    state: Arc<State>,
    uuid: String,
    actor: String,
    first: WebSocket,
    second: WebSocket,
    session: Arc<WsSession>,
) {
    let audit_target = session_audit_target(&uuid, &session.peer_ids);
    record_audit(
        &state.relay_ws.db,
        actor.clone(),
        "relay.ws.start",
        audit_target.clone(),
    );
    let guard = ActiveGuard {
        relay_ws: &state.relay_ws,
        id: uuid,
        actor,
        audit_target,
        session: &session,
    };
    let bucket = TokenBucket::new(state.relay_ws.max_mbps.clone());
    let (mut first_tx, first_rx) = first.split();
    let (mut second_tx, second_rx) = second.split();
    let first_to_second = forward_frames(
        &state.relay_ws,
        &session,
        &bucket,
        &session.tx_bytes,
        first_rx,
        &mut second_tx,
    );
    let second_to_first = forward_frames(
        &state.relay_ws,
        &session,
        &bucket,
        &session.rx_bytes,
        second_rx,
        &mut first_tx,
    );
    let monitor = sample_and_watch_idle(&state.relay_ws, &session);
    tokio::select! {
        _ = session.cancel.cancelled() => {}
        () = first_to_second => {}
        () = second_to_first => {}
        () = monitor => {}
    }
    session.cancel.cancel();
    if timeout(CLOSE_TIMEOUT, first_tx.send(Message::Close(None)))
        .await
        .is_err()
    {
        tracing::trace!("timed out closing first WS relay peer");
    }
    if timeout(CLOSE_TIMEOUT, second_tx.send(Message::Close(None)))
        .await
        .is_err()
    {
        tracing::trace!("timed out closing second WS relay peer");
    }
    drop(guard);
}

async fn forward_frames(
    relay_ws: &RelayWs,
    session: &WsSession,
    bucket: &TokenBucket,
    counter: &AtomicU64,
    mut reader: futures_util::stream::SplitStream<WebSocket>,
    writer: &mut futures_util::stream::SplitSink<WebSocket, Message>,
) {
    while let Some(incoming) = reader.next().await {
        match incoming {
            Ok(Message::Binary(data)) => {
                let len = data.len();
                let delay = bucket.reserve(len);
                if !delay.is_zero() {
                    sleep(delay).await;
                }
                if writer.send(Message::Binary(data)).await.is_err() {
                    break;
                }
                counter.fetch_add(len as u64, Relaxed);
                session
                    .activity_ms
                    .fetch_max(relay_ws.elapsed_ms(), Relaxed);
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Text(_)) => {
                session
                    .activity_ms
                    .fetch_max(relay_ws.elapsed_ms(), Relaxed);
            }
        }
    }
}

async fn sample_and_watch_idle(relay_ws: &RelayWs, session: &WsSession) {
    let mut ticker = interval(SAMPLE_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let elapsed = relay_ws.elapsed_ms();
        if elapsed.saturating_sub(session.activity_ms.load(Relaxed))
            >= IDLE_TIMEOUT.as_millis() as u64
        {
            return;
        }
        let mut sample = session.rates.lock().expect("ws relay sample lock poisoned");
        let millis = (sample.at.elapsed().as_millis() as u64).max(1);
        let tx = session.tx_bytes.load(Relaxed);
        let rx = session.rx_bytes.load(Relaxed);
        sample.tx_bps = tx.saturating_sub(sample.tx).saturating_mul(8_000) / millis;
        sample.rx_bps = rx.saturating_sub(sample.rx).saturating_mul(8_000) / millis;
        sample.tx = tx;
        sample.rx = rx;
        sample.at = Instant::now();
    }
}

async fn close_socket(socket: &mut WebSocket) {
    if timeout(CLOSE_TIMEOUT, socket.send(Message::Close(None)))
        .await
        .is_err()
    {
        tracing::trace!("timed out closing rejected WS relay socket");
    }
}

struct ActiveGuard<'a> {
    relay_ws: &'a RelayWs,
    id: String,
    actor: String,
    audit_target: String,
    session: &'a Arc<WsSession>,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.session.cancel.cancel();
        let mut slots = self
            .relay_ws
            .slots
            .lock()
            .expect("ws relay registry lock poisoned");
        if matches!(
            slots.get(&self.id),
            Some(Slot::Active(existing)) if Arc::ptr_eq(existing, self.session)
        ) {
            slots.remove(&self.id);
        }
        record_audit(
            &self.relay_ws.db,
            self.actor.clone(),
            "relay.ws.end",
            self.audit_target.clone(),
        );
    }
}
