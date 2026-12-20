mod transport;

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, ensure};
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::{
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{Mutex as AsyncMutex, Semaphore, mpsc, oneshot},
    task::JoinSet,
    time::{Instant, interval, timeout},
};

use crate::{
    identity::Identity,
    relay::valid_uuid,
    storage::valid_peer_id,
    wire::{
        AddrMangle, FetchLocalAddr, OnlineResponse, Packet, PunchHole, PunchHoleResponse,
        PunchResult, RegisterPeerResponse, RegisterPk, RegisterPkResponse, RelayIdentity,
        RelayResponse, TestNatResponse,
    },
};
use transport::Transport;

const ONLINE_TTL: Duration = Duration::from_secs(45);
const HEARTBEAT_TTL: Duration = Duration::from_secs(30);
const KEEP_ALIVE: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 1024;
const MAX_PEERS: usize = 100_000;
const MAX_DATAGRAM: usize = 2048;

#[derive(Clone)]
enum Delivery {
    Udp,
    Tcp(mpsc::Sender<Packet>),
}

#[derive(Clone)]
struct Peer {
    address: SocketAddr,
    pk: Vec<u8>,
    seen: Instant,
    delivery: Delivery,
}

impl Peer {
    fn online(&self) -> bool {
        self.seen.elapsed() < ONLINE_TTL
            && match &self.delivery {
                Delivery::Udp => true,
                Delivery::Tcp(sender) => !sender.is_closed(),
            }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnlineKind {
    Rendezvous,
    Heartbeat,
    #[default]
    Offline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerPresence {
    pub kind: OnlineKind,
    pub ip: Option<IpAddr>,
    pub transport: Option<&'static str>,
}

#[derive(Default)]
pub struct Peers {
    live: Mutex<HashMap<String, Peer>>,
    heartbeats: Mutex<HashMap<String, Instant>>,
    pub(crate) writes: AsyncMutex<()>,
}

impl Peers {
    pub fn heartbeat(&self, id: &str) {
        let mut heartbeats = self.heartbeats.lock().expect("heartbeat lock poisoned");
        heartbeats.retain(|_, seen| seen.elapsed() < HEARTBEAT_TTL);
        heartbeats.insert(id.to_owned(), Instant::now());
    }

    pub fn is_live(&self, id: &str) -> bool {
        let mut live = self.live.lock().expect("peer lock poisoned");
        live.retain(|_, peer| peer.online());
        live.contains_key(id)
    }

    pub fn live_ids(&self) -> HashSet<String> {
        let mut live = self.live.lock().expect("peer lock poisoned");
        live.retain(|_, peer| peer.online());
        live.keys().cloned().collect()
    }

    pub fn presence(&self) -> HashMap<String, PeerPresence> {
        let mut result = HashMap::new();
        {
            let mut live = self.live.lock().expect("peer lock poisoned");
            live.retain(|_, peer| peer.online());
            for (id, peer) in live.iter() {
                let transport = match peer.delivery {
                    Delivery::Tcp(_) => "tcp",
                    Delivery::Udp => "udp",
                };
                result.insert(
                    id.clone(),
                    PeerPresence {
                        kind: OnlineKind::Rendezvous,
                        ip: Some(peer.address.ip().to_canonical()),
                        transport: Some(transport),
                    },
                );
            }
        }
        {
            let mut heartbeats = self.heartbeats.lock().expect("heartbeat lock poisoned");
            heartbeats.retain(|_, seen| seen.elapsed() < HEARTBEAT_TTL);
            for id in heartbeats.keys() {
                result.entry(id.clone()).or_insert(PeerPresence {
                    kind: OnlineKind::Heartbeat,
                    ip: None,
                    transport: Some("http"),
                });
            }
        }
        result
    }

    pub fn online_ids(&self) -> HashSet<String> {
        self.presence().into_keys().collect()
    }

    pub fn online_addrs(&self) -> HashMap<String, IpAddr> {
        let mut live = self.live.lock().expect("peer lock poisoned");
        live.retain(|_, peer| peer.online());
        live.iter()
            .map(|(id, peer)| (id.clone(), peer.address.ip().to_canonical()))
            .collect()
    }

    pub fn remove(&self, id: &str) -> bool {
        let live = self
            .live
            .lock()
            .expect("peer lock poisoned")
            .remove(id)
            .is_some();
        let heartbeat = self
            .heartbeats
            .lock()
            .expect("heartbeat lock poisoned")
            .remove(id)
            .is_some();
        live || heartbeat
    }

    fn get(&self, id: &str) -> Option<Peer> {
        self.live
            .lock()
            .expect("peer lock poisoned")
            .get(id)
            .filter(|peer| peer.online())
            .cloned()
    }

    fn collect(&self) {
        self.live
            .lock()
            .expect("peer lock poisoned")
            .retain(|_, peer| peer.online());
        self.heartbeats
            .lock()
            .expect("heartbeat lock poisoned")
            .retain(|_, seen| seen.elapsed() < HEARTBEAT_TTL);
    }

    fn refresh(&self, id: &str, addr: SocketAddr, delivery: &Delivery) -> bool {
        let mut live = self.live.lock().expect("peer lock poisoned");
        let Some(peer) = live.get_mut(id) else {
            return false;
        };
        let same = match (&peer.delivery, delivery) {
            (Delivery::Udp, Delivery::Udp) => peer.address == addr,
            (Delivery::Tcp(old), Delivery::Tcp(new)) => old.same_channel(new),
            _ => false,
        };
        if same {
            peer.seen = Instant::now();
        }
        same
    }
}

pub struct Rendezvous {
    udp: UdpSocket,
    db: SqlitePool,
    identity: Arc<Identity>,
    peers: Arc<Peers>,
    relay_server: String,
    pending: Mutex<HashMap<SocketAddr, Pending>>,
}

struct Pending {
    peer_id: String,
    peer: Peer,
    is_udp: bool,
    relay_uuid: Option<String>,
    answer: oneshot::Sender<Packet>,
}

impl Rendezvous {
    pub fn new(
        udp: UdpSocket,
        db: SqlitePool,
        identity: Arc<Identity>,
        peers: Arc<Peers>,
        relay_server: String,
    ) -> Self {
        Self {
            udp,
            db,
            identity,
            peers,
            relay_server,
            pending: Mutex::new(HashMap::new()),
        }
    }

    pub async fn serve_udp(&self) -> Result<()> {
        let mut buffer = [0; MAX_DATAGRAM];
        let mut gc = interval(KEEP_ALIVE);
        loop {
            tokio::select! {
                _ = gc.tick() => self.peers.collect(),
                received = self.udp.recv_from(&mut buffer) => {
                    let (len, addr) = received?;
                    if let Some(reply) = crate::stun::binding_response(&buffer[..len], addr) {
                        if let Err(error) = self.udp.send_to(&reply, addr).await {
                            tracing::trace!(kind = ?error.kind(), "STUN response send failed");
                        }
                        continue;
                    }
                    let Ok(Some(packet)) = Packet::decode(&buffer[..len]) else { continue };
                    if let Err(error) = self.handle_udp(packet, addr).await {
                        tracing::trace!(%error, "rendezvous datagram rejected");
                    }
                }
            }
        }
    }

    pub async fn serve_tcp(self: Arc<Self>, listener: TcpListener, nat_only: bool) -> Result<()> {
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                Some(result) = tasks.join_next() => { result?; }
                accepted = listener.accept() => {
                    let (stream, addr) = accepted?;
                    let Ok(permit) = slots.clone().try_acquire_owned() else { continue };
                    let rendezvous = self.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        if let Err(error) = rendezvous.handle_tcp(stream, addr, nat_only).await {
                            tracing::trace!(%error, "rendezvous connection ended");
                        }
                    });
                }
            }
        }
    }

    async fn handle_udp(&self, packet: Packet, addr: SocketAddr) -> Result<()> {
        // UDP 只接受小响应与已存在请求的回复，避免向伪造地址放大报文。
        let reply = match packet {
            Packet::RegisterPeer(request) => {
                Some(Packet::RegisterPeerResponse(RegisterPeerResponse {
                    request_pk: !self.peers.refresh(&request.id, addr, &Delivery::Udp),
                }))
            }
            Packet::RegisterPk(request) => Some(self.register(request, addr, Delivery::Udp).await?),
            Packet::TestNatRequest(_) => Some(Packet::TestNatResponse(TestNatResponse {
                port: i32::from(addr.port()),
            })),
            Packet::PunchHoleSent(_) | Packet::LocalAddr(_) | Packet::RelayResponse(_) => {
                self.resolve(packet, addr, true);
                None
            }
            _ => None,
        };
        if let Some(reply) = reply {
            self.udp.send_to(&reply.to_wire(), addr).await?;
        }
        Ok(())
    }

    async fn handle_tcp(&self, stream: TcpStream, addr: SocketAddr, nat_only: bool) -> Result<()> {
        stream.set_nodelay(true)?;
        let mut transport = Transport::new(stream);
        let first = async {
            if nat_only {
                transport.next().await
            } else {
                transport.first(&self.identity).await
            }
        };
        let Some(bytes) = timeout(REQUEST_TIMEOUT, first).await?? else {
            return Ok(());
        };
        let Some(packet) = Packet::decode(&bytes)? else {
            return Ok(());
        };
        match packet {
            Packet::TestNatRequest(_) => {
                transport
                    .send(Packet::TestNatResponse(TestNatResponse {
                        port: i32::from(addr.port()),
                    }))
                    .await?
            }
            Packet::OnlineRequest(request) => {
                // 仅返回真正建立 rendezvous 通道的在线节点，避免误报仅 HTTP 心跳的节点。
                let online = self.peers.live_ids();
                let mut states = vec![0; request.peers.len().div_ceil(8)];
                for (index, id) in request.peers.iter().enumerate() {
                    if online.contains(id) {
                        states[index / 8] |= 0x80 >> (index % 8);
                    }
                }
                transport
                    .send(Packet::OnlineResponse(OnlineResponse { states }))
                    .await?;
            }
            Packet::HealthCheck(check) => transport.send(Packet::HealthCheck(check)).await?,
            _ if nat_only => {}
            Packet::RegisterPk(_) | Packet::RegisterPeer(_) => {
                self.maintain_peer(transport, addr, packet).await?;
            }
            Packet::PunchHoleRequest(_) | Packet::RequestRelay(_) => {
                if let Some(answer) = self.coordinate(addr, packet, &mut transport).await? {
                    transport.send(answer).await?;
                }
            }
            Packet::PunchHoleSent(_) | Packet::LocalAddr(_) | Packet::RelayResponse(_) => {
                self.resolve(packet, addr, false)
            }
            _ => {}
        }
        Ok(())
    }

    async fn register(
        &self,
        req: RegisterPk,
        address: SocketAddr,
        delivery: Delivery,
    ) -> Result<Packet> {
        if !valid_peer_id(&req.id) {
            return Ok(registration(5)); // INVALID_ID_FORMAT
        }
        if req.uuid.is_empty() || req.uuid.len() > 128 {
            return Ok(registration(2)); // UUID_MISMATCH
        }
        let _write = self.peers.writes.lock().await;
        if !req.old_id.is_empty() && req.old_id != req.id {
            return self.rename_peer(req).await;
        }
        if req.pk.len() != 32 {
            return Ok(registration(2));
        }
        {
            let live = self.peers.live.lock().expect("peer lock poisoned");
            if live.len() >= MAX_PEERS && !live.contains_key(&req.id) {
                return Ok(registration(4)); // TOO_FREQUENT
            }
        }
        let result = sqlx::query(
                "INSERT INTO rendezvous_keys(peer_id, uuid, pk)
                 SELECT ?, ?, ? WHERE NOT EXISTS (
                    SELECT 1 FROM devices WHERE peer_id = ? AND rendezvous_uuid IS NOT NULL AND rendezvous_uuid != ?
                 )
                 ON CONFLICT(peer_id) DO UPDATE SET pk = excluded.pk
                 WHERE rendezvous_keys.uuid = excluded.uuid AND rendezvous_keys.pk = excluded.pk",
        )
        .bind(&req.id)
        .bind(&req.uuid)
        .bind(&req.pk)
            .bind(&req.id)
            .bind(&req.uuid)
        .execute(&self.db)
        .await?;
        if result.rows_affected() == 0 {
            return Ok(registration(2));
        }
        self.peers.live.lock().expect("peer lock poisoned").insert(
            req.id,
            Peer {
                address,
                pk: req.pk,
                seen: Instant::now(),
                delivery,
            },
        );
        Ok(registration(0))
    }

    async fn rename_peer(&self, req: RegisterPk) -> Result<Packet> {
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let in_use: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM rendezvous_keys WHERE peer_id = ? UNION ALL SELECT 1 FROM devices WHERE peer_id = ?)"
        ).bind(&req.id).bind(&req.id).fetch_one(&mut *tx).await?;
        if in_use {
            return Ok(registration(3)); // ID_EXISTS
        }
        let changed =
            sqlx::query("UPDATE rendezvous_keys SET peer_id = ? WHERE peer_id = ? AND uuid = ?")
                .bind(&req.id)
                .bind(&req.old_id)
                .bind(&req.uuid)
                .execute(&mut *tx)
                .await?;
        if changed.rows_affected() == 0 {
            return Ok(registration(2));
        }
        sqlx::query("UPDATE devices SET peer_id = ? WHERE peer_id = ? AND rendezvous_uuid = ?")
            .bind(&req.id)
            .bind(&req.old_id)
            .bind(&req.uuid)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.peers.remove(&req.old_id);
        Ok(registration(0))
    }

    async fn maintain_peer(
        &self,
        mut transport: Transport,
        addr: SocketAddr,
        first: Packet,
    ) -> Result<()> {
        let (sender, mut outgoing) = mpsc::channel(32);
        let delivery = Delivery::Tcp(sender);
        let mut id = None;
        let mut keep_alive = interval(KEEP_ALIVE);
        let mut last = Instant::now();
        let mut message = Some(first);
        loop {
            if let Some(packet) = message.take() {
                match packet {
                    Packet::RegisterPk(req) if id.as_ref().is_none_or(|id| id == &req.id) => {
                        let proposed = req.id.clone();
                        let answer = self.register(req, addr, delivery.clone()).await?;
                        if matches!(&answer, Packet::RegisterPkResponse(response) if response.result == 0)
                        {
                            id = Some(proposed);
                        }
                        transport.send(answer).await?;
                    }
                    Packet::RegisterPeer(req) => {
                        let request_pk = !self.peers.refresh(&req.id, addr, &delivery);
                        transport
                            .send(Packet::RegisterPeerResponse(RegisterPeerResponse {
                                request_pk,
                            }))
                            .await?;
                    }
                    _ => {}
                }
            }
            tokio::select! {
                packet = outgoing.recv() => {
                    let Some(packet) = packet else { return Ok(()) };
                    transport.send(packet).await?;
                }
                frame = transport.next() => {
                    let Some(frame) = frame? else { return Ok(()) };
                    last = Instant::now();
                    if let Some(id) = &id {
                        self.peers.refresh(id, addr, &delivery);
                    }
                    message = Packet::decode(&frame)?;
                }
                _ = keep_alive.tick() => {
                    if last.elapsed() >= ONLINE_TTL { return Ok(()) }
                    transport.ping().await?;
                }
            }
        }
    }

    async fn coordinate(
        &self,
        addr: SocketAddr,
        packet: Packet,
        channel: &mut Transport,
    ) -> Result<Option<Packet>> {
        let return_addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
        let encoded = AddrMangle::encode(return_addr);
        let original = packet.clone();
        let (peer_id, outbound, is_udp, relay_uuid, failure) = match packet {
            Packet::PunchHoleRequest(req) => {
                let relay = self.relay_server.clone();
                let inspects_lan = self
                    .peers
                    .get(&req.id)
                    .is_some_and(|peer| peer.address.ip() == addr.ip());
                let is_udp = !req.force_relay && (1..=65_535).contains(&req.udp_port);
                let outbound = if inspects_lan && !req.force_relay && !is_udp {
                    Packet::FetchLocalAddr(FetchLocalAddr {
                        socket_addr: encoded.clone(),
                        relay_server: relay,
                        socket_addr_v6: req.socket_addr_v6,
                    })
                } else {
                    Packet::PunchHole(PunchHole {
                        socket_addr: encoded.clone(),
                        relay_server: relay,
                        nat_type: req.nat_type,
                        udp_port: req.udp_port,
                        upnp_port: req.upnp_port,
                        force_relay: req.force_relay,
                        socket_addr_v6: req.socket_addr_v6,
                    })
                };
                (
                    req.id,
                    outbound,
                    is_udp,
                    None,
                    Packet::PunchHoleResponse(PunchHoleResponse {
                        failure: 2,
                        ..Default::default()
                    }),
                )
            }
            Packet::RequestRelay(mut req) => {
                ensure!(valid_uuid(&req.uuid), "invalid relay UUID");
                let id = req.id.clone();
                let uuid = req.uuid.clone();
                req.socket_addr = encoded.clone();
                req.relay_server.clone_from(&self.relay_server);
                req.token.clear();
                req.licence_key.clear();
                (
                    id,
                    Packet::RequestRelay(req),
                    false,
                    Some(uuid),
                    Packet::RelayResponse(RelayResponse {
                        refuse_reason: "Peer is offline or did not answer".into(),
                        ..Default::default()
                    }),
                )
            }
            _ => unreachable!("only rendezvous requests are coordinated"),
        };
        let Some(peer) = self.peers.get(&peer_id) else {
            if let Packet::PunchHoleResponse(mut response) = failure {
                let known: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM rendezvous_keys WHERE peer_id = ?)",
                )
                .bind(peer_id)
                .fetch_one(&self.db)
                .await?;
                response.failure = if known { 2 } else { 0 };
                return Ok(Some(Packet::PunchHoleResponse(response)));
            }
            return Ok(Some(failure));
        };
        let (answer, recv) = oneshot::channel();
        {
            use std::collections::hash_map::Entry;
            let mut pending = self.pending.lock().expect("pending lock poisoned");
            let Entry::Vacant(slot) = pending.entry(return_addr) else {
                return Ok(Some(failure));
            };
            slot.insert(Pending {
                peer_id,
                peer: peer.clone(),
                is_udp,
                relay_uuid,
                answer,
            });
        }
        let _guard = PendingGuard {
            pending: &self.pending,
            key: return_addr,
        };
        let resend = async {
            let mut last = Instant::now();
            loop {
                let Some(next) = channel.next().await? else {
                    return Ok::<_, anyhow::Error>(false);
                };
                if Packet::decode(&next)? == Some(original.clone())
                    && last.elapsed() >= Duration::from_millis(100)
                {
                    if !self.deliver(&peer, outbound.clone()).await? {
                        return Ok(true);
                    }
                    last = Instant::now();
                }
            }
        };
        if !self.deliver(&peer, outbound.clone()).await? {
            return Ok(Some(failure));
        }
        tokio::select! {
            result = recv => Ok(Some(result.unwrap_or(failure))),
            () = tokio::time::sleep(REQUEST_TIMEOUT) => Ok(Some(failure)),
            result = resend => Ok(result?.then_some(failure)),
        }
    }

    async fn deliver(&self, peer: &Peer, outbound: Packet) -> Result<bool> {
        match &peer.delivery {
            Delivery::Udp => {
                let bytes = outbound.to_wire();
                if bytes.len() > MAX_DATAGRAM {
                    return Ok(false);
                }
                self.udp.send_to(&bytes, peer.address).await?;
            }
            Delivery::Tcp(sender) => {
                if sender.try_send(outbound).is_err() {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn resolve(&self, packet: Packet, addr: SocketAddr, from_udp: bool) {
        let (key, actual_id) = match &packet {
            Packet::PunchHoleSent(p) => (&p.socket_addr, Some(p.id.as_str())),
            Packet::LocalAddr(p) => (&p.socket_addr, Some(p.id.as_str())),
            Packet::RelayResponse(p) => (
                &p.socket_addr,
                match &p.identity {
                    Some(RelayIdentity::Id(id)) => Some(id.as_str()),
                    _ => None,
                },
            ),
            _ => return,
        };
        let Some(key) = AddrMangle::decode(key) else {
            return;
        };
        let mut pending = self.pending.lock().expect("pending lock poisoned");
        let Some(request) = pending.get(&key) else {
            return;
        };
        if request.peer.address.ip().to_canonical() != addr.ip().to_canonical()
            || actual_id.is_some_and(|id| id != request.peer_id)
        {
            return;
        }
        let pk = self
            .identity
            .signed_id_pk(request.peer_id.clone(), request.peer.pk.clone());
        let response = match &packet {
            Packet::PunchHoleSent(p)
                if request.relay_uuid.is_none() && request.is_udp == from_udp =>
            {
                Packet::PunchHoleResponse(PunchHoleResponse {
                    socket_addr: AddrMangle::encode(addr),
                    pk,
                    relay_server: self.relay_server.clone(),
                    result: Some(PunchResult::NatType(p.nat_type)),
                    is_udp: request.is_udp,
                    upnp_port: p.upnp_port,
                    socket_addr_v6: p.socket_addr_v6.clone(),
                    ..Default::default()
                })
            }
            Packet::LocalAddr(p)
                if request.relay_uuid.is_none()
                    && AddrMangle::decode(&p.local_addr).is_some_and(|addr| addr.port() != 0) =>
            {
                Packet::PunchHoleResponse(PunchHoleResponse {
                    socket_addr: p.local_addr.clone(),
                    pk,
                    relay_server: self.relay_server.clone(),
                    result: Some(PunchResult::IsLocal(true)),
                    socket_addr_v6: p.socket_addr_v6.clone(),
                    ..Default::default()
                })
            }
            Packet::RelayResponse(p) if request.relay_uuid.is_some() || valid_uuid(&p.uuid) => {
                let mut response = p.clone();
                if let Some(uuid) = &request.relay_uuid {
                    response.uuid.clone_from(uuid);
                }
                response.socket_addr.clear();
                response.relay_server.clone_from(&self.relay_server);
                response.identity = Some(RelayIdentity::Pk(pk));
                Packet::RelayResponse(response)
            }
            _ => return,
        };
        if let Some(request) = pending.remove(&key) {
            drop(request.answer.send(response));
        }
    }
}

struct PendingGuard<'a> {
    pending: &'a Mutex<HashMap<SocketAddr, Pending>>,
    key: SocketAddr,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.pending
            .lock()
            .expect("pending lock poisoned")
            .remove(&self.key);
    }
}

fn registration(result: i32) -> Packet {
    Packet::RegisterPkResponse(RegisterPkResponse {
        result,
        keep_alive: KEEP_ALIVE.as_secs() as i32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn distinguishes_rendezvous_live_peers_from_expiring_http_heartbeats() {
        let peers = Peers::default();
        let addr: SocketAddr = "127.0.0.1:41234".parse().unwrap();
        peers.live.lock().unwrap().insert(
            "live-peer".into(),
            Peer {
                address: addr,
                pk: vec![7; 32],
                seen: Instant::now(),
                delivery: Delivery::Udp,
            },
        );
        peers.heartbeat("hb-peer");

        let presence = peers.presence();
        assert_eq!(presence["live-peer"].kind, OnlineKind::Rendezvous);
        assert_eq!(presence["live-peer"].transport, Some("udp"));
        assert_eq!(presence["live-peer"].ip, Some(addr.ip()));
        assert_eq!(presence["hb-peer"].kind, OnlineKind::Heartbeat);
        assert_eq!(presence["hb-peer"].transport, Some("http"));
        assert_eq!(presence["hb-peer"].ip, None);

        // live_ids 仅包含真实 rendezvous 连接，不含仅 HTTP 心跳节点。
        assert!(peers.live_ids().contains("live-peer"));
        assert!(!peers.live_ids().contains("hb-peer"));

        // 超过 HEARTBEAT_TTL 后，仅 HTTP 心跳节点自动过期，rendezvous 节点仍在有效期内。
        tokio::time::advance(HEARTBEAT_TTL).await;
        let after_hb_expiry = peers.presence();
        assert!(after_hb_expiry.contains_key("live-peer"));
        assert!(!after_hb_expiry.contains_key("hb-peer"));
        assert!(peers.heartbeats.lock().unwrap().is_empty());

        // 超过 ONLINE_TTL 后，rendezvous 节点同样过期。
        tokio::time::advance(ONLINE_TTL - HEARTBEAT_TTL).await;
        assert!(peers.presence().is_empty());
        assert!(peers.live_ids().is_empty());
    }
}
