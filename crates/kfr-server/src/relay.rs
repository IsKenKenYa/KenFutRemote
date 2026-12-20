use std::{
    collections::HashMap,
    io,
    net::IpAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use bytes::BytesMut;
use futures_util::StreamExt;
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{Instant, interval, sleep, timeout},
};
use tokio_util::{codec::Framed, sync::CancellationToken};

use crate::{
    storage::{now, record_audit},
    wire::{BytesCodec, MAX_CONTROL_FRAME, Packet},
};

const BUFFER_SIZE: usize = 64 * 1024;
const ORPHAN_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HANDSHAKES: usize = 256;
const MAX_ORPHANS: usize = 1024;
const MAX_ACTIVE: usize = 1024;
const MAX_ORPHANS_PER_IP: usize = 32;
const MAX_ACTIVE_PER_IP: usize = 128;

type Registry = HashMap<String, Slot>;

pub struct Relay {
    slots: Mutex<Registry>,
    pub max_mbps: Arc<AtomicU64>,
    clock: Instant,
    db: Option<SqlitePool>,
}

enum Slot {
    Waiting(Endpoint, Instant),
    Active(Arc<Session>),
}

struct Endpoint {
    stream: TcpStream,
    buffered: BytesMut,
    peer_id: String,
    ip: IpAddr,
}

struct Session {
    cancel: CancellationToken,
    peer_ids: [String; 2],
    ips: [IpAddr; 2],
    started_at: i64,
    activity_ms: AtomicU64,
    tx_bytes: AtomicU64,
    rx_bytes: AtomicU64,
    rates: Mutex<Sample>,
}

