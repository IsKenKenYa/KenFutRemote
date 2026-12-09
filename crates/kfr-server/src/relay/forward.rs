use std::{
    future::pending,
    sync::Arc,
    time::Duration,
};

use anyhow::Result;
use bytes::Bytes;
use quinn::{Connection, ReadError, RecvStream, SendStream, VarInt, WriteError};
use tokio::{
    sync::Semaphore,
    task::JoinSet,
    time::{Instant, sleep_until},
};

use super::{
    MAX_CONCURRENT_UNI_STREAMS, Peer, RelayDatagramFrame,
    guard::{ActiveSessionGuard, TokenBucket},
};

const COPY_CHUNK_BYTES: usize = 64 * 1024;
const FORWARD_ERROR: VarInt = VarInt::from_u32(1);

pub(super) async fn forward(
    a: &Peer,
    b: &Peer,
    idle_timeout: Duration,
    max_kbps: u64,
    guard: Arc<ActiveSessionGuard>,
) {
    let streams = a.grant.ticket.allow_reliable_streams && b.grant.ticket.allow_reliable_streams;
    let a_limit = Arc::new(Semaphore::new(MAX_CONCURRENT_UNI_STREAMS as usize));
    let b_limit = Arc::new(Semaphore::new(MAX_CONCURRENT_UNI_STREAMS as usize));
    let limiter = TokenBucket::from_kbps(max_kbps).map(Arc::new);
    let mut kick_rx = guard.kick_receiver();
    let mut uni_tasks = JoinSet::new();
    let mut idle_deadline = Instant::now() + idle_timeout;

    loop {
        if *kick_rx.borrow() {
            break;
        }
        let idle_sleep = sleep_until(idle_deadline);
        tokio::pin!(idle_sleep);
        tokio::select! {
            _ = &mut idle_sleep => {
                // 检查后台可靠流/单向流实际传输时间戳，避免单条长流在活跃传输中被误杀。
                let idle_secs = (crate::unix_now() - guard.last_activity_unix()).max(0) as u64;
                if idle_secs < idle_timeout.as_secs() {
                    idle_deadline = Instant::now() + Duration::from_secs(idle_timeout.as_secs() - idle_secs);
                    continue;
                }
                guard.mark_idle_reclaimed();
                tracing::info!("reclaiming idle relay session after {}s of inactivity", idle_timeout.as_secs());
                break;
            }
            changed = kick_rx.changed() => {
                if changed.is_err() || *kick_rx.borrow() {
                    break;
                }
            }
            datagram = a.connection.read_datagram() => match datagram {
                Ok(bytes) => {
                    idle_deadline = Instant::now() + idle_timeout;
                    forward_datagram(a, b, bytes, limiter.as_ref(), &guard);
                }
                Err(_) => break,
            },
            datagram = b.connection.read_datagram() => match datagram {
                Ok(bytes) => {
                    idle_deadline = Instant::now() + idle_timeout;
                    forward_datagram(b, a, bytes, limiter.as_ref(), &guard);
                }
                Err(_) => break,
            },
            stream = a.connection.accept_bi() => match stream {
                Ok((send, recv)) => {
                    idle_deadline = Instant::now() + idle_timeout;
                    guard.touch_activity();
                    reliable_stream_hook(streams, &b.connection, send, recv, limiter.clone(), guard.clone());
                }
                Err(_) => break,
            },
            stream = b.connection.accept_bi() => match stream {
                Ok((send, recv)) => {
                    idle_deadline = Instant::now() + idle_timeout;
                    guard.touch_activity();
                    reliable_stream_hook(streams, &a.connection, send, recv, limiter.clone(), guard.clone());
                }
                Err(_) => break,
            },
            stream = a.connection.accept_uni() => match stream {
                Ok(recv) => {
                    idle_deadline = Instant::now() + idle_timeout;
                    guard.touch_activity();
                    start_uni(streams, b, recv, &a_limit, &mut uni_tasks, limiter.clone(), guard.clone());
                }
                Err(_) => break,
            },
            stream = b.connection.accept_uni() => match stream {
                Ok(recv) => {
                    idle_deadline = Instant::now() + idle_timeout;
                    guard.touch_activity();
                    start_uni(streams, a, recv, &b_limit, &mut uni_tasks, limiter.clone(), guard.clone());
                }
                Err(_) => break,
            },
            _ = uni_tasks.join_next(), if !uni_tasks.is_empty() => {},
        }
    }
    uni_tasks.shutdown().await;
}

fn start_uni(
    allowed: bool,
    to: &Peer,
    mut recv: RecvStream,
    limit: &Arc<Semaphore>,
    tasks: &mut JoinSet<()>,
    limiter: Option<Arc<TokenBucket>>,
    guard: Arc<ActiveSessionGuard>,
) {
    if !allowed {
        let _ = recv.stop(FORWARD_ERROR);
        return;
    }
    let Ok(permit) = limit.clone().try_acquire_owned() else {
        let _ = recv.stop(FORWARD_ERROR);
        return;
    };
    let to = to.connection.clone();
    tasks.spawn(async move {
        let _permit = permit;
        forward_uni(to, recv, limiter, guard).await;
    });
}

