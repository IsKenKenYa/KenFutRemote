use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use hbb_common::{
    base64::{Engine as _, engine::general_purpose::STANDARD},
    config::Config,
    sodiumoxide::crypto::sign::{PublicKey, Signature, verify_detached},
    tokio::sync::mpsc::UnboundedSender,
};
use serde::{Deserialize, Serialize};

use crate::ipc::Data;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) async fn serve_files(
    mut receiver: hbb_common::tokio::sync::mpsc::UnboundedReceiver<Data>,
    sender: UnboundedSender<Data>,
    conn_id: i32,
) {
    use std::time::Duration;

    use hbb_common::tokio::{self, time};

    use crate::ui_cm_interface::{handle_fs, handle_read_jobs_tick};

    let mut writes = Vec::new();
    let mut reads = Vec::new();
    let mut timer = time::interval(Duration::from_millis(5));
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            message = receiver.recv() => match message {
                Some(Data::FS(operation)) => {
                    handle_fs(operation, &mut writes, &mut reads, &sender, None, conn_id).await;
                }
                Some(Data::Close | Data::Disconnected) | None => break,
                _ => {}
            },
            _ = timer.tick(), if !reads.is_empty() => {
                if let Err(error) = handle_read_jobs_tick(&mut reads, &sender, conn_id).await {
                    hbb_common::log::trace!("Embedded file service stopped: {error}");
                    break;
                }
            }
        }
    }
}

static MANAGER: Mutex<Option<Arc<Manager>>> = Mutex::new(None);
static SAME_ACCOUNT: Mutex<SameAccount> = Mutex::new(SameAccount {
    secret: None,
    user_id: None,
});
static TRUST_TICKET_REPLAY: LazyLock<Mutex<TrustTicketReplay>> = LazyLock::new(Mutex::default);

pub const ALLOW_SAME_ACCOUNT_OPTION: &str = "kfr-allow-same-account";
const TRUST_TICKET_PREFIX: &str = "kfr-tt:";
const MAX_TRUST_TICKET_LEN: usize = 4096;
const MAX_USED_NONCES: usize = 4096;
const INVALID_TRUST_TICKET: &str = "Invalid same-account trust ticket";

pub enum SessionCredential {
    Password(String),
    TrustTicket {
        ticket: String,
        legacy_password: String,
    },
}

#[derive(Deserialize, Serialize)]
pub struct TrustTicketPayload {
    nonce: String,
    caller_user_id: String,
    pub target_peer_id: String,
    exp: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_public_key: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct TrustTicket {
    #[serde(flatten)]
    pub payload: TrustTicketPayload,
    signature: String,
    public_key: String,
}

impl TrustTicket {
    pub fn matches_server_key(&self, server_key: &str) -> bool {
        !server_key.is_empty() && self.public_key == server_key
    }

    pub fn encode(&self) -> Result<String, &'static str> {
        let body = serde_json::to_vec(self).map_err(|_| INVALID_TRUST_TICKET)?;
        let token = format!("{TRUST_TICKET_PREFIX}{}", STANDARD.encode(body));
        if token.len() > MAX_TRUST_TICKET_LEN {
            return Err(INVALID_TRUST_TICKET);
        }
        Ok(token)
    }
}

#[derive(Default)]
pub struct TrustTicketReplay(HashMap<String, i64>);

pub(crate) struct TrustTicketGrant {
    server_key: String,
    peer_id: String,
    user_id: String,
    exp: i64,
}

impl TrustTicketGrant {
    pub(crate) fn is_current(&self) -> bool {
        Config::get_option(ALLOW_SAME_ACCOUNT_OPTION) != "N"
            && unix_time().is_ok_and(|now| self.exp > now)
            && Config::get_option("key") == self.server_key
            && Config::get_id() == self.peer_id
            && SAME_ACCOUNT
                .lock()
                .is_ok_and(|account| account.user_id.as_deref() == Some(self.user_id.as_str()))
    }
}

struct SameAccount {
    secret: Option<String>,
    user_id: Option<String>,
}

pub fn set_same_account(
    secret: Option<String>,
    user_id: Option<String>,
) -> Result<(), &'static str> {
    let mut account = SAME_ACCOUNT
        .lock()
        .map_err(|_| "Same-account settings are unavailable")?;
    *account = SameAccount { secret, user_id };
    Ok(())
}

pub fn same_account_secret() -> Option<String> {
    SAME_ACCOUNT.lock().ok()?.secret.clone()
}

