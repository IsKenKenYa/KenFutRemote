//! 校验票据后转发 WebSocket 二进制消息和 QUIC 数据包。

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use hyper::{
    server::conn::http1,
    service::{Service, service_fn},
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use kfr_protocol::signal::{
    DERP_MAX_FRAME, DERP_WS_PATH, PACKET_RELAY_MTU, RelayReady, SIGNAL_WS_PATH,
};
use quinn::{Connection, SendStream};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, oneshot},
    time::{sleep, timeout},
};
use tokio_rustls::TlsAcceptor;

use super::{RelayConfig, RelayRegistry, TokenBucket, guard::ActiveSessionGuard};
use crate::{
    api::{ApiState, bearer},
    signal::{RelayGrant, decode_hex},
    storage::ServerStorage,
    unix_now,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PENDING_TLS: usize = 128;

type Waiting = HashMap<u64, (RelayGrant, oneshot::Sender<Peer>)>;

#[derive(Clone, Default)]
pub(crate) struct Derp(Arc<Mutex<Waiting>>);

struct Peer {
    transport: Transport,
    grant: RelayGrant,
    observed_ip: Option<IpAddr>,
}

#[derive(Clone, Copy)]
pub(crate) struct PeerIp(IpAddr);

enum Transport {
    WebSocket(Box<WebSocket>),
    Quic(Connection, SendStream),
}

enum PacketReader {
    WebSocket(SplitStream<WebSocket>),
    Quic(Connection),
}

enum PacketWriter {
    WebSocket(SplitSink<WebSocket, Message>),
    Quic(Connection),
}

impl Transport {
    async fn read_before_pairing(&mut self) {
        match self {
            Self::WebSocket(socket) => {
                if let Some(Err(error)) = socket.recv().await {
                    tracing::trace!(%error, "unpaired DERP peer closed");
                }
            }
            Self::Quic(connection, _) => {
                let reason = connection.closed().await;
                tracing::trace!(%reason, "unpaired packet relay peer closed");
            }
        }
    }

    async fn ready(&mut self, ready: RelayReady) -> Result<()> {
        let json = serde_json::to_string(&ready)?;
        match self {
            Self::WebSocket(socket) => {
                socket.send(Message::Text(json.into())).await?;
            }
            Self::Quic(_, auth) => {
                auth.write_all(json.as_bytes()).await?;
                auth.finish()?;
            }
        }
        Ok(())
    }

    fn split(self) -> (PacketWriter, PacketReader) {
        match self {
            Self::WebSocket(socket) => {
                let (tx, rx) = (*socket).split();
                (PacketWriter::WebSocket(tx), PacketReader::WebSocket(rx))
            }
            Self::Quic(connection, _) => (
                PacketWriter::Quic(connection.clone()),
                PacketReader::Quic(connection),
            ),
        }
    }
}

impl PacketReader {
    async fn recv(&mut self, guard: &ActiveSessionGuard) -> Result<Option<Bytes>> {
        match self {
            Self::WebSocket(stream) => {
                while let Some(message) = stream.next().await {
                    match message? {
                        Message::Binary(bytes) => return Ok(Some(bytes)),
                        Message::Ping(_) | Message::Pong(_) => guard.touch_activity(),
                        Message::Close(_) => return Ok(None),
                        Message::Text(_) => anyhow::bail!("DERP expects binary frames"),
                    }
                }
                Ok(None)
            }
            Self::Quic(conn) => {
                let data = tokio::select! {
                    datagram = conn.read_datagram() => datagram?,
                    stream = conn.accept_uni() => timeout(HANDSHAKE_TIMEOUT, stream?.read_to_end(usize::from(PACKET_RELAY_MTU))).await??.into(),
                };
                ensure!(
                    data.len() <= usize::from(PACKET_RELAY_MTU),
                    "oversized relay packet"
                );
                Ok(Some(data))
            }
        }
    }
}

impl PacketWriter {
    async fn send(&mut self, bytes: Bytes) -> Result<()> {
        match self {
            Self::WebSocket(sink) => sink.send(Message::Binary(bytes)).await?,
            Self::Quic(conn) => {
                ensure!(
                    bytes.len() <= usize::from(PACKET_RELAY_MTU),
                    "oversized relay packet"
                );
                if conn
                    .max_datagram_size()
                    .is_some_and(|limit| bytes.len() <= limit)
                {
                    conn.send_datagram(bytes)?;
                } else {
                    let mut stream = conn.open_uni().await?;
                    stream.write_all(&bytes).await?;
                    stream.finish()?;
                }
            }
        }
        Ok(())
    }
}

pub async fn serve_tls(
    listener: TcpListener,
    tls: Arc<rustls::ServerConfig>,
    router: Router,
) -> Result<()> {
    let acceptor = TlsAcceptor::from(tls);
    let handshakes = Arc::new(Semaphore::new(MAX_PENDING_TLS));
    loop {
        let permit = handshakes.clone().acquire_owned().await?;
        let (socket, peer) = listener.accept().await?;
        if let Err(error) = socket.set_nodelay(true) {
            tracing::trace!(kind = ?error.kind(), "configuring WebSocket TCP socket failed");
            continue;
        }
        let acceptor = acceptor.clone();
        let service = TowerToHyperService::new(router.clone());
        tokio::spawn(async move {
            let result = async {
                let tls = timeout(HANDSHAKE_TIMEOUT, acceptor.accept(socket)).await??;
                let _permit = permit;
                http1::Builder::new()
                    .header_read_timeout(HANDSHAKE_TIMEOUT)
                    .timer(hyper_util::rt::TokioTimer::new())
                    .keep_alive(false)
                    .serve_connection(
                        TokioIo::new(tls),
                        service_fn(move |mut request: hyper::Request<_>| {
                            let service = service.clone();
                            async move {
                                if matches!(request.uri().path(), DERP_WS_PATH | SIGNAL_WS_PATH) {
                                    request
                                        .extensions_mut()
                                        .insert(PeerIp(peer.ip().to_canonical()));
                                    service.call(request).await
                                } else {
                                    Ok(StatusCode::NOT_FOUND.into_response())
                                }
                            }
                        }),
                    )
                    .with_upgrades()
                    .await?;
                Ok::<(), anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                tracing::trace!(%error, "WebSocket TLS connection ended");
            }
        });
    }
}

pub(crate) async fn upgrade(
    State(state): State<ApiState>,
    config: Option<Extension<RelayConfig>>,
    peer: Option<Extension<PeerIp>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(grant) = bearer(&headers)
        .filter(|ticket| decode_hex::<32>(ticket).is_some())
        .and_then(|ticket| state.signal.consume_relay_ticket(ticket))
        .filter(|grant| grant.ticket.allow_reliable_streams)
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    ws.max_frame_size(DERP_MAX_FRAME)
        .max_message_size(DERP_MAX_FRAME)
        .write_buffer_size(0)
        .max_write_buffer_size(2 * DERP_MAX_FRAME)
        .on_upgrade(move |socket| async move {
            let result = state
                .signal
                .packet_relay()
                .pair(
                    Peer {
                        transport: Transport::WebSocket(Box::new(socket)),
                        grant,
                        observed_ip: peer.map(|peer| peer.0.0),
                    },
                    Some(state.storage),
                    state.relay_registry,
                    config.map_or_else(RelayConfig::default, |cfg| cfg.0),
                )
                .await;
            if let Err(error) = result {
                tracing::trace!(%error, "DERP session ended");
            }
        })
}

impl Derp {
    pub(super) async fn attach_quic(
        &self,
        connection: Connection,
        auth: SendStream,
        grant: RelayGrant,
        storage: Option<Arc<dyn ServerStorage>>,
        registry: RelayRegistry,
        cfg: RelayConfig,
    ) -> Result<()> {
        ensure!(
            grant.ticket.allow_reliable_streams,
            "ticket does not permit packet relay"
        );
        let observed_ip = Some(connection.remote_address().ip().to_canonical());
        self.pair(
            Peer {
                transport: Transport::Quic(connection, auth),
                grant,
                observed_ip,
            },
            storage,
            registry,
            cfg,
        )
        .await
    }

    async fn pair(
        &self,
        first: Peer,
        storage: Option<Arc<dyn ServerStorage>>,
        registry: RelayRegistry,
        cfg: RelayConfig,
    ) -> Result<()> {
        let tag = first.grant.session_tag;
        let ticket = first.grant.ticket.clone();
        let receiver = {
            let mut waiting = self.0.lock().expect("DERP pairing lock poisoned");
            if let Some((other, _)) = waiting.get(&tag) {
                let other = &other.ticket;
                ensure!(
                    other.role != ticket.role
                        && other.session_id == ticket.session_id
                        && other.tenant_id == ticket.tenant_id
                        && other.host_device_id == ticket.host_device_id
                        && other.client_device_id == ticket.client_device_id
                        && other.requesting_user_id == ticket.requesting_user_id,
                    "DERP tickets do not belong to the same session"
                );
                let (_, sender) = waiting.remove(&tag).context("DERP peer disconnected")?;
                return sender
                    .send(first)
                    .map_err(|_| anyhow::anyhow!("DERP peer disconnected"));
            }
            let (sender, receiver) = oneshot::channel();
            waiting.insert(tag, (first.grant.clone(), sender));
            receiver
        };
        let remaining =
            Duration::from_secs(ticket.expires_at_unix.saturating_sub(unix_now()).max(0) as u64);
        let mut first = first;
        let other = tokio::select! {
            peer = timeout(remaining.min(cfg.orphan_wait_timeout), receiver) => peer.context("DERP pairing timed out").and_then(|peer| peer.context("DERP peer disconnected")),
            _ = first.transport.read_before_pairing() => Err(anyhow::anyhow!("DERP peer sent data before pairing or disconnected")),
        };
        self.0
            .lock()
            .expect("DERP pairing lock poisoned")
            .remove(&tag);
        let mut other = other?;
        let now = unix_now();
        ensure!(
            !ticket.is_expired(now) && !other.grant.ticket.is_expired(now),
            "relay ticket expired before pairing"
        );
        let mut max_kbps = u64::from(
            ticket
                .max_bitrate_kbps
                .min(other.grant.ticket.max_bitrate_kbps),
        );
        if let Some(storage) = &storage {
            let access = storage
                .check_device_access(
                    &ticket.requesting_user_id,
                    &ticket.host_device_id,
                    unix_now(),
                )
                .await?;
            ensure!(access.allowed, "DERP access expired or was revoked");
            max_kbps = max_kbps.min(u64::from(access.effective_max_relay_bitrate_kbps));
        }
        if cfg.max_kbps_per_session != 0 {
            max_kbps = max_kbps.min(cfg.max_kbps_per_session);
        }
        ensure!(max_kbps != 0, "DERP relay bitrate is zero");
        let guard = registry.register_session(
            tag,
            ticket.session_id,
            ticket.host_device_id.clone(),
            ticket.client_device_id.clone(),
            max_kbps,
        );
        if let Some(storage) = storage {
            let (host, client) = tokio::try_join!(
                storage.get_device(&ticket.host_device_id),
                storage.get_device(&ticket.client_device_id),
            )?;
            ensure!(
                host.is_some_and(|device| device.tenant_id == ticket.tenant_id)
                    && client.is_some_and(|device| device.tenant_id == ticket.tenant_id
                        && device.owner_user_id == ticket.requesting_user_id),
                "DERP peer device was revoked or changed ownership"
            );
        }
        ensure!(!*guard.kick_receiver().borrow(), "DERP session was revoked");
        timeout(HANDSHAKE_TIMEOUT, async {
            tokio::try_join!(
                first.transport.ready(RelayReady {
                    session_tag: tag,
                    peer_ip: other.observed_ip
                }),
                other.transport.ready(RelayReady {
                    session_tag: tag,
                    peer_ip: first.observed_ip
                }),
            )
        })
        .await??;
        bridge(
            first.transport,
            other.transport,
            &guard,
            max_kbps,
            cfg.idle_timeout,
        )
        .await
    }
}

async fn bridge(
    first: Transport,
    second: Transport,
    guard: &ActiveSessionGuard,
    max_kbps: u64,
    idle: Duration,
) -> Result<()> {
    let (first_tx, first_rx) = first.split();
    let (second_tx, second_rx) = second.split();
    let bucket = TokenBucket::from_kbps(max_kbps).map(Mutex::new);
    let mut kick = guard.kick_receiver();
    if *kick.borrow() {
        return Ok(());
    }
    tokio::select! {
        result = pump(first_rx, second_tx, &bucket, guard) => result,
        result = pump(second_rx, first_tx, &bucket, guard) => result,
        _ = kick.changed() => Ok(()),
        _ = async {
            loop {
                sleep(idle).await;
                let elapsed = unix_now().saturating_sub(guard.last_activity_unix()).max(0) as u64;
                if elapsed >= idle.as_secs() {
                    break;
                }
            }
        } => {
            guard.mark_idle_reclaimed();
            Ok(())
        }
    }
}

async fn pump(
    mut source: PacketReader,
    mut target: PacketWriter,
    bucket: &Option<Mutex<TokenBucket>>,
    guard: &ActiveSessionGuard,
) -> Result<()> {
    while let Some(bytes) = source.recv(guard).await? {
        if let Some(bucket) = bucket {
            let delay = bucket
                .lock()
                .expect("DERP bandwidth lock poisoned")
                .consume_or_delay(bytes.len());
            if !delay.is_zero() {
                sleep(delay).await;
            }
        }
        let size = bytes.len();
        timeout(HANDSHAKE_TIMEOUT, target.send(bytes)).await??;
        guard.record_bytes(size);
    }
    Ok(())
}