async fn pace_stream(limiter: &Option<Arc<TokenBucket>>, bytes: usize) {
    let delay = limiter
        .as_ref()
        .map_or(Duration::ZERO, |bucket| bucket.consume_or_delay(bytes));
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
}

fn stream_read_size(limiter: Option<&TokenBucket>) -> usize {
    // 每次读取最多计入一秒配额，避免债务封顶时丢失大块数据的额度。
    limiter.map_or(COPY_CHUNK_BYTES, |bucket| COPY_CHUNK_BYTES.min(bucket.max_stream_chunk()))
}

async fn forward_uni(
    to: Connection,
    mut recv: RecvStream,
    limiter: Option<Arc<TokenBucket>>,
    guard: Arc<ActiveSessionGuard>,
) {
    let Ok(mut send) = to.open_uni().await else {
        let _ = recv.stop(FORWARD_ERROR);
        return;
    };
    let read_size = stream_read_size(limiter.as_deref());
    let stopped = send.stopped();
    tokio::pin!(stopped);
    loop {
        let chunk = tokio::select! {
            result = &mut stopped => {
                let _ = recv.stop(result.ok().flatten().unwrap_or(FORWARD_ERROR));
                return;
            }
            result = recv.read_chunk(read_size, true) => match result {
                Ok(Some(chunk)) => chunk,
                Ok(None) => {
                    let _ = send.finish();
                    return;
                }
                Err(error) => {
                    let code = match error {
                        ReadError::Reset(code) => code,
                        _ => FORWARD_ERROR,
                    };
                    let _ = send.reset(code);
                    return;
                }
            }
        };
        pace_stream(&limiter, chunk.bytes.len()).await;
        guard.record_bytes(chunk.bytes.len());
        tokio::select! {
            result = &mut stopped => {
                let _ = recv.stop(result.ok().flatten().unwrap_or(FORWARD_ERROR));
                return;
            }
            // 目标流写入被流量控制阻塞时，源端仍可能主动 reset。
            code = async {
                match recv.received_reset().await {
                    Ok(Some(code)) => code,
                    Ok(None) => pending().await,
                    Err(_) => FORWARD_ERROR,
                }
            } => {
                let _ = send.reset(code);
                return;
            }
            result = send.write_all(&chunk.bytes) => {
                if let Err(error) = result {
                    let code = match error {
                        WriteError::Stopped(code) => code,
                        _ => FORWARD_ERROR,
                    };
                    let _ = recv.stop(code);
                    return;
                }
            }
        }
    }
}

fn forward_datagram(
    from: &Peer,
    to: &Peer,
    bytes: Bytes,
    limiter: Option<&Arc<TokenBucket>>,
    guard: &ActiveSessionGuard,
) {
    if from.grant.send_datagrams
        && from.grant.ticket.allow_datagrams
        && to.grant.ticket.allow_datagrams
        && RelayDatagramFrame::header(&bytes).is_ok_and(|(tag, _)| tag == from.grant.session_tag)
    {
        if let Some(bucket) = limiter
            && !bucket.try_consume(bytes.len())
        {
            return;
        }
        guard.record_bytes(bytes.len());
        // Unsupported/oversized datagrams are dropped; Quinn may evict old queued datagrams.
        let _ = to.connection.send_datagram(bytes);
    }
}

fn reliable_stream_hook(
    allowed: bool,
    peer: &Connection,
    mut send: SendStream,
    mut recv: RecvStream,
    limiter: Option<Arc<TokenBucket>>,
    guard: Arc<ActiveSessionGuard>,
) {
    if !allowed {
        let _ = send.reset(1u8.into());
        let _ = recv.stop(1u8.into());
        return;
    }
    let peer = peer.clone();
    tokio::spawn(async move {
        let result = async {
            let (mut other_send, mut other_recv) = peer.open_bi().await?;
            tokio::try_join!(
                copy_stream(&mut recv, &mut other_send, &limiter, &guard),
                copy_stream(&mut other_recv, &mut send, &limiter, &guard)
            )?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::debug!(%error, "relay stream ended");
        }
    });
}

async fn copy_stream(
    recv: &mut RecvStream,
    send: &mut SendStream,
    limiter: &Option<Arc<TokenBucket>>,
    guard: &ActiveSessionGuard,
) -> Result<()> {
    let mut buf = vec![0u8; stream_read_size(limiter.as_deref())];
    loop {
        match recv.read(&mut buf).await? {
            Some(n) => {
                pace_stream(limiter, n).await;
                guard.record_bytes(n);
                send.write_all(&buf[..n]).await?;
            }
            None => {
                send.finish()?;
                return Ok(());
            }
        }
    }
}
