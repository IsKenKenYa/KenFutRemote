//! Device-authenticated HTTP signaling: lease-based presence, P2P candidates, and relay grants.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::SocketAddr,
    sync::{Arc, Mutex},
};

pub use kfr_protocol::signal::SignalEvent;
use kfr_protocol::{
    auth::{AccessDecision, SharePermission},
    signal::{AuthChallenge, RelayPeerRole, RelayTicket, SignalMessage},
};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use crate::{
    storage::{ServerStorage, StorageError},
    unix_now,
};

const CHALLENGE_TTL: i64 = 30;
const PRESENCE_TTL: i64 = 90;
const OFFER_TTL: i64 = 60;
const TICKET_TTL: i64 = 30;
const MAX_CANDIDATES: usize = 16;
const MAX_EVENTS: usize = 32;

#[derive(Debug, Error)]
pub enum SignalError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("invalid signaling message")]
    InvalidMessage,
    #[error("device authentication failed")]
    Unauthorized,
    #[error("device access denied")]
    Forbidden,
    #[error("the device or offer is unavailable")]
    Unavailable,
    #[error("signal queue is full or session ID is already in use")]
    Busy,
    #[error("secure random generator failed")]
    Random,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceToken {
    pub token: String,
    pub expires_at_unix: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RelayEndpointInfo {
    pub relay_addr: String,
    pub relay_spki_pin_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayTicketPairResponse {
    pub session_id: String,
    pub relay_addr: String,
    pub relay_spki_pin_hex: String,
    pub host_public_key_ed25519: String,
    pub client_ticket: RelayTicket,
}

#[derive(Clone)]
pub struct SignalService {
    storage: Arc<dyn ServerStorage>,
    state: Arc<Mutex<State>>,
    tickets: RelayTickets,
}

#[derive(Default)]
struct State {
    challenges: HashMap<String, AuthChallenge>,
    online: HashMap<String, Presence>,
    offers: HashMap<String, Arc<Offer>>,
    paths: HashMap<String, PathExchange>,
}

struct Presence {
    auth: PresenceToken,
    candidates: Vec<SocketAddr>,
    events: VecDeque<SignalEvent>,
    ready: Arc<Notify>,
    websocket: Arc<Semaphore>,
}

impl Presence {
    fn push(&mut self, event: SignalEvent) {
        self.events.push_back(event);
        self.ready.notify_waiters();
    }
}

struct Offer {
    user_id: String,
    client_id: String,
    host_id: String,
    access: AccessDecision,
    expires_at_unix: i64,
}

struct PathExchange {
    session: Arc<Offer>,
    candidates: Option<[Option<SignalMessage>; 2]>,
}

impl From<Arc<Offer>> for PathExchange {
    fn from(session: Arc<Offer>) -> Self {
        Self {
            session,
            candidates: Some([None, None]),
        }
    }
}

impl State {
    fn prune(&mut self, now: i64) {
        self.challenges
            .retain(|_, challenge| challenge.expires_at_unix > now);
        self.online
            .retain(|_, peer| peer.auth.expires_at_unix > now);
        self.offers.retain(|_, offer| offer.expires_at_unix > now);
        self.paths
            .retain(|_, exchange| exchange.session.expires_at_unix > now);
    }

    fn authenticate(
        &mut self,
        device_id: &str,
        token: &str,
        now: i64,
    ) -> Result<&mut Presence, SignalError> {
        let peer = self
            .online
            .get_mut(device_id)
            .ok_or(SignalError::Unauthorized)?;
        // Compare a MAC of the supplied bearer secret without a prefix timing oracle.
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"kfr-presence-token-v1");
        let expected = ring::hmac::sign(&key, peer.auth.token.as_bytes());
        ring::hmac::verify(&key, token.as_bytes(), expected.as_ref())
            .map_err(|_| SignalError::Unauthorized)?;
        if peer.auth.expires_at_unix <= now {
            return Err(SignalError::Unauthorized);
        }
        peer.auth.expires_at_unix = now + PRESENCE_TTL;
        Ok(peer)
    }
}

/// The exact Ed25519 payload is the UTF-8 JSON array containing the domain label,
/// device ID, nonce hex, expiry, and normalized SocketAddr strings, in that order.
pub fn challenge_envelope(challenge: &AuthChallenge, candidates: &[SocketAddr]) -> Vec<u8> {
    serde_json::to_vec(&(
        "kfr-device-presence-v1",
        &challenge.device_id,
        &challenge.nonce_hex,
        challenge.expires_at_unix,
        candidates,
    ))
    .expect("serializing strings and socket addresses cannot fail")
}

pub(crate) fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut result = [0; N];
    if text.len() != N * 2 {
        return None;
    }
    for (out, pair) in result.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
        *out = (char::from(pair[0]).to_digit(16)? * 16 + char::from(pair[1]).to_digit(16)?) as u8;
    }
    Some(result)
}