struct Sample {
    at: Instant,
    tx: u64,
    rx: u64,
    tx_bps: u64,
    rx_bps: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionSnapshot {
    pub id: String,
    pub peer_ids: [String; 2],
    pub started_at: i64,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    pub tx_bps: u64,
    pub rx_bps: u64,
}

impl Relay {
    pub fn new(max_mbps: u64) -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            max_mbps: Arc::new(AtomicU64::new(max_mbps)),
            clock: Instant::now(),
            db: None,
        }
    }

    pub fn with_audit_db(max_mbps: u64, db: SqlitePool) -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            max_mbps: Arc::new(AtomicU64::new(max_mbps)),
            clock: Instant::now(),
            db: Some(db),
        }
    }

    pub async fn serve(self: Arc<Self>, listener: TcpListener) -> Result<()> {
        let slots = Arc::new(Semaphore::new(MAX_HANDSHAKES));
        let mut gc = interval(Duration::from_secs(1));
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = gc.tick() => self.collect(),
                Some(result) = tasks.join_next() => { result?; }
                connection = listener.accept() => {
                    let (stream, _) = connection?;
                    let Ok(permit) = slots.clone().try_acquire_owned() else { continue };
                    let relay = self.clone();
                    tasks.spawn(async move {
                        if let Err(error) = relay.accept(stream, permit).await {
                            tracing::trace!(%error, "relay connection ended");
                        }
                    });
                }
            }
        }
    }

    pub fn snapshot(&self) -> Vec<SessionSnapshot> {
        self.slots
            .lock()
            .expect("relay registry lock poisoned")
            .iter()
            .filter_map(|(id, slot)| {
                let Slot::Active(session) = slot else {
                    return None;
                };
                if session.cancel.is_cancelled() {
                    return None;
                }
                let sample = session.rates.lock().expect("relay sample lock poisoned");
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
        let mut slots = self.slots.lock().expect("relay registry lock poisoned");
        match slots.get(id) {
            Some(Slot::Active(session)) if !session.cancel.is_cancelled() => {
                session.cancel.cancel();
                true
            }
            Some(Slot::Waiting(..)) => {
                slots.remove(id);
                true
            }
            _ => false,
        }
    }

    pub fn disconnect_peer(&self, peer_id: &str) {
        self.slots
            .lock()
            .expect("relay registry lock poisoned")
            .retain(|_, slot| match slot {
                Slot::Waiting(endpoint, _) => endpoint.peer_id != peer_id,
                Slot::Active(session) => {
                    if session.peer_ids.iter().any(|id| id == peer_id) {
                        session.cancel.cancel();
                    }
                    true
                }
            });
    }

    async fn accept(
        &self,
        stream: TcpStream,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<()> {
        stream.set_nodelay(true)?;
        let ip = stream.peer_addr()?.ip().to_canonical();
        let mut framed = Framed::new(stream, BytesCodec(MAX_CONTROL_FRAME));
        let packet = timeout(HANDSHAKE_TIMEOUT, framed.next())
            .await?
            .context("missing relay request")??;
        drop(permit);
        let Some(Packet::RequestRelay(request)) = Packet::decode(&packet)? else {
            anyhow::bail!("expected relay request");
        };
        ensure!(valid_uuid(&request.uuid), "invalid relay UUID");
        ensure!(
            request.id.is_empty() || crate::storage::valid_peer_id(&request.id),
            "invalid peer ID"
        );
        let parts = framed.into_parts();
        let endpoint = Endpoint {
            stream: parts.io,
            buffered: parts.read_buf,
            peer_id: request.id,
            ip,
        };
        let Some((first, second, session)) = self.pair(&request.uuid, endpoint)? else {
            return Ok(());
        };
        let audit_target = session_audit_target(&request.uuid, &session.peer_ids);
        if let Some(db) = &self.db {
            record_audit(db, "relay".into(), "relay.tcp.start", audit_target.clone());
        }
        let guard = ActiveGuard {
            relay: self,
            id: request.uuid,
            audit_target,
        };
        let bucket = TokenBucket::new(self.max_mbps.clone());
        let (first_read, first_write) = first.stream.into_split();
        let (second_read, second_write) = second.stream.into_split();
        let tx = Pipe {
            relay: self,
            session: &session,
            bucket: &bucket,
            bytes: &session.tx_bytes,
        };
        let rx = Pipe {
            bytes: &session.rx_bytes,
            ..tx
        };
        tokio::select! {
            _ = session.cancel.cancelled() => {}
            result = async {
                tokio::try_join!(
                    tx.copy(first_read, second_write, first.buffered),
                    rx.copy(second_read, first_write, second.buffered),
                )
            } => { result?; }
        }
        drop(guard);
        Ok(())
    }

    fn pair(
        &self,
        id: &str,
        endpoint: Endpoint,
    ) -> Result<Option<(Endpoint, Endpoint, Arc<Session>)>> {
        let mut slots = self.slots.lock().expect("relay registry lock poisoned");
        if let Some(Slot::Waiting(first, since)) = slots.get(id) {
            if since.elapsed() < ORPHAN_TIMEOUT {
                let mut active = 0;
                let mut first_ip = 0;
                let mut second_ip = 0;
                for session in slots.values().filter_map(|slot| match slot {
                    Slot::Active(session) => Some(session),
                    _ => None,
                }) {
                    active += 1;
                    first_ip += usize::from(session.ips.contains(&first.ip));
                    second_ip += usize::from(session.ips.contains(&endpoint.ip));
                }
                ensure!(
                    active < MAX_ACTIVE
                        && first_ip < MAX_ACTIVE_PER_IP
                        && second_ip < MAX_ACTIVE_PER_IP,
                    "relay session limit reached"
                );
                let Some(Slot::Waiting(first, _)) = slots.remove(id) else {
                    return Ok(None);
                };
                let session = Arc::new(Session {
                    cancel: CancellationToken::new(),
                    peer_ids: [first.peer_id.clone(), endpoint.peer_id.clone()],
                    ips: [first.ip, endpoint.ip],
                    started_at: now(),
                    activity_ms: AtomicU64::new(self.elapsed_ms()),
                    tx_bytes: AtomicU64::new(0),
                    rx_bytes: AtomicU64::new(0),
                    rates: Mutex::new(Sample {
                        at: Instant::now(),
                        tx: 0,
                        rx: 0,
                        tx_bps: 0,
                        rx_bps: 0,
                    }),
                });
                slots.insert(id.to_owned(), Slot::Active(session.clone()));
                return Ok(Some((first, endpoint, session)));
            }
            slots.remove(id);
        }
        ensure!(!slots.contains_key(id), "relay UUID already active");
        let mut waiting = 0;
        let mut same_ip = 0;
        for orphan in slots.values().filter_map(|slot| match slot {
            Slot::Waiting(orphan, _) => Some(orphan),
            _ => None,
        }) {
            waiting += 1;
            same_ip += usize::from(orphan.ip == endpoint.ip);
        }
        ensure!(
            waiting < MAX_ORPHANS && same_ip < MAX_ORPHANS_PER_IP,
            "relay waiting limit reached"
        );
        slots.insert(id.to_owned(), Slot::Waiting(endpoint, Instant::now()));
        Ok(None)
    }

    fn collect(&self) {
        let elapsed = self.elapsed_ms();
        self.slots
            .lock()
            .expect("relay registry lock poisoned")
            .retain(|_, slot| match slot {
                Slot::Waiting(_, since) => since.elapsed() < ORPHAN_TIMEOUT,
                Slot::Active(session) => {
                    if elapsed.saturating_sub(session.activity_ms.load(Relaxed))
                        >= IDLE_TIMEOUT.as_millis() as u64
                    {
                        session.cancel.cancel();
                    }
                    let mut sample = session.rates.lock().expect("relay sample lock poisoned");
                    let millis = (sample.at.elapsed().as_millis() as u64).max(1);
                    let tx = session.tx_bytes.load(Relaxed);
                    let rx = session.rx_bytes.load(Relaxed);
                    sample.tx_bps = (tx - sample.tx).saturating_mul(8_000) / millis;
                    sample.rx_bps = (rx - sample.rx).saturating_mul(8_000) / millis;
                    sample.tx = tx;
                    sample.rx = rx;
                    sample.at = Instant::now();
                    true
                }
            });
    }

    fn elapsed_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }
}

pub fn valid_uuid(uuid: &str) -> bool {
    !uuid.is_empty()
        && uuid.len() <= 128
        && uuid
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

pub(crate) fn session_audit_target(id: &str, peer_ids: &[String; 2]) -> String {
    if peer_ids[0].is_empty() && peer_ids[1].is_empty() {
        id.to_owned()
    } else {
        format!("{id} ({} -> {})", peer_ids[0], peer_ids[1])
    }
}

struct ActiveGuard<'a> {
    relay: &'a Relay,
    id: String,
    audit_target: String,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.relay
            .slots
            .lock()
            .expect("relay registry lock poisoned")
            .remove(&self.id);
        if let Some(db) = &self.relay.db {
            record_audit(
                db,
                "relay".into(),
                "relay.tcp.end",
                self.audit_target.clone(),
            );
        }
    }
}

