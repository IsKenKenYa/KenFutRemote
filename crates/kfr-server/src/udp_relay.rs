use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    io::ErrorKind,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::Result;
use data_encoding::HEXLOWER;
use sqlx::SqlitePool;
use tokio::{
    net::UdpSocket,
    sync::Notify,
    time::{Instant, MissedTickBehavior, interval},
};

use crate::{
    relay::SessionSnapshot,
    storage::{now, record_audit},
};

pub const MAX_DATAGRAM_BYTES: usize = 64 * 1024;

const HEADER_BYTES: usize = 24;
const MAX_SESSIONS: usize = 1_024;
const ORPHAN_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const GC_INTERVAL: Duration = Duration::from_secs(1);
const MAGIC: &[u8; 4] = b"KFRU";
const REGISTER: u8 = 0x01;
const DATA: u8 = 0x02;
const KEEPALIVE: u8 = 0x03;
const REGISTER_ACK: u8 = 0x81;
const PAIRED: u8 = 0x01;

const SESSION_ID_PREFIX: &str = "udp-";

type SessionId = [u8; 16];
type Sessions = HashMap<SessionId, Session>;

pub struct UdpRelay {
    max_mbps: Arc<AtomicU64>,
    active: AtomicUsize,
    snapshots: Mutex<Vec<SessionSnapshot>>,
    pending_disconnects: Mutex<HashSet<SessionId>>,
    disconnect_notify: Notify,
    db: Option<SqlitePool>,
}

impl UdpRelay {
    pub fn new(max_mbps: Arc<AtomicU64>) -> Self {
        Self {
            max_mbps,
            active: AtomicUsize::new(0),
            snapshots: Mutex::new(Vec::new()),
            pending_disconnects: Mutex::new(HashSet::new()),
            disconnect_notify: Notify::new(),
            db: None,
        }
    }

    pub fn with_audit_db(max_mbps: Arc<AtomicU64>, db: SqlitePool) -> Self {
        Self {
            max_mbps,
            active: AtomicUsize::new(0),
            snapshots: Mutex::new(Vec::new()),
            pending_disconnects: Mutex::new(HashSet::new()),
            disconnect_notify: Notify::new(),
            db: Some(db),
        }
    }

    pub fn active_sessions(&self) -> usize {
        self.active.load(Relaxed)
    }

    pub fn snapshot(&self) -> Vec<SessionSnapshot> {
        self.snapshots
            .lock()
            .expect("udp relay snapshot lock poisoned")
            .clone()
    }

    pub fn disconnect(&self, id: &str) -> bool {
        let Some(session_id) = parse_session_id(id) else {
            return false;
        };
        let canonical = format_session_id(&session_id);
        let removed = {
            let mut snapshots = self
                .snapshots
                .lock()
                .expect("udp relay snapshot lock poisoned");
            let before = snapshots.len();
            snapshots.retain(|item| item.id != canonical);
            let removed = snapshots.len() < before;
            if removed {
                self.active.store(snapshots.len(), Relaxed);
            }
            removed
        };
        if !removed {
            return false;
        }
        self.pending_disconnects
            .lock()
            .expect("udp relay disconnect lock poisoned")
            .insert(session_id);
        self.disconnect_notify.notify_one();
        true
    }

