// SPDX-License-Identifier: AGPL-3.0-only
// Relay rate-limiting, idle/orphan session GC, and live telemetry registry
// adapted from RustDesk Server (`hbbr` `src/relay_server.rs`, AGPL-3.0).

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::unix_now;

/// 默认单会话空闲超时：30 秒无任何流或数据报活动自动回收。
pub const DEFAULT_RELAY_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// 默认半开/孤儿等待配对超时：15 秒内对端未接入自动释放槽位。
pub const DEFAULT_ORPHAN_WAIT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelayConfig {
    /// 单会话带宽上限（kbps）；0 表示不额外限制（仍受票据 `max_bitrate_kbps` 约束）。
    pub max_kbps_per_session: u64,
    /// 会话双向均无任何数据活动时的空闲回收阈值。
    pub idle_timeout: Duration,
    /// 单端已接入等待对端配对的最长等待时间。
    pub orphan_wait_timeout: Duration,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            max_kbps_per_session: 0,
            idle_timeout: DEFAULT_RELAY_IDLE_TIMEOUT,
            orphan_wait_timeout: DEFAULT_ORPHAN_WAIT_TIMEOUT,
        }
    }
}

/// 双向流和数据报共用的令牌桶。
#[derive(Debug)]
pub struct TokenBucket {
    bytes_per_sec: f64,
    burst_secs: f64,
    created: Instant,
    // 储存虚拟消费时间的 f64 位表示。当前时间减去该值就是按秒计的余额，
    // 一次 CAS 同时更新余额和补充令牌的时间基准，保留小于一字节的额度。
    consumed_until: AtomicI64,
}

impl TokenBucket {
    /// 根据 kbps 上限构造令牌桶；若 `max_kbps == 0` 返回 `None`（不限速）。
    pub fn from_kbps(max_kbps: u64) -> Option<Self> {
        if max_kbps == 0 {
            return None;
        }
        let bytes_per_sec = max_kbps as f64 * 125.0;
        let burst_secs = (16_384.0 / bytes_per_sec).max(0.25);
        Some(Self {
            bytes_per_sec,
            burst_secs,
            created: Instant::now(),
            consumed_until: AtomicI64::new((-burst_secs).to_bits() as i64),
        })
    }

    /// 数据报热路径非阻塞消费：余额足够返回 true，超额直接丢弃避免阻塞 DATAGRAM。
    pub fn try_consume(&self, bytes: usize) -> bool {
        self.consume(bytes, 0.0).is_some()
    }

    /// 可靠流限速消费：若令牌不足返回需要平滑等待的时长，并将透支债务限制在最多 1 秒配额内。
    pub fn consume_or_delay(&self, bytes: usize) -> Duration {
        Duration::from_secs_f64(self.consume(bytes, 1.0).unwrap_or_default())
    }

    pub(super) fn max_stream_chunk(&self) -> usize {
        self.bytes_per_sec as usize
    }

