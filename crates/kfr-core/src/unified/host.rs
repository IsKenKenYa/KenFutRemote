//! Single-port (`:52888`) ALPN-multiplexed unified Host:
//! ONE `quinn::Endpoint`, ONE TLS 1.3 `ServerConfig`, ONE Ed25519 certificate serving BOTH
//! `kfr-lan-direct-v1` (PublicKeyAuth / PasscodeAuth) AND `kfr-media-v1` (E2EE video + input).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, mpsc as sync_mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::media::{
    HostMediaCapabilities, MAX_CONTROL_MSG_BYTES, MAX_VIDEO_FRAME_BYTES, MEDIA_ALPN, SessionControlMsg,
    SessionPermissions, VideoFrameHeader,
};
use kfr_protocol::extensions::sidecar::{PORT_FORWARD_ALPN, SIDECAR_ALPN};
use quinn::{Endpoint, crypto::rustls::QuicServerConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};

use crate::media_control::{
    ActiveMediaLink, AudioSendState, ControlCallbackSlot, KfrMediaControlCb,
    send_audio_pcm16_datagram, send_control_json_async,
};
use crate::store::{KfrStateStore, PersistentIdentity, decode_hex_fixed};

use super::auth::{AssistCodePolicy, AuthorizedSession, HostAuthState};
use super::media::{
    BootstrapContext, DenialKind, HostPermissionGate, KfrMediaHostSessionCb, KfrMediaInputCb,
    MediaHostContext, OutgoingFrame, RELAY_ATTACH_TIMEOUT, SendCtx, accept_connections, codec_from_code,
    encoder_for_bitrate, media_runtime, media_transport_config,
    relay::{MediaRelayLink, RelayAddress, RelayParams, overlay_transport_config},
    telemetry::{SessionTiming, timing_now_us},
};

pub const LAN_DIRECT_ALPN: &[u8] = b"kfr-lan-direct-v1";

mod start;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedHostStatusDto {
    pub running: bool,
    pub bind_addr: String,
    pub spki_sha256_hex: String,
    pub ed25519_pub_hex: String,
    pub allow_remote_assist: bool,
    pub allow_unattended_paired: bool,
    pub paired_clients_count: usize,
    /// Capability bitmap the host currently grants to remote sessions.
    pub permissions: u16,
    /// Packets dropped because the peer lacked a capability: input, control, audio.
    pub permission_denials: [u64; 3],
    /// Set when the granted bitmap could not be written to disk; the live session still honours it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions_persist_error: Option<String>,
}

/// Single-port (`:52888`), single-certificate unified Host.
pub struct KfrCoreHostHandle {
    store: Arc<KfrStateStore>,
    local_addr: SocketAddr,
    auth_state: Arc<Mutex<HostAuthState>>,
    authorized: Arc<Mutex<HashMap<String, AuthorizedSession>>>,
    sidecar_state: Arc<super::sidecar::SidecarHostState>,
    active_sender: Arc<Mutex<Option<mpsc::Sender<OutgoingFrame>>>>,
    active_link: ActiveMediaLink,
    control_cb: ControlCallbackSlot,
    shutdown: Arc<Notify>,
    /// Per-session frame timing aggregate shared with the media host task.
    timing: Arc<Mutex<SessionTiming>>,
    /// Encoder/negotiated capabilities are owned here so the UI can change them live.
    capabilities: Arc<HostMediaCapabilities>,
    permissions: Arc<HostPermissionGate>,
    audio: Arc<Mutex<AudioSendState>>,
    /// Last error from persisting the granted permission bitmap, surfaced through `status()`.
    persist_error: Mutex<Option<String>>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    relay_tx: mpsc::Sender<MediaRelayLink>,
}