    pub async fn serve(self: Arc<Self>, socket: UdpSocket) -> Result<()> {
        socket.writable().await?;
        let _active = ActiveGuard {
            active: &self.active,
            snapshots: &self.snapshots,
        };
        let mut sessions = Sessions::new();
        // 多读一个字节，用于识别超长报文，防止转发截断后的内容。
        let mut buffer = vec![0; MAX_DATAGRAM_BYTES + 1];
        let mut gc = interval(GC_INTERVAL);
        gc.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                received = socket.recv_from(&mut buffer) => {
                    let (size, from) = received?;
                    self.handle(&socket, &mut sessions, &buffer[..size], from);
                }
                _ = gc.tick() => self.collect(&mut sessions),
                _ = self.disconnect_notify.notified() => self.apply_disconnects(&mut sessions),
            }
        }
    }

    fn handle(&self, socket: &UdpSocket, sessions: &mut Sessions, packet: &[u8], from: SocketAddr) {
        if packet.len() > MAX_DATAGRAM_BYTES {
            return;
        }
        if !packet.starts_with(MAGIC) {
            if let Some(reply) = crate::stun::binding_response(packet, from) {
                send(socket, &reply, from);
            }
            return;
        }
        let Some(header) = packet.first_chunk::<HEADER_BYTES>() else {
            return;
        };
        let Ok(id) = SessionId::try_from(&header[8..]) else {
            return;
        };
        if header[4] == REGISTER {
            if let Some(paired) = self.register(sessions, id, from) {
                let mut ack = *header;
                ack[4] = REGISTER_ACK;
                ack[5] = if paired { PAIRED } else { 0 };
                ack[6..8].fill(0);
                send(socket, &ack, from);
            }
            return;
        }
        if !matches!(header[4], DATA | KEEPALIVE) {
            return;
        }
        let Some(session) = sessions.get_mut(&id) else {
            return;
        };
        if !session.contains(from) {
            return;
        }
        session.last_seen = Instant::now();
        if header[4] == DATA
            && let Some(to) = session.other_peer(from)
            && session.bucket.try_consume(packet.len())
        {
            if from == session.first {
                session.tx_bytes = session.tx_bytes.saturating_add(packet.len() as u64);
            } else {
                session.rx_bytes = session.rx_bytes.saturating_add(packet.len() as u64);
            }
            send(socket, packet, to);
        }
    }

    fn register(&self, sessions: &mut Sessions, id: SessionId, from: SocketAddr) -> Option<bool> {
        let full = sessions.len() >= MAX_SESSIONS;
        let now_instant = Instant::now();
        let session = match sessions.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(_) if full => return None,
            Entry::Vacant(entry) => entry.insert(Session {
                first: from,
                second: None,
                started_at: now(),
                last_seen: now_instant,
                tx_bytes: 0,
                rx_bytes: 0,
                last_tx: 0,
                last_rx: 0,
                last_sample: now_instant,
                tx_bps: 0,
                rx_bps: 0,
                bucket: TokenBucket::new(self.max_mbps.clone()),
            }),
        };
        let mut newly_paired = None;
        if !session.contains(from) {
            if session.second.is_some() {
                return None;
            }
            session.second = Some(from);
            session.started_at = now();
            session.last_sample = now_instant;
            newly_paired = Some((session.first, from));
        }
        session.last_seen = now_instant;
        let paired = session.second.is_some();
        if let Some((first, second)) = newly_paired {
            self.publish_snapshots(sessions);
            if let Some(db) = &self.db {
                let formatted = format_session_id(&id);
                record_audit(
                    db,
                    "relay".into(),
                    "relay.udp.start",
                    format!("{formatted} ({first} -> {second})"),
                );
            }
        }
        Some(paired)
    }

    fn collect(&self, sessions: &mut Sessions) {
        let now_instant = Instant::now();
        let mut ended = Vec::new();
        sessions.retain(|id, session| {
            let paired = session.second.is_some();
            let timeout = if paired { IDLE_TIMEOUT } else { ORPHAN_TIMEOUT };
            let keep = now_instant.duration_since(session.last_seen) < timeout;
            if keep && paired {
                let millis = (now_instant
                    .duration_since(session.last_sample)
                    .as_millis() as u64)
                    .max(1);
                session.tx_bps = session
                    .tx_bytes
                    .saturating_sub(session.last_tx)
                    .saturating_mul(8_000)
                    / millis;
                session.rx_bps = session
                    .rx_bytes
                    .saturating_sub(session.last_rx)
                    .saturating_mul(8_000)
                    / millis;
                session.last_tx = session.tx_bytes;
                session.last_rx = session.rx_bytes;
                session.last_sample = now_instant;
            } else if !keep && let Some(second) = session.second {
                ended.push((*id, session.first, second));
            }
            keep
        });
        self.publish_snapshots(sessions);
        if let Some(db) = &self.db {
            for (id, first, second) in ended {
                let formatted = format_session_id(&id);
                record_audit(
                    db,
                    "relay".into(),
                    "relay.udp.end",
                    format!("{formatted} ({first} -> {second})"),
                );
            }
        }
    }

    fn apply_disconnects(&self, sessions: &mut Sessions) {
        let ids: Vec<SessionId> = self
            .pending_disconnects
            .lock()
            .expect("udp relay disconnect lock poisoned")
            .drain()
            .collect();
        if ids.is_empty() {
            return;
        }
        let mut ended = Vec::new();
        for id in ids {
            if let Some(session) = sessions.remove(&id)
                && let Some(second) = session.second
            {
                ended.push((id, session.first, second));
            }
        }
        self.publish_snapshots(sessions);
        if let Some(db) = &self.db {
            for (id, first, second) in ended {
                let formatted = format_session_id(&id);
                record_audit(
                    db,
                    "relay".into(),
                    "relay.udp.end",
                    format!("{formatted} ({first} -> {second})"),
                );
            }
        }
    }

    fn publish_snapshots(&self, sessions: &Sessions) {
        let list: Vec<SessionSnapshot> = sessions
            .iter()
            .filter_map(|(id, session)| {
                let second = session.second?;
                Some(SessionSnapshot {
                    id: format_session_id(id),
                    peer_ids: [session.first.to_string(), second.to_string()],
                    started_at: session.started_at,
                    tx_bytes: session.tx_bytes,
                    rx_bytes: session.rx_bytes,
                    tx_bps: session.tx_bps,
                    rx_bps: session.rx_bps,
                })
            })
            .collect();
        self.active.store(list.len(), Relaxed);
        *self
            .snapshots
            .lock()
            .expect("udp relay snapshot lock poisoned") = list;
    }
}