    fn consume(&self, bytes: usize, max_debt_secs: f64) -> Option<f64> {
        let cost_secs = bytes as f64 / self.bytes_per_sec;
        if max_debt_secs == 0.0 && cost_secs > self.burst_secs {
            return None;
        }
        let mut previous = self.consumed_until.load(Ordering::Relaxed);
        loop {
            let now = self.created.elapsed().as_secs_f64();
            let consumed = f64::from_bits(previous as u64);
            let base = consumed.max(now - self.burst_secs);
            let deficit = cost_secs + (base - now);
            if max_debt_secs == 0.0 && deficit > 0.0 {
                return None;
            }
            let next = (base + cost_secs).min(now + max_debt_secs);
            match self.consumed_until.compare_exchange_weak(
                previous,
                next.to_bits() as i64,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(deficit.clamp(0.0, max_debt_secs)),
                Err(actual) => previous = actual,
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RelayNodeDescriptor {
    pub node_id: String,
    pub relay_addr: String,
    pub relay_spki_pin_hex: String,
    pub region: String,
    pub healthy: bool,
    pub active_sessions: u64,
    pub max_sessions: u64,
    pub latency_hint_ms: u32,
}

impl RelayNodeDescriptor {
    /// 按健康状态、负载比例与延迟提示对候选节点排序，客户端优先直选首项。
    pub fn sort_candidates(nodes: &mut [Self]) {
        nodes.sort_by(|a, b| {
            b.healthy
                .cmp(&a.healthy)
                .then_with(|| a.latency_hint_ms.cmp(&b.latency_hint_ms))
                .then_with(|| a.active_sessions.cmp(&b.active_sessions))
                .then_with(|| a.node_id.cmp(&b.node_id))
        });
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ActiveRelaySnapshot {
    pub session_tag: u64,
    pub session_tag_str: String,
    pub session_id: String,
    pub host_device_id: String,
    pub client_device_id: String,
    pub started_at_unix: i64,
    pub last_activity_unix: i64,
    pub bytes_forwarded: u64,
    pub max_kbps: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct RelayMetricsSnapshot {
    pub active_sessions: Vec<ActiveRelaySnapshot>,
    pub waiting_peers: usize,
    pub total_bytes_forwarded: u64,
    pub total_sessions_served: u64,
    pub idle_reclaimed_count: u64,
    pub kicked_count: u64,
}

struct ActiveSessionEntry {
    session_tag: u64,
    session_id: String,
    host_device_id: String,
    client_device_id: String,
    started_at_unix: i64,
    last_activity_unix: Arc<AtomicU64>,
    bytes_forwarded: Arc<AtomicU64>,
    max_kbps: u64,
    kick_tx: watch::Sender<bool>,
}

/// 进程内中转会话注册表，供 `relay`、健康度接口与 `/admin` 面板共享。
#[derive(Clone, Default)]
pub struct RelayRegistry {
    inner: Arc<RelayRegistryInner>,
}

#[derive(Default)]
struct RelayRegistryInner {
    sessions: Mutex<HashMap<u64, ActiveSessionEntry>>,
    waiting_peers: AtomicU64,
    total_bytes_forwarded: AtomicU64,
    total_sessions_served: AtomicU64,
    idle_reclaimed_count: AtomicU64,
    kicked_count: AtomicU64,
}

pub struct ActiveSessionGuard {
    registry: RelayRegistry,
    session_tag: u64,
    bytes_forwarded: Arc<AtomicU64>,
    last_activity_unix: Arc<AtomicU64>,
    kick_rx: watch::Receiver<bool>,
}

impl ActiveSessionGuard {
    pub fn record_bytes(&self, n: usize) {
        let n = n as u64;
        self.bytes_forwarded.fetch_add(n, Ordering::Relaxed);
        self.registry
            .inner
            .total_bytes_forwarded
            .fetch_add(n, Ordering::Relaxed);
        self.last_activity_unix
            .store(unix_now().max(0) as u64, Ordering::Relaxed);
    }

    pub fn touch_activity(&self) {
        self.last_activity_unix
            .store(unix_now().max(0) as u64, Ordering::Relaxed);
    }

    pub fn last_activity_unix(&self) -> i64 {
        self.last_activity_unix.load(Ordering::Relaxed) as i64
    }

    pub fn kick_receiver(&self) -> watch::Receiver<bool> {
        self.kick_rx.clone()
    }

    pub fn mark_idle_reclaimed(&self) {
        self.registry
            .inner
            .idle_reclaimed_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for ActiveSessionGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.registry.inner.sessions.lock() {
            map.remove(&self.session_tag);
        }
    }
}

impl RelayRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_waiting_peers(&self, count: usize) {
        self.inner
            .waiting_peers
            .store(count as u64, Ordering::Relaxed);
    }

    pub fn register_session(
        &self,
        session_tag: u64,
        session_id: String,
        host_device_id: String,
        client_device_id: String,
        max_kbps: u64,
    ) -> ActiveSessionGuard {
        let now = unix_now();
        let bytes_forwarded = Arc::new(AtomicU64::new(0));
        let last_activity_unix = Arc::new(AtomicU64::new(now.max(0) as u64));
        let (kick_tx, kick_rx) = watch::channel(false);

        if let Ok(mut map) = self.inner.sessions.lock() {
            map.insert(
                session_tag,
                ActiveSessionEntry {
                    session_tag,
                    session_id,
                    host_device_id,
                    client_device_id,
                    started_at_unix: now,
                    last_activity_unix: last_activity_unix.clone(),
                    bytes_forwarded: bytes_forwarded.clone(),
                    max_kbps,
                    kick_tx,
                },
            );
        }
        self.inner
            .total_sessions_served
            .fetch_add(1, Ordering::Relaxed);

        ActiveSessionGuard {
            registry: self.clone(),
            session_tag,
            bytes_forwarded,
            last_activity_unix,
            kick_rx,
        }
    }

    /// 管理员一键踢出指定活跃中转会话。
    pub fn kick_session(&self, session_tag: u64) -> bool {
        let sender = self
            .inner
            .sessions
            .lock()
            .ok()
            .and_then(|map| map.get(&session_tag).map(|entry| entry.kick_tx.clone()));
        if let Some(tx) = sender {
            let _ = tx.send(true);
            self.inner.kicked_count.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    /// 踢出指定设备（作为 host 或 client）关联的全部活跃中转会话（例如设备被吊销时调用）。
    pub fn kick_device_sessions(&self, device_id: &str) -> usize {
        let senders: Vec<watch::Sender<bool>> = self
            .inner
            .sessions
            .lock()
            .ok()
            .map(|map| {
                map.values()
                    .filter(|e| e.host_device_id == device_id || e.client_device_id == device_id)
                    .map(|e| e.kick_tx.clone())
                    .collect()
            })
            .unwrap_or_default();
        let count = senders.len();
        for tx in senders {
            let _ = tx.send(true);
        }
        if count > 0 {
            self.inner
                .kicked_count
                .fetch_add(count as u64, Ordering::Relaxed);
        }
        count
    }

    pub fn active_session_count(&self) -> u64 {
        self.inner
            .sessions
            .lock()
            .map(|m| m.len() as u64)
            .unwrap_or(0)
    }

    pub fn snapshot(&self) -> RelayMetricsSnapshot {
        let mut active_sessions = self
            .inner
            .sessions
            .lock()
            .map(|map| {
                map.values()
                    .map(|e| ActiveRelaySnapshot {
                        session_tag: e.session_tag,
                        session_tag_str: e.session_tag.to_string(),
                        session_id: e.session_id.clone(),
                        host_device_id: e.host_device_id.clone(),
                        client_device_id: e.client_device_id.clone(),
                        started_at_unix: e.started_at_unix,
                        last_activity_unix: e.last_activity_unix.load(Ordering::Relaxed) as i64,
                        bytes_forwarded: e.bytes_forwarded.load(Ordering::Relaxed),
                        max_kbps: e.max_kbps,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        active_sessions.sort_by_key(|s| s.started_at_unix);

        RelayMetricsSnapshot {
            active_sessions,
            waiting_peers: self.inner.waiting_peers.load(Ordering::Relaxed) as usize,
            total_bytes_forwarded: self.inner.total_bytes_forwarded.load(Ordering::Relaxed),
            total_sessions_served: self.inner.total_sessions_served.load(Ordering::Relaxed),
            idle_reclaimed_count: self.inner.idle_reclaimed_count.load(Ordering::Relaxed),
            kicked_count: self.inner.kicked_count.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_bucket_enforces_rate_limit_and_drops_burst_datagrams() {
        assert!(TokenBucket::from_kbps(0).is_none());
        let bucket = TokenBucket::from_kbps(64).expect("64 kbps bucket");
        // 64 kbps = 8000 B/s，突发容量为 16,384 B。
        assert!(bucket.try_consume(12_000));
        assert!(!bucket.try_consume(10_000));
        let delay = bucket.consume_or_delay(8_000);
        assert!(delay > Duration::ZERO);
        // 超大突发写入不得导致无限负债，债务封顶为 1 秒配额。
        let huge_delay = bucket.consume_or_delay(1_000_000);
        assert_eq!(huge_delay, Duration::from_secs(1));
        assert!(!bucket.try_consume(1));
    }

    #[test]
    fn concurrent_consumers_share_one_burst() {
        let bucket = TokenBucket::from_kbps(1).unwrap();
        let start = std::sync::Barrier::new(8);
        let admitted = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        bucket.try_consume(4_096)
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| usize::from(worker.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(admitted, 4);
    }

    #[test]
    fn bucket_refills_and_caps_the_burst() {
        let bucket = TokenBucket::from_kbps(8_000).unwrap();
        assert!(!bucket.try_consume(250_001));
        assert!(bucket.try_consume(250_000));
        std::thread::sleep(Duration::from_millis(20));
        assert!(bucket.try_consume(20_000));
        assert!(!bucket.try_consume(250_001));
    }

    #[test]
    fn relay_nodes_sort_healthy_lowest_latency_first() {
        let mut nodes = vec![
            RelayNodeDescriptor {
                node_id: "unhealthy-fast".into(),
                relay_addr: "10.0.0.1:4433".into(),
                relay_spki_pin_hex: "aa".repeat(32),
                region: "us".into(),
                healthy: false,
                active_sessions: 0,
                max_sessions: 100,
                latency_hint_ms: 5,
            },
            RelayNodeDescriptor {
                node_id: "healthy-slow".into(),
                relay_addr: "10.0.0.2:4433".into(),
                relay_spki_pin_hex: "bb".repeat(32),
                region: "eu".into(),
                healthy: true,
                active_sessions: 2,
                max_sessions: 100,
                latency_hint_ms: 80,
            },
            RelayNodeDescriptor {
                node_id: "healthy-fast".into(),
                relay_addr: "10.0.0.3:4433".into(),
                relay_spki_pin_hex: "cc".repeat(32),
                region: "ap".into(),
                healthy: true,
                active_sessions: 10,
                max_sessions: 100,
                latency_hint_ms: 15,
            },
        ];
        RelayNodeDescriptor::sort_candidates(&mut nodes);
        assert_eq!(nodes[0].node_id, "healthy-fast");
        assert_eq!(nodes[1].node_id, "healthy-slow");
        assert_eq!(nodes[2].node_id, "unhealthy-fast");
    }

    #[test]
    fn registry_tracks_bytes_and_kicks_by_session_or_device() {
        let registry = RelayRegistry::new();
        let guard = registry.register_session(42, "sess-1".into(), "dev-host".into(), "dev-cli".into(), 20_000);
        let kick_rx = guard.kick_receiver();
        guard.record_bytes(4096);

        let snap = registry.snapshot();
        assert_eq!(snap.active_sessions.len(), 1);
        assert_eq!(snap.active_sessions[0].bytes_forwarded, 4096);
        assert_eq!(snap.total_bytes_forwarded, 4096);
        assert!(!*kick_rx.borrow());

        assert_eq!(registry.kick_device_sessions("dev-cli"), 1);
        assert!(*kick_rx.borrow());
        drop(guard);
        assert_eq!(registry.active_session_count(), 0);
    }
}