fn random<const N: usize>() -> Result<[u8; N], SignalError> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| SignalError::Random)?;
    Ok(bytes)
}

fn secret() -> Result<String, SignalError> {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in random::<32>()? {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(hex)
}

impl SignalService {
    pub fn new(storage: Arc<dyn ServerStorage>, tickets: RelayTickets) -> Self {
        Self {
            storage,
            state: Arc::new(Mutex::new(State::default())),
            tickets,
        }
    }

    pub fn revoke_tickets_for_grantee(&self, device_id: &str, grantee_user_id: &str) {
        self.tickets.revoke_for_grantee(device_id, grantee_user_id);
    }

    /// 返回当前信令在线租约仍有效的设备 ID 集合，供设备列表接口刷新在线态。
    pub async fn online_device_ids(&self, now: i64) -> HashSet<String> {
        let mut state = self.state.lock().expect("signal state lock poisoned");
        state.prune(now);
        state.online.keys().cloned().collect()
    }

    pub async fn request_challenge(
        &self,
        device_id: &str,
        public_key_ed25519: &str,
    ) -> Result<AuthChallenge, SignalError> {
        let device = self
            .storage
            .get_device(device_id)
            .await?
            .ok_or(SignalError::Unauthorized)?;
        let key = decode_hex::<32>(&device.public_key_ed25519).ok_or(SignalError::Unauthorized)?;
        if decode_hex::<32>(public_key_ed25519) != Some(key) {
            return Err(SignalError::Unauthorized);
        }
        let now = unix_now();
        let mut state = self.state.lock().unwrap();
        state.prune(now);
        if let Some(challenge) = state.challenges.get(device_id) {
            return Ok(challenge.clone());
        }
        let challenge = AuthChallenge {
            device_id: device_id.into(),
            nonce_hex: secret()?,
            expires_at_unix: now + CHALLENGE_TTL,
        };
        state.challenges.insert(device_id.into(), challenge.clone());
        Ok(challenge)
    }

    pub async fn verify_challenge(
        &self,
        device_id: &str,
        nonce_hex: &str,
        signature_hex: &str,
        candidates: Vec<SocketAddr>,
    ) -> Result<PresenceToken, SignalError> {
        if candidates.len() > MAX_CANDIDATES {
            return Err(SignalError::InvalidMessage);
        }
        let device = self
            .storage
            .get_device(device_id)
            .await?
            .ok_or(SignalError::Unauthorized)?;
        let key = decode_hex::<32>(&device.public_key_ed25519).ok_or(SignalError::Unauthorized)?;
        let signature = decode_hex::<64>(signature_hex).ok_or(SignalError::Unauthorized)?;
        let now = unix_now();
        let mut state = self.state.lock().unwrap();
        state.prune(now);
        let challenge = state
            .challenges
            .get(device_id)
            .filter(|c| c.nonce_hex == nonce_hex)
            .ok_or(SignalError::Unauthorized)?;
        signature::UnparsedPublicKey::new(&signature::ED25519, key)
            .verify(&challenge_envelope(challenge, &candidates), &signature)
            .map_err(|_| SignalError::Unauthorized)?;
        let auth = PresenceToken {
            token: secret()?,
            expires_at_unix: now + PRESENCE_TTL,
        };
        state.challenges.remove(device_id);
        let (events, ready) = state
            .online
            .remove(device_id)
            .map_or_else(Default::default, |peer| (peer.events, peer.ready));
        ready.notify_waiters();
        state.online.insert(
            device_id.into(),
            Presence {
                auth: auth.clone(),
                candidates,
                events,
                ready,
                websocket: Arc::new(Semaphore::new(1)),
            },
        );
        Ok(auth)
    }

    /// Polling also refreshes the presence lease; events are delivered at most once.
    pub fn poll(&self, device_id: &str, token: &str) -> Result<Vec<SignalEvent>, SignalError> {
        let now = unix_now();
        let mut state = self.state.lock().unwrap();
        state.prune(now);
        Ok(state
            .authenticate(device_id, token, now)?
            .events
            .drain(..)
            .collect())
    }

    pub(crate) fn subscribe(
        &self,
        device: &str,
        token: &str,
    ) -> Result<(Arc<Notify>, OwnedSemaphorePermit), SignalError> {
        let mut state = self.state.lock().expect("signal state lock poisoned");
        let peer = state.authenticate(device, token, unix_now())?;
        let permit = peer
            .websocket
            .clone()
            .try_acquire_owned()
            .map_err(|_| SignalError::Busy)?;
        Ok((peer.ready.clone(), permit))
    }

    pub(crate) fn consume_relay_ticket(&self, ticket: &str) -> Option<RelayGrant> {
        self.tickets.take(ticket, unix_now())
    }

    pub(crate) fn packet_relay(&self) -> &crate::relay::derp::Derp {
        &self.tickets.packet_relay
    }

    pub(crate) async fn exchange_path(
        &self,
        device: &str,
        token: &str,
        message: SignalMessage,
    ) -> Result<(), SignalError> {
        let SignalMessage::SessionPath { session_id, path } = &message else {
            return Err(SignalError::InvalidMessage);
        };
        if path.candidate_addrs.len() > MAX_CANDIDATES
            || path.wireguard_public_key == [0; 32]
            || path.mapped.len() > 4
            || path.candidate_addrs.iter().chain(&path.mapped).any(|addr| {
                addr.port() == 0 || addr.ip().is_multicast() || addr.ip().is_unspecified()
            })
        {
            return Err(SignalError::InvalidMessage);
        }
        let session = {
            let mut state = self.state.lock().expect("signal state lock poisoned");
            let now = unix_now();
            state.prune(now);
            state.authenticate(device, token, now)?;
            state
                .paths
                .get(session_id)
                .map(|entry| &entry.session)
                .filter(|session| session.client_id == device || session.host_id == device)
                .cloned()
                .ok_or(SignalError::Unavailable)?
        };
        let acl = self
            .storage
            .check_device_access(&session.user_id, &session.host_id, unix_now())
            .await?;
        if acl != session.access || self.storage.get_device(&session.client_id).await?.is_none() {
            return Err(SignalError::Forbidden);
        }
        let mut state = self.state.lock().expect("signal state lock poisoned");
        let now = unix_now();
        state.prune(now);
        state.authenticate(device, token, now)?;
        let peers = [&session.host_id, &session.client_id];
        for id in peers {
            let peer = state.online.get(id).ok_or(SignalError::Unavailable)?;
            if peer.events.len() >= MAX_EVENTS {
                return Err(SignalError::Busy);
            }
        }
        let exchange = state
            .paths
            .get_mut(session_id)
            .filter(|entry| Arc::ptr_eq(&entry.session, &session))
            .ok_or(SignalError::Unavailable)?;
        let candidates = exchange.candidates.as_mut().ok_or(SignalError::Busy)?;
        candidates[usize::from(device == session.client_id)] = Some(message);
        if candidates.iter().all(Option::is_some)
            && let Some([Some(host), Some(client)]) = exchange.candidates.take()
        {
            for (id, message) in peers.into_iter().zip([client, host]) {
                state
                    .online
                    .get_mut(id)
                    .ok_or(SignalError::Unavailable)?
                    .push(SignalEvent {
                        message,
                        access: None,
                        peer_public_key_ed25519: None,
                        relay_addr: None,
                        relay_spki_pin_hex: None,
                    });
            }
        }
        Ok(())
    }

    pub async fn offer(&self, token: &str, message: SignalMessage) -> Result<(), SignalError> {
        let SignalMessage::SessionOffer {
            session_id,
            from_user_id,
            from_device_id,
            target_device_id,
            mut candidate_addrs,
        } = message
        else {
            return Err(SignalError::InvalidMessage);
        };
        if session_id.is_empty()
            || session_id.len() > 128
            || from_device_id == target_device_id
            || candidate_addrs.len() > MAX_CANDIDATES
        {
            return Err(SignalError::InvalidMessage);
        }
        self.state
            .lock()
            .unwrap()
            .authenticate(&from_device_id, token, unix_now())?;
        let from = self
            .storage
            .get_device(&from_device_id)
            .await?
            .ok_or(SignalError::Unauthorized)?;
        if from.owner_user_id != from_user_id {
            return Err(SignalError::Unauthorized);
        }
        let access = self
            .storage
            .check_device_access(&from_user_id, &target_device_id, unix_now())
            .await?;
        if !access.allowed {
            return Err(SignalError::Forbidden);
        }
        let now = unix_now();
        let mut state = self.state.lock().unwrap();
        state.prune(now);
        let client = state.authenticate(&from_device_id, token, now)?;
        if candidate_addrs.is_empty() {
            candidate_addrs.clone_from(&client.candidates);
        }
        if state.offers.contains_key(&session_id)
            || state.paths.contains_key(&session_id)
            || state
                .offers
                .values()
                .chain(state.paths.values().map(|entry| &entry.session))
                .filter(|session| session.client_id == from_device_id)
                .count()
                >= MAX_EVENTS
        {
            return Err(SignalError::Busy);
        }
        let host = state
            .online
            .get_mut(&target_device_id)
            .ok_or(SignalError::Unavailable)?;
        if host.events.len() >= MAX_EVENTS {
            return Err(SignalError::Busy);
        }
        host.push(SignalEvent {
            message: SignalMessage::SessionOffer {
                session_id: session_id.clone(),
                from_user_id: from_user_id.clone(),
                from_device_id: from_device_id.clone(),
                target_device_id: target_device_id.clone(),
                candidate_addrs,
            },
            access: Some(access.clone()),
            peer_public_key_ed25519: None,
            relay_addr: None,
            relay_spki_pin_hex: None,
        });
        state.offers.insert(
            session_id,
            Arc::new(Offer {
                user_id: from_user_id,
                client_id: from_device_id,
                host_id: target_device_id,
                access,
                expires_at_unix: now + OFFER_TTL,
            }),
        );
        Ok(())
    }

    /// Only the targeted host may answer. An accepted offer is re-authorized before
    /// queuing candidates and issuing separate one-use host/client relay tickets.
    pub async fn answer(
        &self,
        device_id: &str,
        token: &str,
        message: SignalMessage,
    ) -> Result<(), SignalError> {
        let SignalMessage::SessionAnswer {
            session_id,
            accepted,
            mut candidate_addrs,
            reject_reason,
        } = message
        else {
            return Err(SignalError::InvalidMessage);
        };
        if candidate_addrs.len() > MAX_CANDIDATES
            || reject_reason.as_ref().is_some_and(|r| r.len() > 256)
        {
            return Err(SignalError::InvalidMessage);
        }
        let offer = {
            let mut state = self.state.lock().unwrap();
            let now = unix_now();
            state.prune(now);
            state.authenticate(device_id, token, now)?;
            state
                .offers
                .get(&session_id)
                .filter(|offer| offer.host_id == device_id)
                .cloned()
                .ok_or(SignalError::Unavailable)?
        };
        let (target, access) = if accepted {
            let target = self
                .storage
                .get_device(device_id)
                .await?
                .ok_or(SignalError::Unavailable)?;
            let access = self
                .storage
                .check_device_access(&offer.user_id, device_id, unix_now())
                .await?;
            if access != offer.access {
                return Err(SignalError::Forbidden);
            }
            (Some(target), Some(access))
        } else {
            candidate_addrs.clear();
            (None, None)
        };
        let now = unix_now();
        let mut state = self.state.lock().unwrap();
        state.prune(now);
        if !state
            .offers
            .get(&session_id)
            .is_some_and(|pending| Arc::ptr_eq(pending, &offer))
        {
            return Err(SignalError::Unavailable);
        }
        let issue = self.tickets.enabled
            && access
                .as_ref()
                .is_some_and(|acl| acl.effective_max_relay_bitrate_kbps != 0);
        let host = state.authenticate(device_id, token, now)?;
        if accepted && candidate_addrs.is_empty() {
            candidate_addrs.clone_from(&host.candidates);
        }
        if issue && host.events.len() >= MAX_EVENTS {
            return Err(SignalError::Busy);
        }
        let client = state
            .online
            .get_mut(&offer.client_id)
            .ok_or(SignalError::Unavailable)?;
        if client.events.len() + 1 + usize::from(issue) > MAX_EVENTS {
            return Err(SignalError::Busy);
        }
        let pair = if issue {
            let access = access.as_ref().ok_or(SignalError::Forbidden)?;
            let target = target.as_ref().ok_or(SignalError::Unavailable)?;
            let view_only = access.effective_permission == Some(SharePermission::ViewOnly);
            let host_ticket = RelayTicket {
                ticket_id: secret()?,
                session_id: session_id.clone(),
                tenant_id: target.tenant_id.clone(),
                host_device_id: target.id.clone(),
                client_device_id: offer.client_id.clone(),
                requesting_user_id: offer.user_id.clone(),
                role: RelayPeerRole::Host,
                allow_datagrams: true,
                // GameStream HTTP/HTTPS/RTSP bootstrap requires reliable streams even for ViewOnly;
                // input authorization is enforced by the host using the granted AccessDecision.
                allow_reliable_streams: true,
                max_bitrate_kbps: access.effective_max_relay_bitrate_kbps,
                expires_at_unix: now + TICKET_TTL,
            };
            let client_ticket = RelayTicket {
                ticket_id: secret()?,
                role: RelayPeerRole::Client,
                ..host_ticket.clone()
            };
            self.tickets
                .insert_pair(&host_ticket, &client_ticket, view_only, now)?;
            Some((host_ticket, client_ticket))
        } else {
            None
        };
        client.push(SignalEvent {
            message: SignalMessage::SessionAnswer {
                session_id: session_id.clone(),
                accepted,
                candidate_addrs,
                reject_reason,
            },
            access,
            peer_public_key_ed25519: None,
            relay_addr: None,
            relay_spki_pin_hex: None,
        });
        if let Some((host_ticket, client_ticket)) = pair {
            client.push(ticket_event(client_ticket));
            state
                .online
                .get_mut(device_id)
                .ok_or(SignalError::Unavailable)?
                .push(ticket_event(host_ticket));
        }
        state.offers.remove(&session_id);
        if accepted {
            state.paths.insert(session_id, offer.into());
        }
        Ok(())
    }

    /// 已认证主控端直接申请一对一次性 RelayTicket，并通过信令队列通知在线被控端并发挂载中转。
    pub async fn request_relay_tickets(
        &self,
        requesting_user_id: &str,
        session_id: &str,
        host_device_id: &str,
        client_device_id: &str,
        relay_info: &RelayEndpointInfo,
    ) -> Result<RelayTicketPairResponse, SignalError> {
        if !self.tickets.enabled
            || relay_info.relay_addr.trim().is_empty()
            || decode_hex::<32>(&relay_info.relay_spki_pin_hex).is_none()
        {
            return Err(SignalError::Unavailable);
        }
        if session_id.is_empty()
            || session_id.len() > 128
            || host_device_id.is_empty()
            || client_device_id.is_empty()
            || host_device_id == client_device_id
        {
            return Err(SignalError::InvalidMessage);
        }
        let client_device = self
            .storage
            .get_device(client_device_id)
            .await?
            .ok_or(SignalError::Unauthorized)?;
        if client_device.owner_user_id != requesting_user_id {
            return Err(SignalError::Unauthorized);
        }
        let target = self
            .storage
            .get_device(host_device_id)
            .await?
            .ok_or(SignalError::Unavailable)?;
        let now = unix_now();
        let access = self
            .storage
            .check_device_access(requesting_user_id, host_device_id, now)
            .await?;
        if !access.allowed || access.effective_max_relay_bitrate_kbps == 0 {
            return Err(SignalError::Forbidden);
        }

        let mut state = self.state.lock().unwrap();
        state.prune(now);
        if state.paths.contains_key(session_id)
            || state.offers.contains_key(session_id)
            || state
                .paths
                .values()
                .filter(|entry| entry.session.client_id == client_device_id)
                .count()
                >= MAX_EVENTS
        {
            return Err(SignalError::Busy);
        }
        let host = state
            .online
            .get_mut(host_device_id)
            .ok_or(SignalError::Unavailable)?;
        if host.events.len() >= MAX_EVENTS {
            return Err(SignalError::Busy);
        }

        let view_only = access.effective_permission == Some(SharePermission::ViewOnly);
        let host_ticket = RelayTicket {
            ticket_id: secret()?,
            session_id: session_id.to_owned(),
            tenant_id: target.tenant_id.clone(),
            host_device_id: target.id.clone(),
            client_device_id: client_device.id.clone(),
            requesting_user_id: requesting_user_id.to_owned(),
            role: RelayPeerRole::Host,
            allow_datagrams: true,
            allow_reliable_streams: true,
            max_bitrate_kbps: access.effective_max_relay_bitrate_kbps,
            expires_at_unix: now + TICKET_TTL,
        };
        let client_ticket = RelayTicket {
            ticket_id: secret()?,
            role: RelayPeerRole::Client,
            ..host_ticket.clone()
        };
        self.tickets
            .insert_pair(&host_ticket, &client_ticket, view_only, now)?;
        host.push(SignalEvent {
            message: SignalMessage::RelayTicketIssued(host_ticket),
            access: Some(access.clone()),
            peer_public_key_ed25519: Some(client_device.public_key_ed25519),
            relay_addr: Some(relay_info.relay_addr.clone()),
            relay_spki_pin_hex: Some(relay_info.relay_spki_pin_hex.clone()),
        });
        state.paths.insert(
            session_id.into(),
            Arc::new(Offer {
                user_id: requesting_user_id.into(),
                client_id: client_device_id.into(),
                host_id: host_device_id.into(),
                access,
                expires_at_unix: now + OFFER_TTL,
            })
            .into(),
        );
        Ok(RelayTicketPairResponse {
            session_id: session_id.to_owned(),
            relay_addr: relay_info.relay_addr.clone(),
            relay_spki_pin_hex: relay_info.relay_spki_pin_hex.clone(),
            host_public_key_ed25519: target.public_key_ed25519,
            client_ticket,
        })
    }
}

fn ticket_event(ticket: RelayTicket) -> SignalEvent {
    SignalEvent {
        message: SignalMessage::RelayTicketIssued(ticket),
        access: None,
        peer_public_key_ed25519: None,
        relay_addr: None,
        relay_spki_pin_hex: None,
    }
}

/// The signal and relay modes share this one-use bearer ticket store in `all` mode.
#[derive(Clone)]
pub struct RelayTickets {
    enabled: bool,
    issued: Arc<Mutex<HashMap<String, RelayGrant>>>,
    pub(crate) packet_relay: crate::relay::derp::Derp,
}

#[derive(Clone)]
pub(crate) struct RelayGrant {
    pub(crate) ticket: RelayTicket,
    pub(crate) session_tag: u64,
    pub(crate) send_datagrams: bool,
}

impl RelayTickets {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            issued: Arc::default(),
            packet_relay: Default::default(),
        }
    }

    pub fn insert_pair(
        &self,
        host: &RelayTicket,
        client: &RelayTicket,
        view_only: bool,
        now: i64,
    ) -> Result<(), SignalError> {
        let session_tag = u64::from_be_bytes(random()?);
        let mut issued = self.issued.lock().unwrap();
        issued.retain(|_, grant| !grant.ticket.is_expired(now));
        for (ticket, send_datagrams) in [(host, true), (client, !view_only)] {
            issued.insert(
                ticket.ticket_id.clone(),
                RelayGrant {
                    ticket: ticket.clone(),
                    session_tag,
                    send_datagrams,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn take(&self, ticket_id: &str, now: i64) -> Option<RelayGrant> {
        self.issued
            .lock()
            .unwrap()
            .remove(ticket_id)
            .filter(|grant| !grant.ticket.is_expired(now))
    }

    pub(crate) fn revoke_for_grantee(&self, device_id: &str, grantee_user_id: &str) {
        self.issued.lock().unwrap().retain(|_, grant| {
            !(grant.ticket.host_device_id == device_id
                && grant.ticket.requesting_user_id == grantee_user_id)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SqliteStorage;
    use kfr_protocol::auth::{DevicePlatform, DeviceRecord, DeviceShare, User, UserRole};
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    async fn provision(
        storage: &SqliteStorage,
        service: &SignalService,
        id: &str,
        candidates: Vec<SocketAddr>,
    ) -> PresenceToken {
        let user_id = format!("user-{id}");
        storage
            .create_user(
                &User {
                    id: user_id.clone(),
                    tenant_id: "default".into(),
                    username: user_id.clone(),
                    role: UserRole::Member,
                    created_at_unix: 1,
                },
                "unused",
            )
            .await
            .unwrap();
        let pair = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pair.as_ref()).unwrap();
        let public_key = hex(pair.public_key().as_ref());
        storage
            .register_device(&DeviceRecord {
                id: id.into(),
                tenant_id: "default".into(),
                owner_user_id: user_id,
                display_name: id.into(),
                platform: DevicePlatform::Linux,
                public_key_ed25519: public_key.clone(),
                last_observed_addr: None,
                last_seen_unix: 0,
                created_at_unix: 1,
            })
            .await
            .unwrap();
        let challenge = service.request_challenge(id, &public_key).await.unwrap();
        let signature = hex(pair
            .sign(&challenge_envelope(&challenge, &candidates))
            .as_ref());
        assert!(matches!(
            service
                .verify_challenge(
                    id,
                    &challenge.nonce_hex,
                    &signature,
                    vec!["127.0.0.1:1".parse().unwrap()]
                )
                .await,
            Err(SignalError::Unauthorized)
        ));
        let token = service
            .verify_challenge(id, &challenge.nonce_hex, &signature, candidates.clone())
            .await
            .unwrap();
        assert!(matches!(
            service
                .verify_challenge(id, &challenge.nonce_hex, &signature, candidates)
                .await,
            Err(SignalError::Unauthorized)
        ));
        token
    }

    #[tokio::test]
    async fn signed_presence_and_acl_gate_candidate_exchange_and_one_use_tickets() {
        let storage = Arc::new(SqliteStorage::connect("sqlite::memory:").await.unwrap());
        storage.ensure_default_tenant().await.unwrap();
        let tickets = RelayTickets::new(true);
        let service = SignalService::new(storage.clone(), tickets.clone());
        let host_candidate = "192.0.2.1:1111".parse().unwrap();
        let client_candidate = "192.0.2.2:2222".parse().unwrap();
        let host = provision(&storage, &service, "host", vec![host_candidate]).await;
        let client = provision(&storage, &service, "client", vec![client_candidate]).await;
        let offer = |id: &str| SignalMessage::SessionOffer {
            session_id: id.into(),
            from_user_id: "user-client".into(),
            from_device_id: "client".into(),
            target_device_id: "host".into(),
            candidate_addrs: vec![],
        };
        let answer = |id: &str| SignalMessage::SessionAnswer {
            session_id: id.into(),
            accepted: true,
            candidate_addrs: vec![],
            reject_reason: None,
        };
        assert!(matches!(
            service.offer(&host.token, offer("session")).await,
            Err(SignalError::Unauthorized)
        ));
        assert!(matches!(
            service.offer(&client.token, offer("session")).await,
            Err(SignalError::Forbidden)
        ));
        let share = DeviceShare {
            id: "share".into(),
            device_id: "host".into(),
            owner_user_id: "user-host".into(),
            grantee_user_id: "user-client".into(),
            permission: SharePermission::ViewOnly,
            max_relay_bitrate_kbps: Some(4_000),
            expires_at_unix: None,
            created_at_unix: 1,
        };
        storage.create_or_update_share(&share).await.unwrap();
        service
            .offer(&client.token, offer("revoked"))
            .await
            .unwrap();
        storage
            .revoke_share("user-host", "host", "user-client")
            .await
            .unwrap();
        assert!(matches!(
            service.answer("host", &host.token, answer("revoked")).await,
            Err(SignalError::Forbidden)
        ));
        assert!(service.poll("client", &client.token).unwrap().is_empty());
        service.poll("host", &host.token).unwrap();
        storage.create_or_update_share(&share).await.unwrap();
        service
            .offer(&client.token, offer("session"))
            .await
            .unwrap();
        let offers = service.poll("host", &host.token).unwrap();
        assert!(
            matches!(&offers[0].message, SignalMessage::SessionOffer { candidate_addrs, .. } if *candidate_addrs == [client_candidate])
        );
        assert_eq!(
            offers[0].access.as_ref().unwrap().effective_permission,
            Some(SharePermission::ViewOnly)
        );
        assert!(matches!(
            service
                .answer("client", &client.token, answer("session"))
                .await,
            Err(SignalError::Unavailable)
        ));
        service
            .answer("host", &host.token, answer("session"))
            .await
            .unwrap();
        let client_events = service.poll("client", &client.token).unwrap();
        assert!(
            matches!(&client_events[0].message, SignalMessage::SessionAnswer { candidate_addrs, .. } if *candidate_addrs == [host_candidate])
        );
        let SignalMessage::RelayTicketIssued(client_ticket) = &client_events[1].message else {
            panic!("client should receive its own ticket");
        };
        let host_events = service.poll("host", &host.token).unwrap();
        let SignalMessage::RelayTicketIssued(host_ticket) = &host_events[0].message else {
            panic!("host should receive its own ticket");
        };
        assert_ne!(client_ticket.ticket_id, host_ticket.ticket_id);
        assert_eq!(client_ticket.role, RelayPeerRole::Client);
        assert_eq!(host_ticket.role, RelayPeerRole::Host);
        assert_eq!(client_ticket.max_bitrate_kbps, 4_000);
        assert!(client_ticket.allow_reliable_streams);
        let client_grant = tickets.take(&client_ticket.ticket_id, unix_now()).unwrap();
        assert!(!client_grant.send_datagrams);
        assert!(tickets.take(&client_ticket.ticket_id, unix_now()).is_none());
        assert!(
            tickets
                .take(&host_ticket.ticket_id, host_ticket.expires_at_unix)
                .is_none()
        );
    }
}
