use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use kfr_protocol::{
    auth::DevicePlatform,
    extensions::{
        media::{HostMediaCapabilities, MEDIA_ALPN, MediaRejectReason},
        sidecar::{PORT_FORWARD_ALPN, SIDECAR_ALPN},
    },
};
use quinn::{Connection, Endpoint, crypto::rustls::HandshakeData};
use tokio::{
    sync::{Notify, Semaphore, mpsc},
    task::JoinSet,
    time::timeout,
};

use crate::unified::auth::{AuthorizedSession, HostAuthState, handle_auth_stream};
use crate::unified::sidecar::{
    SidecarHostState, handle_port_forward_connection, handle_sidecar_connection, sidecar_runtime,
};
use crate::{
    media_control::{ActiveMediaLink, ControlCallbackSlot},
    store::{KfrStateStore, PersistentIdentity},
};

use super::{
    HostPermissionGate, KfrMediaHostSessionCb, KfrMediaInputCb, OutgoingFrame, SendCtx,
    arbitration::MediaArbitrator,
    handshake::{reject_connection, serve_relay_connection},
    relay::MediaRelayLink,
    run_host_connection,
};

const MAX_CONCURRENT_AUTH_CONNS: usize = 32;
const MAX_CONCURRENT_MEDIA_HANDSHAKES: usize = 4;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct MediaHostContext {
    pub authorized: Arc<Mutex<HashMap<String, AuthorizedSession>>>,
    pub sidecar_sessions: Arc<Mutex<HashMap<String, AuthorizedSession>>>,
    pub sidecar_state: Arc<SidecarHostState>,
    pub identity: Option<Arc<PersistentIdentity>>,
    pub sender: Arc<Mutex<Option<mpsc::Sender<OutgoingFrame>>>>,
    pub timing: Arc<Mutex<super::telemetry::SessionTiming>>,
    pub link: Option<ActiveMediaLink>,
    pub control: Option<ControlCallbackSlot>,
    pub caps: Arc<HostMediaCapabilities>,
    pub gate: Arc<HostPermissionGate>,
    pub native_w: u32,
    pub native_h: u32,
    pub max_fps: u16,
    pub on_input: Option<KfrMediaInputCb>,
    pub on_session: Option<KfrMediaHostSessionCb>,
    pub user_ctx: SendCtx,
}

pub(crate) struct BootstrapContext {
    pub store: Arc<KfrStateStore>,
    pub identity: Arc<PersistentIdentity>,
    pub auth_state: Arc<Mutex<HostAuthState>>,
    pub host_name: String,
    pub platform: DevicePlatform,
    pub bound_port: u16,
}

pub(crate) async fn accept_connections(
    endpoint: Endpoint,
    shutdown: Arc<Notify>,
    media: MediaHostContext,
    bootstrap: Option<BootstrapContext>,
    mut relay_rx: Option<mpsc::Receiver<MediaRelayLink>>,
) {
    let media = Arc::new(media);
    let bootstrap = bootstrap.map(Arc::new);
    let arbitrator = Arc::new(MediaArbitrator::default());
    let auth_slots = Arc::new(Semaphore::new(MAX_CONCURRENT_AUTH_CONNS));
    let media_slots = Arc::new(Semaphore::new(MAX_CONCURRENT_MEDIA_HANDSHAKES));
    let mut tasks = JoinSet::new();
    let mut relay_connections: Vec<Connection> = Vec::new();
    loop {
        tokio::select! {
            _ = shutdown.notified() => break,
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { break };
                let auth_slot = auth_slots.clone().try_acquire_owned().ok();
                let media_slots = media_slots.clone();
                let media = media.clone();
                let bootstrap = bootstrap.clone();
                let arbitrator = arbitrator.clone();
                tasks.spawn(async move {
                    let Ok(Ok(conn)) = timeout(HANDSHAKE_TIMEOUT, incoming).await else { return };
                    let alpn = negotiated_alpn(&conn);
                    if alpn.as_deref() == Some(MEDIA_ALPN) {
                        let overloaded = auth_slot.is_none();
                        drop(auth_slot);
                        if !overloaded && let Ok(permit) = media_slots.try_acquire_owned() {
                            run_host_connection(conn, &media, &arbitrator, permit).await;
                        } else {
                            reject_connection(conn, &media.caps, media.native_w, media.native_h, MediaRejectReason::QueueFull).await;
                        }
                    } else if matches!(alpn.as_deref(), Some(SIDECAR_ALPN | PORT_FORWARD_ALPN)) {
                        drop(auth_slot);
                        let runtime = match sidecar_runtime() {
                            Ok(runtime) => runtime,
                            Err(err) => {
                                tracing::error!(%err, "sidecar runtime unavailable");
                                conn.close(1u8.into(), b"sidecar runtime unavailable");
                                return;
                            }
                        };
                        if let Err(err) = runtime.spawn(async move {
                            if alpn.as_deref() == Some(SIDECAR_ALPN) {
                                handle_sidecar_connection(conn, media).await;
                            } else {
                                handle_port_forward_connection(conn, media).await;
                            }
                        }).await {
                            tracing::error!(%err, "sidecar connection task failed");
                        }
                    } else if let Some(bootstrap) = bootstrap {
                        let _ = timeout(HANDSHAKE_TIMEOUT, handle_auth_stream(
                            conn,
                            &bootstrap,
                            media.authorized.clone(),
                            media.sidecar_sessions.clone(),
                            auth_slot.is_none(),
                        )).await;
                    }
                });
            }
            relay = async {
                match &mut relay_rx {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(MediaRelayLink { connection: conn, relay_tag, path }) = relay else { relay_rx = None; continue };
                relay_connections.retain(|conn| conn.close_reason().is_none());
                relay_connections.push(conn.clone());
                let media = media.clone();
                let arbitrator = arbitrator.clone();
                let permit = media_slots.clone().try_acquire_owned();
                tasks.spawn(async move {
                    if let Ok(permit) = permit {
                        serve_relay_connection(conn.clone(), relay_tag, path, &media, &arbitrator, permit).await;
                    } else {
                        reject_connection(conn.clone(), &media.caps, media.native_w, media.native_h, MediaRejectReason::QueueFull).await;
                    }
                    conn.close(0u8.into(), b"relay media ended");
                });
            }
            _ = tasks.join_next(), if !tasks.is_empty() => {
                relay_connections.retain(|conn| conn.close_reason().is_none());
            }
        }
    }
    // 关闭连接会唤醒正在读写 QUIC 的任务；等待所有会话回调完成后再释放宿主。
    endpoint.close(0u8.into(), b"host stopping");
    for conn in relay_connections {
        conn.close(0u8.into(), b"host stopping");
    }
    drop(relay_rx);
    while tasks.join_next().await.is_some() {}
    endpoint.wait_idle().await;
}

fn negotiated_alpn(conn: &Connection) -> Option<Vec<u8>> {
    conn.handshake_data()?
        .downcast::<HandshakeData>()
        .ok()?
        .protocol
}