fn format_session_id(id: &SessionId) -> String {
    format!("{SESSION_ID_PREFIX}{}", HEXLOWER.encode(id))
}

fn parse_session_id(id: &str) -> Option<SessionId> {
    let hex = id.strip_prefix(SESSION_ID_PREFIX).unwrap_or(id);
    if hex.len() != 32 {
        return None;
    }
    let decoded = HEXLOWER.decode(hex.as_bytes()).ok()?;
    SessionId::try_from(decoded.as_slice()).ok()
}

struct ActiveGuard<'a> {
    active: &'a AtomicUsize,
    snapshots: &'a Mutex<Vec<SessionSnapshot>>,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.active.store(0, Relaxed);
        self.snapshots
            .lock()
            .expect("udp relay snapshot lock poisoned")
            .clear();
    }
}

struct Session {
    first: SocketAddr,
    second: Option<SocketAddr>,
    started_at: i64,
    last_seen: Instant,
    tx_bytes: u64,
    rx_bytes: u64,
    last_tx: u64,
    last_rx: u64,
    last_sample: Instant,
    tx_bps: u64,
    rx_bps: u64,
    bucket: TokenBucket,
}

impl Session {
    fn contains(&self, from: SocketAddr) -> bool {
        self.first == from || self.second == Some(from)
    }

    fn other_peer(&self, from: SocketAddr) -> Option<SocketAddr> {
        self.second.map(|second| {
            if self.first == from {
                second
            } else {
                self.first
            }
        })
    }
}

struct TokenBucket {
    clock: Instant,
    available_at_ns: AtomicI64,
    max_mbps: Arc<AtomicU64>,
}

impl TokenBucket {
    fn new(max_mbps: Arc<AtomicU64>) -> Self {
        Self {
            clock: Instant::now(),
            available_at_ns: AtomicI64::new(0),
            max_mbps,
        }
    }

    fn try_consume(&self, bytes: usize) -> bool {
        const SECOND_NS: i64 = 1_000_000_000;
        let mbps = self
            .max_mbps
            .load(Relaxed)
            .min(crate::storage::MAX_RELAY_MBPS);
        let bytes_per_sec = (mbps as i64) * 125_000;
        if bytes_per_sec == 0 {
            return false;
        }
        let elapsed = self.clock.elapsed().as_nanos().min(i64::MAX as u128) as i64;
        let cost = ((bytes as i64) * SECOND_NS + bytes_per_sec - 1) / bytes_per_sec;
        // 用纳秒记下已使用的额度，最多允许一秒流量集中发送。
        let mut available_at = self.available_at_ns.load(Relaxed);
        loop {
            let next = available_at.max(elapsed).saturating_add(cost);
            if next - elapsed > SECOND_NS {
                return false;
            }
            match self
                .available_at_ns
                .compare_exchange_weak(available_at, next, Relaxed, Relaxed)
            {
                Ok(_) => return true,
                Err(actual) => available_at = actual,
            }
        }
    }
}