pub fn verify_trust_ticket(
    token: &str,
    server_key: &str,
    local_peer_id: &str,
    local_user_id: &str,
    now: i64,
    allow_same_account: bool,
    replay: &mut TrustTicketReplay,
) -> Result<i64, &'static str> {
    if !allow_same_account {
        return Err("disabled");
    }
    if local_user_id.is_empty() || local_peer_id.is_empty() || token.len() > MAX_TRUST_TICKET_LEN {
        return Err(INVALID_TRUST_TICKET);
    }
    let body = token
        .strip_prefix(TRUST_TICKET_PREFIX)
        .ok_or(INVALID_TRUST_TICKET)?;
    let body = STANDARD.decode(body).map_err(|_| INVALID_TRUST_TICKET)?;
    let ticket: TrustTicket = serde_json::from_slice(&body).map_err(|_| INVALID_TRUST_TICKET)?;
    if !ticket.matches_server_key(server_key) {
        return Err("key_mismatch");
    }
    let payload = ticket.payload;
    if payload.target_peer_id != local_peer_id {
        return Err("peer_id_mismatch");
    }
    if payload.caller_user_id != local_user_id {
        return Err("user_id_mismatch");
    }
    if payload.exp <= now {
        return Err("expired");
    }
    if payload.nonce.is_empty() {
        return Err(INVALID_TRUST_TICKET);
    }
    let key = STANDARD
        .decode(server_key)
        .map_err(|_| INVALID_TRUST_TICKET)?;
    let key = PublicKey::from_slice(&key).ok_or(INVALID_TRUST_TICKET)?;
    let signature = STANDARD
        .decode(ticket.signature)
        .map_err(|_| INVALID_TRUST_TICKET)?;
    let signature = Signature::from_bytes(&signature).map_err(|_| INVALID_TRUST_TICKET)?;
    let signed = serde_json::to_vec(&payload).map_err(|_| INVALID_TRUST_TICKET)?;
    if !verify_detached(&signature, &signed, &key) {
        return Err("invalid_signature");
    }
    if payload.target_public_key.as_ref().is_some_and(|target_key| {
        *target_key != STANDARD.encode(Config::get_key_pair().1)
    }) {
        return Err("peer_key_mismatch");
    }

    replay.0.retain(|_, exp| *exp > now);
    if replay.0.len() >= MAX_USED_NONCES || replay.0.contains_key(&payload.nonce) {
        return Err("replayed_or_replay_cache_full");
    }
    replay.0.insert(payload.nonce, payload.exp);
    Ok(payload.exp)
}

pub(crate) fn consume_trust_ticket(token: &str) -> Result<TrustTicketGrant, &'static str> {
    if Config::get_option(ALLOW_SAME_ACCOUNT_OPTION) == "N" {
        return Err("disabled");
    }
    let account = SAME_ACCOUNT.lock().map_err(|_| INVALID_TRUST_TICKET)?;
    let user_id = account.user_id.as_deref().ok_or("user_id_missing")?;
    let now = unix_time()?;
    let mut replay = TRUST_TICKET_REPLAY
        .lock()
        .map_err(|_| INVALID_TRUST_TICKET)?;
    let server_key = Config::get_option("key");
    let peer_id = Config::get_id();
    let exp = verify_trust_ticket(
        token,
        &server_key,
        &peer_id,
        user_id,
        now,
        true,
        &mut replay,
    )?;
    Ok(TrustTicketGrant {
        server_key,
        peer_id,
        user_id: user_id.to_owned(),
        exp,
    })
}

