//! Single-port (`:52888`) ALPN-multiplexed unified Host:
//! ONE `quinn::Endpoint`, ONE TLS 1.3 `ServerConfig`, ONE Ed25519 certificate serving BOTH
//! `kfr-lan-direct-v1` (PublicKeyAuth / PasscodeAuth) AND `kfr-media-v1` (E2EE video + input).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::lan_direct::{LanBootstrapRequest, LanBootstrapResponse};
use kfr_protocol::extensions::media::{MAX_VIDEO_FRAME_BYTES, MEDIA_ALPN, VideoFrameHeader};
use quinn::Endpoint;
use quinn::crypto::rustls::{HandshakeData, QuicServerConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::media_c_api::{
    KfrMediaHostSessionCb, KfrMediaInputCb, OutgoingFrame, SendCtx, codec_from_code,
    codecs_from_mask, media_runtime, media_transport_config, run_host_connection,
};
use crate::media_control::{
    ActiveMediaLink, ControlCallbackSlot, KfrMediaControlCb, send_audio_pcm16_datagram,
    send_control_json_async,
};
use crate::store::{KfrStateStore, PersistentIdentity};

use super::auth::{AssistCodePolicy, HostAuthState, evaluate_auth_request};

pub const LAN_DIRECT_ALPN: &[u8] = b"kfr-lan-direct-v1";
const MAX_BOOTSTRAP_BYTES: usize = 8 * 1024;
const MAX_CONCURRENT_AUTH_CONNS: usize = 32;
const AUTH_CONN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedHostStatusDto {
    pub running: bool,
    pub bind_addr: String,
    pub spki_sha256_hex: String,
    pub ed25519_pub_hex: String,
    pub allow_remote_assist: bool,
    pub allow_unattended_paired: bool,
    pub paired_clients_count: usize,
}

/// Single-port (`:52888`), single-certificate unified Host.
pub struct KfrCoreHostHandle {
    store: Arc<KfrStateStore>,
    local_addr: SocketAddr,
    auth_state: Arc<Mutex<HostAuthState>>,
    active_sender: Arc<Mutex<Option<mpsc::Sender<OutgoingFrame>>>>,
    active_link: ActiveMediaLink,
    control_cb: ControlCallbackSlot,
    shutdown: Arc<Notify>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl KfrCoreHostHandle {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        store: Arc<KfrStateStore>,
        bind_addr: SocketAddr,
        display_name: String,
        platform: DevicePlatform,
        temp_passcode: &str,
        native_w: u32,
        native_h: u32,
        max_fps: u16,
        codecs_mask: u8,
        on_input: Option<KfrMediaInputCb>,
        on_session: Option<KfrMediaHostSessionCb>,
        user_ctx: SendCtx,
    ) -> Result<Self> {
        let identity = store.identity();
        let snap = store.snapshot()?;
        let policy = AssistCodePolicy::from_str(&snap.preferences.assist_code_policy);
        let auth_state = Arc::new(Mutex::new(HostAuthState::new(
            snap.preferences.allow_remote_assist,
            snap.preferences.allow_unattended_paired,
            policy,
            temp_passcode,
            &snap.preferences.custom_assist_code,
        )?));

        let quic_cfg = build_unified_server_config(&identity)?;
        let rt = media_runtime()?;
        let _guard = rt.enter();
        let endpoint = Endpoint::server(quic_cfg, bind_addr)
            .with_context(|| format!("port_in_use: failed to bind unified QUIC port {bind_addr}"))?;
        let local_addr = endpoint.local_addr()?;

        let authorized = Arc::new(Mutex::new(HashMap::<String, Instant>::new()));
        let active_sender = Arc::new(Mutex::new(None::<mpsc::Sender<OutgoingFrame>>));
        let active_link: ActiveMediaLink = Arc::new(Mutex::new(None));
        let control_cb = ControlCallbackSlot::default();
        let shutdown = Arc::new(Notify::new());

        let store_c = Arc::clone(&store);
        let id_c = Arc::clone(&identity);
        let auth_c = Arc::clone(&auth_state);
        let sess_c = Arc::clone(&authorized);
        let sender_c = Arc::clone(&active_sender);
        let link_c = Arc::clone(&active_link);
        let ctrl_c = control_cb.clone();
        let shut_c = Arc::clone(&shutdown);
        let host_name = if display_name.trim().is_empty() {
            snap.local_display_name.clone()
        } else {
            display_name
        };
        let host_codecs = codecs_from_mask(codecs_mask);
        let bound_port = local_addr.port();

        let worker = rt.spawn(async move {
            let mut conn_tasks = JoinSet::new();
            let (media_tx, mut media_rx) = mpsc::channel::<quinn::Connection>(4);
            let mut active_media: Option<(Arc<Notify>, tokio::task::JoinHandle<()>)> = None;

            loop {
                tokio::select! {
                    _ = shut_c.notified() => break,
                    incoming = endpoint.accept() => {
                        let Some(incoming) = incoming else { break };
                        if conn_tasks.len() >= MAX_CONCURRENT_AUTH_CONNS {
                            incoming.refuse();
                            continue;
                        }
                        let st = Arc::clone(&store_c);
                        let id = Arc::clone(&id_c);
                        let cfg = Arc::clone(&auth_c);
                        let sess = Arc::clone(&sess_c);
                        let name = host_name.clone();
                        let mtx = media_tx.clone();
                        // Perform TLS 1.3 handshake + auth off the accept loop (bounded concurrency + timeout).
                        conn_tasks.spawn(async move {
                            let _ = timeout(AUTH_CONN_TIMEOUT, async move {
                                let Ok(conn) = incoming.await else { return };
                                if negotiated_alpn(&conn).as_deref() == Some(MEDIA_ALPN) {
                                    if mtx.try_send(conn).is_err() {
                                        // Queue full; drop cleanly
                                    }
                                } else {
                                    let _ = handle_auth_stream(conn, st, id, cfg, sess, name, platform, bound_port).await;
                                }
                            }).await;
                        });
                    }
                    Some(media_conn) = media_rx.recv() => {
                        // Orderly shutdown of previous media session so on_session(disconnected) ALWAYS fires!
                        if let Some((prev_cancel, prev_handle)) = active_media.take() {
                            prev_cancel.notify_waiters();
                            let _ = timeout(Duration::from_millis(800), prev_handle).await;
                        }
                        let session_cancel = Arc::new(Notify::new());
                        let m_sess = Arc::clone(&sess_c);
                        let m_sender = Arc::clone(&sender_c);
                        let m_link = Arc::clone(&link_c);
                        let m_ctrl = ctrl_c.clone();
                        let m_cancel = Arc::clone(&session_cancel);
                        let m_codecs = host_codecs.clone();
                        let handle = tokio::spawn(async move {
                            run_host_connection(
                                media_conn,
                                &m_sess,
                                &m_sender,
                                Some(&m_link),
                                Some(&m_ctrl),
                                &m_cancel,
                                &m_codecs,
                                native_w,
                                native_h,
                                max_fps,
                                on_input,
                                on_session,
                                user_ctx,
                            )
                            .await;
                        });
                        active_media = Some((session_cancel, handle));
                    }
                    _ = conn_tasks.join_next(), if !conn_tasks.is_empty() => {}
                }
            }

            if let Some((prev_cancel, prev_handle)) = active_media.take() {
                prev_cancel.notify_waiters();
                let _ = timeout(Duration::from_millis(800), prev_handle).await;
            }
            if let Ok(mut g) = sender_c.lock() {
                *g = None;
            }
            let _ = timeout(Duration::from_millis(400), async {
                while conn_tasks.join_next().await.is_some() {}
            })
            .await;
            endpoint.close(0u8.into(), b"host stopping");
            conn_tasks.shutdown().await;
            endpoint.wait_idle().await;
        });

        Ok(Self {
            store,
            local_addr,
            auth_state,
            active_sender,
            active_link,
            control_cb,
            shutdown,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn status(&self) -> UnifiedHostStatusDto {
        let (allow_assist, allow_unattended) = self
            .auth_state
            .lock()
            .map(|g| (g.allow_remote_assist, g.allow_unattended_paired))
            .unwrap_or((false, false));
        let paired_clients_count = self
            .store
            .snapshot()
            .map(|s| s.paired_clients.len())
            .unwrap_or(0);
        let id = self.store.identity();
        UnifiedHostStatusDto {
            running: true,
            bind_addr: self.local_addr.to_string(),
            spki_sha256_hex: id.spki_sha256_hex.clone(),
            ed25519_pub_hex: id.ed25519_pub_hex.clone(),
            allow_remote_assist: allow_assist,
            allow_unattended_paired: allow_unattended,
            paired_clients_count,
        }
    }

    pub fn set_assist_config(
        &self,
        allow_assist: bool,
        allow_unattended: bool,
        policy: AssistCodePolicy,
        temp_code: Option<&str>,
        custom_code: Option<&str>,
    ) -> Result<()> {
        self.auth_state
            .lock()
            .map_err(|_| anyhow!("host auth lock poisoned"))?
            .update_config(allow_assist, allow_unattended, policy, temp_code, custom_code)
    }

    pub fn send_frame(
        &self,
        frame_id: u64,
        pts_us: u64,
        codec_code: u8,
        flags: u8,
        width: u16,
        height: u16,
        payload: &[u8],
    ) -> i32 {
        let Some(codec) = codec_from_code(codec_code) else {
            return -5;
        };
        if payload.is_empty() || payload.len() > MAX_VIDEO_FRAME_BYTES {
            return -6;
        }
        let Some(tx) = self.active_sender.lock().ok().and_then(|g| g.clone()) else {
            return -4;
        };
        let frame = OutgoingFrame {
            header: VideoFrameHeader {
                frame_id,
                pts_us,
                codec,
                flags,
                width,
                height,
                payload_len: payload.len() as u32,
            },
            payload: payload.to_vec(),
        };
        match tx.try_send(frame) {
            Ok(()) => 0,
            Err(mpsc::error::TrySendError::Full(_)) => 1,
            Err(mpsc::error::TrySendError::Closed(_)) => -4,
        }
    }

    pub(crate) fn set_control_callback(&self, cb: Option<KfrMediaControlCb>, ctx: SendCtx) {
        self.control_cb.set(cb, ctx);
    }

    pub fn send_control_json(&self, json_utf8: &str) -> i32 {
        let Ok(rt) = media_runtime() else {
            return -3;
        };
        send_control_json_async(rt, &self.active_link, json_utf8)
    }

    pub fn send_audio_pcm16(&self, seq: u32, timestamp_us: u64, pcm16: &[i16]) -> i32 {
        send_audio_pcm16_datagram(&self.active_link, seq, timestamp_us, pcm16)
    }

    pub fn stop(self) {
        self.shutdown.notify_waiters();
        if let Ok(rt) = media_runtime()
            && let Ok(mut g) = self.worker.lock()
            && let Some(h) = g.take()
        {
            let _ = rt.block_on(async {
                let _ = timeout(Duration::from_secs(2), h).await;
            });
        }
    }
}

fn negotiated_alpn(conn: &quinn::Connection) -> Option<Vec<u8>> {
    conn.handshake_data()?
        .downcast::<HandshakeData>()
        .ok()?
        .protocol
}

fn build_unified_server_config(identity: &PersistentIdentity) -> Result<quinn::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(identity.cert_chain.clone(), identity.clone_private_key())?;
    // Multiplex BOTH auth/pairing AND E2EE media on ONE port (:52888) and ONE certificate.
    tls.alpn_protocols = vec![MEDIA_ALPN.to_vec(), LAN_DIRECT_ALPN.to_vec()];
    tls.send_tls13_tickets = 0;

    let mut quic = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    quic.transport_config(media_transport_config());
    Ok(quic)
}

#[allow(clippy::too_many_arguments)]
async fn handle_auth_stream(
    conn: quinn::Connection,
    store: Arc<KfrStateStore>,
    identity: Arc<PersistentIdentity>,
    auth_state: Arc<Mutex<HostAuthState>>,
    authorized: Arc<Mutex<HashMap<String, Instant>>>,
    host_display_name: String,
    host_platform: DevicePlatform,
    bound_port: u16,
) -> Result<()> {
    let (mut send, mut recv) = conn.accept_bi().await?;
    let bytes = recv.read_to_end(MAX_BOOTSTRAP_BYTES).await?;
    let req: LanBootstrapRequest = serde_json::from_slice(&bytes)?;

    let (accepted, paired, session_id, reason) =
        evaluate_auth_request(&req, store, Arc::clone(&identity), auth_state, authorized).await;

    let resp = LanBootstrapResponse {
        accepted,
        host_display_name,
        host_platform,
        gamestream_port: bound_port, // Same single port (:52888)!
        spki_sha256_hex: identity.spki_sha256_hex.clone(),
        session_id,
        reason: reason.map(str::to_owned),
        paired,
    };
    send.write_all(&serde_json::to_vec(&resp)?).await?;
    send.finish()?;
    let _ = send.stopped().await;
    Ok(())
}