fn send(socket: &UdpSocket, packet: &[u8], to: SocketAddr) {
    // UDP 发送缓冲区满时丢弃该包，继续处理其他会话。
    match socket.try_send_to(packet, to) {
        Ok(size) if size == packet.len() => {}
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        Ok(_) => tracing::trace!("UDP relay incomplete datagram"),
        Err(error) => tracing::trace!(kind = ?error.kind(), "UDP relay send failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn accepts_datagram_at_limit_and_drops_oversized_slice() {
        let relay = UdpRelay::new(Arc::new(AtomicU64::new(1)));
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let from = peer.local_addr().unwrap();
        let mut sessions = Sessions::new();
        socket.writable().await.unwrap();

        // 常规 UDP 报文小于 64 KiB，此处直接验证报文处理的长度边界。
        let mut packet = vec![0; MAX_DATAGRAM_BYTES + 1];
        packet[..4].copy_from_slice(MAGIC);
        packet[4] = REGISTER;
        packet[8..HEADER_BYTES].fill(1);
        relay.handle(&socket, &mut sessions, &packet, from);

        packet[8..HEADER_BYTES].fill(2);
        relay.handle(&socket, &mut sessions, &packet[..MAX_DATAGRAM_BYTES], from);
        let mut ack = [0; HEADER_BYTES];
        let (size, _) = tokio::time::timeout(Duration::from_secs(1), peer.recv_from(&mut ack))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(size, HEADER_BYTES);
        assert_eq!(ack[4], REGISTER_ACK);
        assert_eq!(ack[8..], [2; 16]);
    }

    #[tokio::test(start_paused = true)]
    async fn session_bucket_drops_excess_and_reads_live_rate() {
        let limit = Arc::new(AtomicU64::new(1));
        let bucket = TokenBucket::new(limit.clone());
        assert!(bucket.try_consume(64_000));
        assert!(!bucket.try_consume(64_000));
        tokio::time::advance(Duration::from_millis(24)).await;
        assert!(bucket.try_consume(64_000));
        assert!(!bucket.try_consume(64_000));
        limit.store(200, Relaxed);
        tokio::time::advance(Duration::from_millis(3)).await;
        assert!(bucket.try_consume(64_000));
        assert!(!bucket.try_consume(64_000));
    }

    #[tokio::test(start_paused = true)]
    async fn expires_orphans_then_idle_pairs() {
        let relay = UdpRelay::new(Arc::new(AtomicU64::new(1)));
        let mut sessions = Sessions::new();
        let a = "127.0.0.1:1".parse().unwrap();
        let b = "127.0.0.1:2".parse().unwrap();
        assert_eq!(relay.register(&mut sessions, [0; 16], a), Some(false));
        assert_eq!(relay.register(&mut sessions, [1; 16], a), Some(false));
        assert_eq!(relay.register(&mut sessions, [1; 16], b), Some(true));
        tokio::time::advance(Duration::from_secs(15)).await;
        relay.collect(&mut sessions);
        assert_eq!(relay.register(&mut sessions, [0; 16], b), Some(false));
        assert_eq!(relay.active_sessions(), 1);
        tokio::time::advance(Duration::from_secs(15)).await;
        relay.collect(&mut sessions);
        assert_eq!(relay.active_sessions(), 0);
        assert_eq!(relay.register(&mut sessions, [1; 16], b), Some(false));
    }

    #[test]
    fn a_full_registry_still_pairs_existing_sessions() {
        let relay = UdpRelay::new(Arc::new(AtomicU64::new(1)));
        let mut sessions = Sessions::new();
        let a = "127.0.0.1:1".parse().unwrap();
        let b = "127.0.0.1:2".parse().unwrap();
        for number in 0..1_024_u128 {
            assert_eq!(
                relay.register(&mut sessions, number.to_be_bytes(), a),
                Some(false)
            );
        }
        assert_eq!(
            relay.register(&mut sessions, 1_024_u128.to_be_bytes(), a),
            None
        );
        assert_eq!(relay.register(&mut sessions, [0; 16], b), Some(true));
        assert_eq!(relay.active_sessions(), 1);
    }
}