#[derive(Clone, Copy)]
struct Pipe<'a> {
    relay: &'a Relay,
    session: &'a Session,
    bucket: &'a TokenBucket,
    bytes: &'a AtomicU64,
}

impl Pipe<'_> {
    async fn copy(
        self,
        mut reader: impl AsyncRead + Unpin,
        mut writer: impl AsyncWrite + Unpin,
        buffered: BytesMut,
    ) -> io::Result<()> {
        for bytes in buffered.chunks(BUFFER_SIZE) {
            self.forward(&mut writer, bytes).await?;
        }
        let mut buf = vec![0; BUFFER_SIZE];
        loop {
            let len = reader.read(&mut buf).await?;
            if len == 0 {
                return writer.shutdown().await;
            }
            self.forward(&mut writer, &buf[..len]).await?;
        }
    }

    async fn forward(&self, writer: &mut (impl AsyncWrite + Unpin), data: &[u8]) -> io::Result<()> {
        let delay = self.bucket.reserve(data.len());
        if !delay.is_zero() {
            sleep(delay).await;
        }
        let mut remaining = data;
        while !remaining.is_empty() {
            let written = writer.write(remaining).await?;
            if written == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            self.bytes.fetch_add(written as u64, Relaxed);
            self.session
                .activity_ms
                .fetch_max(self.relay.elapsed_ms(), Relaxed);
            remaining = &remaining[written..];
        }
        Ok(())
    }
}