impl KfrCoreHostHandle {
    #[allow(clippy::too_many_arguments)]
    fn start_with_assist_override(
        store: Arc<KfrStateStore>,
        bind_addr: SocketAddr,
        display_name: String,
        platform: DevicePlatform,
        temp_passcode: &str,
        native_w: u32,
        native_h: u32,
        max_fps: u16,
        capabilities: HostMediaCapabilities,
        permissions: SessionPermissions,
        on_input: Option<KfrMediaInputCb>,
        on_session: Option<KfrMediaHostSessionCb>,
        user_ctx: SendCtx,
        assist_override: Option<bool>,
    ) -> Result<Self> {
        let identity = store.identity();
        let snap = store.snapshot()?;
        let (policy, custom_code) = if assist_override.is_some() {
            (AssistCodePolicy::TempOnly, "")
        } else {
            (AssistCodePolicy::parse_setting(&snap.preferences.assist_code_policy), snap.preferences.custom_assist_code.as_str())
        };
        let auth_state = Arc::new(Mutex::new(HostAuthState::new(
            assist_override.unwrap_or(snap.preferences.allow_remote_assist),
            snap.preferences.allow_unattended_paired,
            policy,
            temp_passcode,
            custom_code,
        )?));

        let quic_cfg = build_unified_server_config(&identity)?;
        let rt = media_runtime()?;
        let _guard = rt.enter();
        let endpoint = Endpoint::server(quic_cfg, bind_addr)
            .with_context(|| format!("port_in_use: failed to bind unified QUIC port {bind_addr}"))?;
        let local_addr = endpoint.local_addr()?;

        let authorized = Arc::new(Mutex::new(HashMap::new()));
        let sidecar_sessions = Arc::new(Mutex::new(HashMap::new()));
        let staging_root = std::path::PathBuf::from(store.info().state_path)
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir)
            .join("clipboard-staging");
        let sidecar_state = Arc::new(super::sidecar::SidecarHostState::new(staging_root));
        let active_sender = Arc::new(Mutex::new(None::<mpsc::Sender<OutgoingFrame>>));
        let active_link: ActiveMediaLink = Arc::new(Mutex::new(None));
        let control_cb = ControlCallbackSlot::default();
        let shutdown = Arc::new(Notify::new());

        let host_name = if display_name.trim().is_empty() {
            snap.local_display_name.clone()
        } else {
            display_name
        };
        let host_caps = Arc::new(HostMediaCapabilities {
            max_fps: max_fps.max(30),
            ..capabilities
        });
        let permission_gate = Arc::new(HostPermissionGate::new(permissions));
        let audio_state = Arc::new(Mutex::new(AudioSendState::default()));
        let timing = Arc::new(Mutex::new(SessionTiming::default()));
        let audio_bitrate_bps = host_caps.audio_bitrate_bps;
        let (relay_tx, relay_rx) = mpsc::channel(4);
        let worker = rt.spawn(accept_connections(
            endpoint,
            shutdown.clone(),
            MediaHostContext {
                authorized: authorized.clone(),
                sidecar_sessions: sidecar_sessions.clone(),
                sidecar_state: sidecar_state.clone(),
                identity: Some(identity.clone()),
                sender: active_sender.clone(),
                timing: timing.clone(),
                link: Some(active_link.clone()),
                control: Some(control_cb.clone()),
                caps: host_caps.clone(),
                gate: permission_gate.clone(),
                native_w,
                native_h,
                max_fps,
                on_input,
                on_session,
                user_ctx,
            },
            Some(BootstrapContext {
                store: store.clone(),
                identity,
                auth_state: auth_state.clone(),
                host_name,
                platform,
                bound_port: local_addr.port(),
            }),
            Some(relay_rx),
        ));

