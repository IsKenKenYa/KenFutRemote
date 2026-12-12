use std::{
    collections::{HashMap, hash_map::Entry},
    io::ErrorKind,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::Result;
use tokio::{
    net::UdpSocket,
    time::{Instant, MissedTickBehavior, interval},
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

type SessionId = [u8; 16];
type Sessions = HashMap<SessionId, Session>;

pub struct UdpRelay {
    max_mbps: Arc<AtomicU64>,
    active: AtomicUsize,
}

impl UdpRelay {
    pub fn new(max_mbps: Arc<AtomicU64>) -> Self {
        Self {
            max_mbps,
            active: AtomicUsize::new(0),
        }
    }

    pub fn active_sessions(&self) -> usize {
        self.active.load(Relaxed)
    }

    pub async fn serve(self: Arc<Self>, socket: UdpSocket) -> Result<()> {
        socket.writable().await?;
        let _active = ActiveCount(&self.active);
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
            send(socket, packet, to);
        }
    }

    fn register(&self, sessions: &mut Sessions, id: SessionId, from: SocketAddr) -> Option<bool> {
        let full = sessions.len() >= MAX_SESSIONS;
        let session = match sessions.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(_) if full => return None,
            Entry::Vacant(entry) => entry.insert(Session {
                first: from,
                second: None,
                last_seen: Instant::now(),
                bucket: TokenBucket::new(self.max_mbps.clone()),
            }),
        };
        if !session.contains(from) {
            if session.second.is_some() {
                return None;
            }
            session.second = Some(from);
            self.active.fetch_add(1, Relaxed);
        }
        session.last_seen = Instant::now();
        Some(session.second.is_some())
    }

    fn collect(&self, sessions: &mut Sessions) {
        let now = Instant::now();
        let mut active = 0;
        sessions.retain(|_, session| {
            let paired = session.second.is_some();
            let timeout = if paired { IDLE_TIMEOUT } else { ORPHAN_TIMEOUT };
            let keep = now.duration_since(session.last_seen) < timeout;
            active += usize::from(keep && paired);
            keep
        });
        self.active.store(active, Relaxed);
    }
}

struct ActiveCount<'a>(&'a AtomicUsize);

impl Drop for ActiveCount<'_> {
    fn drop(&mut self) {
        self.0.store(0, Relaxed);
    }
}

struct Session {
    first: SocketAddr,
    second: Option<SocketAddr>,
    last_seen: Instant,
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