pub(crate) struct TokenBucket {
    used_until_ns: AtomicI64,
    started: Instant,
    limit: Arc<AtomicU64>,
}

impl TokenBucket {
    pub(crate) fn new(limit: Arc<AtomicU64>) -> Self {
        Self {
            used_until_ns: AtomicI64::new(i64::MIN),
            started: Instant::now(),
            limit,
        }
    }

    pub(crate) fn reserve(&self, bytes: usize) -> Duration {
        let rate = self.limit.load(Relaxed).max(1);
        let nanos_per_chunk = (BUFFER_SIZE as u64 * 8_000).div_ceil(rate) as i64;
        let cost = (bytes as u64 * 8_000).div_ceil(rate) as i64;
        let mut last = self.used_until_ns.load(Relaxed);
        loop {
            let elapsed = self.started.elapsed().as_nanos().min(i64::MAX as u128) as i64;
            // 记录消费时间，两条转发路径通过同一次 CAS 共享额度与突发上限。
            let next = last.max(elapsed - nanos_per_chunk).saturating_add(cost);
            match self
                .used_until_ns
                .compare_exchange_weak(last, next, Relaxed, Relaxed)
            {
                Ok(_) => return Duration::from_nanos(next.saturating_sub(elapsed).max(0) as u64),
                Err(actual) => last = actual,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn shared_bucket_refills_and_reads_the_live_limit() {
        let rate = Arc::new(AtomicU64::new(1));
        let bucket = TokenBucket::new(rate.clone());
        assert_eq!(bucket.reserve(BUFFER_SIZE), Duration::ZERO);
        assert_eq!(bucket.reserve(BUFFER_SIZE), Duration::from_micros(524_288));
        sleep(Duration::from_secs(1)).await;
        rate.store(2, Relaxed);
        assert_eq!(bucket.reserve(BUFFER_SIZE), Duration::ZERO);
        assert_eq!(bucket.reserve(BUFFER_SIZE), Duration::from_micros(262_144));
    }

    #[tokio::test]
    async fn garbage_collection_releases_waiting_and_active_connections() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let relay = Relay::new(200);
        let connect = || async {
            let (client, server) = tokio::join!(TcpStream::connect(address), listener.accept());
            let (stream, addr) = server.unwrap();
            (
                client.unwrap(),
                Endpoint {
                    stream,
                    buffered: BytesMut::new(),
                    peer_id: "TEST_PEER".into(),
                    ip: addr.ip(),
                },
            )
        };
        let (mut orphan, waiting) = connect().await;
        assert!(relay.pair("orphan", waiting).unwrap().is_none());
        let (_, first) = connect().await;
        let (_, second) = connect().await;
        assert!(relay.pair("idle", first).unwrap().is_none());
        let (_first, _second, active) = relay.pair("idle", second).unwrap().unwrap();
        assert_eq!(relay.snapshot().len(), 1);

        tokio::time::pause();
        tokio::time::advance(ORPHAN_TIMEOUT).await;
        relay.collect();
        assert_eq!(orphan.read(&mut [0; 1]).await.unwrap(), 0);
        assert!(!active.cancel.is_cancelled());
        tokio::time::advance(IDLE_TIMEOUT - ORPHAN_TIMEOUT).await;
        relay.collect();
        assert!(active.cancel.is_cancelled());
        assert!(relay.snapshot().is_empty());
    }
}