        let handle = Self {
            store,
            local_addr,
            auth_state,
            authorized,
            sidecar_state,
            active_sender,
            active_link,
            control_cb,
            shutdown,
            timing,
            capabilities: host_caps,
            permissions: permission_gate,
            audio: audio_state,
            persist_error: Mutex::new(None),
            worker: Mutex::new(Some(worker)),
            relay_tx,
        };
        // Opus encoder ownership lives with the host so audio can start the instant a session
        // connects; a failure here must abort start-up instead of producing a silent session.
        handle.set_audio_bitrate(audio_bitrate_bps)?;
        Ok(handle)
    }

    /// 登记经信令服务器鉴权后的中转会话及其对端 Ed25519 公钥，供中转接入握手校验。
    pub fn authorize_relay_session(
        &self,
        session_id: &str,
        client_device_id: &str,
        client_ed25519_pub_hex: &str,
    ) -> i32 {
        self.authorize_relay_session_with_permissions(
            session_id,
            client_device_id,
            client_ed25519_pub_hex,
            SessionPermissions::ALL,
        )
    }

    /// 登记中转会话并强制记录该会话允许的权限上限（例如 `ViewOnly` 共享锁定为 `SessionPermissions::VIEW`）。
    pub fn authorize_relay_session_with_permissions(
        &self,
        session_id: &str,
        client_device_id: &str,
        client_ed25519_pub_hex: &str,
        max_permissions: SessionPermissions,
    ) -> i32 {
        if session_id.is_empty()
            || session_id.len() > 128
            || client_device_id.is_empty()
            || client_device_id.len() > 128
            || decode_hex_fixed::<32>(client_ed25519_pub_hex).is_err()
        {
            return -6;
        }
        let Ok(mut map) = self.authorized.lock() else {
            return -3;
        };
        let now = Instant::now();
        map.retain(|_, session| session.expires > now);
        if map.len() >= 32
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, session)| session.expires)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
        map.insert(
            session_id.to_owned(),
            AuthorizedSession {
                client_device_id: client_device_id.to_owned(),
                client_ed25519_pub_hex: Some(client_ed25519_pub_hex.to_ascii_lowercase()),
                paired: true,
                max_permissions: SessionPermissions(max_permissions.0 & SessionPermissions::ALL.0),
                expires: now + Duration::from_secs(60),
            },
        );
        0
    }

    pub(crate) fn attach_relay(&self, relay: RelayParams) -> i32 {
        let Ok(rt) = media_runtime() else { return -3 };
        let (tx, rx) = sync_mpsc::sync_channel(1);
        let identity = self.store.identity();
        let dial = rt.spawn(async move {
            let result = async {
                let config = if matches!(relay.addr, RelayAddress::Derp(_)) {
                    Some(build_server_config(&identity, vec![MEDIA_ALPN.to_vec()], overlay_transport_config())?)
                } else {
                    None
                };
                relay.connect_media(None, config).await
            }.await;
            // 调用方超时后会释放接收端；此时不能再注册该连接。
            let _ = tx.send(result);
        });
        match rx.recv_timeout(RELAY_ATTACH_TIMEOUT) {
            Ok(Ok(peer)) => match self.relay_tx.try_send(peer) {
                Ok(()) => 0,
                Err(_) => -4,
            },
            Err(sync_mpsc::RecvTimeoutError::Timeout) => {
                dial.abort();
                -10 // relay_timeout
            }
            _ => -8,
        }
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
        let (denied_input, denied_control, denied_audio) = self.permissions.denial_snapshot();
        UnifiedHostStatusDto {
            running: true,
            bind_addr: self.local_addr.to_string(),
            spki_sha256_hex: id.spki_sha256_hex.clone(),
            ed25519_pub_hex: id.ed25519_pub_hex.clone(),
            allow_remote_assist: allow_assist,
            allow_unattended_paired: allow_unattended,
            paired_clients_count,
            permissions: self.permissions.snapshot().0,
            permission_denials: [denied_input, denied_control, denied_audio],
            permissions_persist_error: self.permissions_persist_error(),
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

    #[allow(clippy::too_many_arguments)]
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
        self.send_frame_timed(
            frame_id, pts_us, codec_code, flags, width, height, payload, 0, 0, 0, 0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_frame_timed(
        &self,
        frame_id: u64,
        pts_us: u64,
        codec_code: u8,
        flags: u8,
        width: u16,
        height: u16,
        payload: &[u8],
        capture_start_us: u64,
        capture_done_us: u64,
        encode_start_us: u64,
        encode_done_us: u64,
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
            timing: crate::extensions::telemetry::FrameTimingStats {
                frame_index: frame_id,
                capture_start_us,
                capture_done_us,
                encode_start_us,
                encode_done_us,
                packetize_done_us: timing_now_us(),
                ..Default::default()
            },
        };
        if ![
            capture_start_us,
            capture_done_us,
            encode_start_us,
            encode_done_us,
            frame.timing.packetize_done_us,
        ]
        .into_iter()
        .filter(|&ts| ts != 0)
        .is_sorted()
        {
            return -6;
        }
        match tx.try_send(frame) {
            Ok(()) => 0,
            Err(mpsc::error::TrySendError::Full(_)) => {
                if let Ok(sender) = self.active_sender.lock()
                    && sender.as_ref().is_some_and(|current| current.same_channel(&tx))
                    && let Ok(mut timing) = self.timing.lock()
                {
                    timing.record_dropped(1);
                }
                1
            }
            Err(mpsc::error::TrySendError::Closed(_)) => -4,
        }
    }

    pub fn timing_json(&self) -> String {
        self.timing
            .lock()
            .map(|g| g.snapshot_json())
            .unwrap_or_else(|_| "{\"samples\":0}".to_owned())
    }

    pub(crate) fn set_control_callback(&self, cb: Option<KfrMediaControlCb>, ctx: SendCtx) {
        self.control_cb.set(cb, ctx);
    }

    pub fn send_control_json(&self, json_utf8: &str) -> i32 {
        if json_utf8.is_empty() || json_utf8.len() > MAX_CONTROL_MSG_BYTES {
            return -6;
        }
        let parsed = serde_json::from_str::<SessionControlMsg>(json_utf8);
        if matches!(
            parsed,
            Ok(
                SessionControlMsg::ClipboardText { .. }
                | SessionControlMsg::ClipboardImage { .. }
                | SessionControlMsg::ClipboardFileOffer { .. },
            )
        ) && !self.permissions.allows(SessionPermissions::CLIPBOARD)
        {
            self.permissions.record_denial(DenialKind::Control);
            return -11;
        }
        if let Ok(SessionControlMsg::ClipboardFileOffer { files, .. }) = parsed {
            let paths = files
                .into_iter()
                .filter(|f| !f.remote_path.is_empty())
                .map(|f| std::path::PathBuf::from(f.remote_path))
                .collect();
            self.sidecar_state.set_offered_paths(paths);
        }
        let Ok(rt) = media_runtime() else {
            return -3;
        };
        send_control_json_async(rt, &self.active_link, json_utf8)
    }

    pub fn send_audio_pcm16(&self, timestamp_us: u64, pcm16: &[i16]) -> i32 {
        let rc = send_audio_pcm16_datagram(
            &self.active_link,
            &self.audio,
            timestamp_us,
            pcm16,
            self.permissions.effective(),
        );
        if rc == -9 {
            self.permissions.record_denial(DenialKind::Audio);
        }
        rc
    }

    /// Installs (or replaces) the host-side Opus encoder for the negotiated bitrate.
    pub fn set_audio_bitrate(&self, bitrate_bps: u32) -> Result<()> {
        let encoder = encoder_for_bitrate(bitrate_bps)
            .with_context(|| format!("starting Opus encoder at {bitrate_bps} bps"))?;
        let mut guard = self
            .audio
            .lock()
            .map_err(|_| anyhow!("host audio lock poisoned"))?;
        guard.install_encoder(encoder);
        Ok(())
    }

    /// Replaces the capability bitmap granted to remote sessions and notifies the live session.
    ///
    /// Returns the newly revoked capabilities so the caller can surface them in the UI.
    pub fn set_permissions(&self, permissions: SessionPermissions) -> SessionPermissions {
        let (previous, revoked) = self.permissions.set(permissions);
        self.persist_permissions();
        if previous != self.permissions.snapshot()
            && let Ok(rt) = media_runtime()
        {
            if let Ok(json) = serde_json::to_string(&SessionControlMsg::SessionPermissions {
                permissions: self.permissions.effective(),
            }) {
                let _ = send_control_json_async(rt, &self.active_link, &json);
            }
            for capability in [
                SessionPermissions::INPUT,
                SessionPermissions::AUDIO,
                SessionPermissions::CLIPBOARD,
                SessionPermissions::FILE_TRANSFER,
                SessionPermissions::PORT_FORWARD,
                SessionPermissions::PRIVACY_MODE,
            ] {
                if revoked.grants(capability)
                    && let Ok(json) = serde_json::to_string(&SessionControlMsg::PermissionRevoked {
                        permission: capability,
                        reason: "host_revoked".into(),
                    })
                {
                    let _ = send_control_json_async(rt, &self.active_link, &json);
                }
            }
        }
        SessionPermissions(previous.0 & !permissions.0)
    }

    pub fn permissions(&self) -> SessionPermissions {
        self.permissions.snapshot()
    }

    /// Persists the granted bitmap so the choice survives an app restart.
    ///
    /// A write failure is recorded instead of being swallowed: the live session keeps working
    /// with the new bitmap, and `status()` reports `permissions_persist_error` so the UI can say
    /// that the change will not survive a restart.
    fn persist_permissions(&self) {
        let outcome = self.store.snapshot().and_then(|snap| {
            let mut prefs = snap.preferences;
            prefs.host_permissions = self.permissions.snapshot().0;
            self.store.update_preferences(prefs)
        });
        if let Ok(mut guard) = self.persist_error.lock() {
            *guard = outcome.err().map(|err| err.to_string());
        }
    }

    /// Reason the last permission write could not be persisted, if any.
    pub fn permissions_persist_error(&self) -> Option<String> {
        self.persist_error.lock().ok().and_then(|g| g.clone())
    }

    /// Read-only view of what this host can encode, used by the UI to grey out unsupported modes.
    pub fn capabilities(&self) -> &HostMediaCapabilities {
        &self.capabilities
    }

    /// Counters for packets dropped because the peer lacked a capability: `(input, control, audio)`.
    pub fn permission_denials(&self) -> (u64, u64, u64) {
        self.permissions.denial_snapshot()
    }

    pub fn stop(self) {
        self.shutdown.notify_one();
        if let Ok(mut audio) = self.audio.lock() {
            audio.clear();
        }
        if let Ok(rt) = media_runtime()
            && let Ok(mut g) = self.worker.lock()
            && let Some(h) = g.take()
        {
            // 必须等待媒体任务清理原生回调后才能释放调用方的 user_ctx。
            let _ = rt.block_on(h);
        }
    }
}

fn build_unified_server_config(identity: &PersistentIdentity) -> Result<quinn::ServerConfig> {
    build_server_config(identity, vec![
        MEDIA_ALPN.to_vec(),
        LAN_DIRECT_ALPN.to_vec(),
        SIDECAR_ALPN.to_vec(),
        PORT_FORWARD_ALPN.to_vec(),
    ], media_transport_config())
}

fn build_server_config(
    identity: &PersistentIdentity, protocols: Vec<Vec<u8>>, transport: Arc<quinn::TransportConfig>,
) -> Result<quinn::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(identity.cert_chain.clone(), identity.clone_private_key())?;
    tls.alpn_protocols = protocols;
    tls.send_tls13_tickets = 0;

    let mut quic = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    quic.transport_config(transport);
    Ok(quic)
}