fn unix_time() -> Result<i64, &'static str> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| INVALID_TRUST_TICKET)?;
    i64::try_from(elapsed.as_secs()).map_err(|_| INVALID_TRUST_TICKET)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IncomingControl {
    Accept,
    Reject,
    Disconnect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IncomingEventKind {
    Request,
    Connected,
    Closed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncomingEvent {
    pub kind: IncomingEventKind,
    pub conn_id: u32,
    pub peer_id: String,
    pub name: String,
    pub ip: IpAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IncomingControlError {
    Unavailable,
    InvalidConnection,
}

struct Manager {
    hook: Box<dyn Fn(IncomingEvent) + Send + Sync>,
    connections: Mutex<Option<HashMap<u32, Entry>>>,
}

struct Entry {
    peer: IncomingEvent,
    sender: UnboundedSender<Data>,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Pending,
    Accepting,
    Authorizing,
    Inactive,
    Connected,
    Closing,
}

/// Installs the host event callback. The callback runs on a connection task.
pub fn set_hook(hook: impl Fn(IncomingEvent) + Send + Sync + 'static) {
    let previous = MANAGER.lock().unwrap().replace(Arc::new(Manager {
        hook: Box::new(hook),
        connections: Mutex::new(Some(HashMap::new())),
    }));
    close_all(previous);
}

pub fn clear_hook() {
    let previous = MANAGER.lock().unwrap().take();
    close_all(previous);
}

pub fn control(conn_id: u32, command: IncomingControl) -> Result<(), IncomingControlError> {
    use IncomingControlError::{InvalidConnection, Unavailable};

    let manager = MANAGER.lock().unwrap().clone().ok_or(Unavailable)?;
    let mut connections = manager.connections.lock().unwrap();
    let entry = connections
        .as_mut()
        .ok_or(Unavailable)?
        .get_mut(&conn_id)
        .ok_or(InvalidConnection)?;
    let (message, next_phase) = match (command, entry.phase) {
        (IncomingControl::Accept, Phase::Pending) => (Data::Authorize, Phase::Accepting),
        (IncomingControl::Reject, Phase::Pending | Phase::Accepting | Phase::Inactive) => {
            (Data::Close, Phase::Closing)
        }
        (IncomingControl::Disconnect, Phase::Connected) => (Data::Close, Phase::Closing),
        _ => return Err(InvalidConnection),
    };
    entry.sender.send(message).map_err(|_| InvalidConnection)?;
    entry.phase = next_phase;
    Ok(())
}

fn close_all(manager: Option<Arc<Manager>>) {
    if let Some(manager) = manager {
        let connections = manager.connections.lock().unwrap().take();
        for entry in connections.into_iter().flat_map(HashMap::into_values) {
            // 接收方可能已经退出。
            entry.sender.send(Data::Close).ok();
        }
    }
}

pub(crate) struct Route {
    manager: Option<Arc<Manager>>,
    conn_id: u32,
    ip: IpAddr,
    sender: UnboundedSender<Data>,
}

impl Route {
    pub(crate) fn new(conn_id: i32, ip: IpAddr, sender: UnboundedSender<Data>) -> Self {
        Self {
            manager: MANAGER.lock().unwrap().clone(),
            conn_id: conn_id as u32,
            ip,
            sender,
        }
    }

    pub(crate) fn reset_request(&self) {
        self.with_entry(|entry| {
            if matches!(entry.phase, Phase::Pending | Phase::Accepting) {
                entry.phase = Phase::Inactive;
            }
        });
    }

    pub(crate) fn claim_accept(&self) -> bool {
        self.with_entry(|entry| {
            if entry.phase == Phase::Accepting {
                entry.phase = Phase::Authorizing;
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
    }

    pub(crate) fn report(&self, kind: IncomingEventKind, peer_id: String, name: String) {
        let Some(manager) = &self.manager else {
            return;
        };
        let peer = IncomingEvent {
            kind,
            conn_id: self.conn_id,
            peer_id,
            name,
            ip: self.ip,
        };
        {
            let mut connections = manager.connections.lock().unwrap();
            let Some(connections) = connections.as_mut() else {
                self.sender.send(Data::Close).ok();
                return;
            };
            if connections.get(&self.conn_id).is_some_and(|entry| {
                entry.phase == Phase::Closing
                    || (entry.phase == Phase::Connected && kind == IncomingEventKind::Connected)
            }) {
                return;
            }
            connections.insert(
                self.conn_id,
                Entry {
                    peer: peer.clone(),
                    sender: self.sender.clone(),
                    phase: if kind == IncomingEventKind::Connected {
                        Phase::Connected
                    } else {
                        Phase::Pending
                    },
                },
            );
        }
        (manager.hook)(peer);
    }

    fn with_entry<T>(&self, action: impl FnOnce(&mut Entry) -> T) -> Option<T> {
        self.manager
            .as_ref()?
            .connections
            .lock()
            .unwrap()
            .as_mut()?
            .get_mut(&self.conn_id)
            .map(action)
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        let Some(manager) = &self.manager else {
            return;
        };
        let entry = manager
            .connections
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|connections| connections.remove(&self.conn_id));
        if let Some(entry) = entry {
            (manager.hook)(IncomingEvent {
                kind: IncomingEventKind::Closed,
                ..entry.peer
            });
        }
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod tests;
