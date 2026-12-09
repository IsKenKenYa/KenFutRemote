//! Live cross-machine single-QUIC media C ABI (`ALPN b"kfr-media-v1"`) shared by macOS and Windows.
//!
//! Security & safety invariants:
//! - Client strictly enforces TLS 1.3 SPKI SHA-256 TOFU pinning BEFORE sending `MediaHello`.
//! - Host strictly requires `MediaHello.session_id` to match a 60s single-use token authorized
//!   by `:52888` bootstrap (`kfr_core_media_host_authorize_session`) — fail-closed otherwise.
//! - Inner-layer E2EE (X25519 + HKDF-SHA256 + ChaCha20-Poly1305 + 64-packet anti-replay + full-header AAD).
//! - Stop / disconnect closes QUIC, drains & joins the worker task before freeing the handle so
//!   callbacks never fire after `kfr_core_media_host_stop` / `kfr_core_media_client_disconnect` returns.

use std::{
    ffi::{c_char, c_void},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use kfr_protocol::{
    extensions::media::{
        SessionPermissions, VIDEO_FRAME_HEADER_LEN, VideoFrameHeader,
    },
    stream::VideoCodec,
};
use quinn::{TransportConfig, congestion::BbrConfig};
use ring::digest;
use rustls::{
    CertificateError, DigitallySignedStruct, Error as TlsError, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
};
use tokio::runtime::Runtime;

mod accept;
pub mod arbitration;
mod audio;
mod handshake;
mod identity;
pub(crate) use identity::{MediaIdentity, record_media_identity};
mod session;
mod client;
mod ffi;
mod ffi_timing;
mod ffi_signal;
mod frame_window;
mod host;
mod video_receive;
pub mod relay;
pub(crate) mod telemetry;

pub(crate) use audio::{OpusAudioDecoder, OpusAudioEncoder, encoder_for_bitrate};
pub use client::{ClientMediaPreferences, KfrMediaClientHandle};
pub use ffi::{
    kfr_core_host_attach_relay, kfr_core_media_client_connect, kfr_core_media_client_connect_relay,
    kfr_core_media_client_disconnect, kfr_core_media_client_granted_permissions, kfr_core_media_client_punch_json,
    kfr_core_media_client_route_tag, kfr_core_media_client_send_input, kfr_core_media_host_authorize_session,
    kfr_core_media_host_send_frame, kfr_core_media_host_start, kfr_core_media_host_stop,
    kfr_core_prepare_relay_identity,
};
pub use ffi_timing::{
    kfr_core_media_client_report_present, kfr_core_media_client_timing_json,
    kfr_core_media_host_send_frame_timed, kfr_core_media_host_timing_json, kfr_core_media_timing_now_us,
};
pub use ffi_signal::{
    KfrSignalSessionHandle, kfr_core_signal_ws_poll, kfr_core_signal_ws_send,
    kfr_core_signal_ws_start, kfr_core_signal_ws_state, kfr_core_signal_ws_stop,
};
pub use host::KfrMediaHostHandle;
pub(crate) use accept::{BootstrapContext, MediaHostContext, accept_connections};
pub(crate) use handshake::run_host_connection;

#[cfg(test)]
mod arbitration_tests;
#[cfg(test)]
mod tests;

const MAX_CONTROL_JSON_BYTES: usize = 16 * 1024;
pub(crate) const RELAY_ATTACH_TIMEOUT: Duration = Duration::from_secs(10);
const DATAGRAM_RECV_BUFFER_BYTES: usize = 256 * 1024;
const DATAGRAM_SEND_BUFFER_BYTES: usize = 256 * 1024;
const E2EE_DATAGRAM_AAD: &[u8] = b"kfr-media-dgram-v1";
const SESSION_TOKEN_TTL: Duration = Duration::from_secs(60);
const MAX_AUTHORIZED_SESSIONS: usize = 32;
const HOST_FRAME_QUEUE_CAPACITY: usize = 8;
const FRAME_EXPIRED_RESET_CODE: u32 = 0x10;
const STREAM_RECV_WINDOW_BYTES: u32 = 16 * 1024 * 1024;
const CONN_RECV_WINDOW_BYTES: u32 = 32 * 1024 * 1024;
const CONN_SEND_WINDOW_BYTES: u64 = 32 * 1024 * 1024;

pub type KfrMediaInputCb =
    extern "C" fn(ctx: *mut c_void, packet_type: u8, a: i32, b: i32, c: i32, d: i32);
pub type KfrMediaHostSessionCb = extern "C" fn(
    ctx: *mut c_void,
    state: u8,
    codec: u8,
    width: u32,
    height: u32,
    fps: u16,
    bitrate_kbps: u32,
);
pub type KfrMediaFrameCb = extern "C" fn(
    ctx: *mut c_void,
    frame_id: u64,
    pts_us: u64,
    codec: u8,
    flags: u8,
    width: u16,
    height: u16,
    payload: *const u8,
    payload_len: u32,
);
pub type KfrMediaClientStateCb =
    extern "C" fn(ctx: *mut c_void, state: u8, detail_utf8: *const c_char);

#[derive(Clone, Copy)]
pub(crate) struct SendCtx(pub(crate) *mut c_void);
// SAFETY: Caller keeps `user_ctx` valid until stop/disconnect returns and handles thread safety.
unsafe impl Send for SendCtx {}
unsafe impl Sync for SendCtx {}

/// Authoritative, live-mutable capability bitmap for the whole host.
///
/// Every authenticated remote session reads this on each inbound input packet and control
/// message, so revoking a capability in the UI takes effect on the very next packet without
/// tearing the session down. An atomic keeps the hot input path lock-free, and the denial
/// counters surface through `kfr_core_host_status_json` for diagnostics without spamming a log.
pub(crate) struct HostPermissionGate {
    bits: AtomicU16,
    session_cap: AtomicU16,
    denied_input: std::sync::atomic::AtomicU64,
    denied_control: std::sync::atomic::AtomicU64,
    denied_audio: std::sync::atomic::AtomicU64,
}

impl HostPermissionGate {
    pub(crate) fn new(permissions: SessionPermissions) -> Self {
        Self {
            bits: AtomicU16::new(permissions.0 & SessionPermissions::ALL.0),
            session_cap: AtomicU16::new(SessionPermissions::ALL.0),
            denied_input: std::sync::atomic::AtomicU64::new(0),
            denied_control: std::sync::atomic::AtomicU64::new(0),
            denied_audio: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(crate) fn snapshot(&self) -> SessionPermissions {
        SessionPermissions(self.bits.load(Ordering::Acquire))
    }

    pub(crate) fn set_session_cap(&self, cap: SessionPermissions) {
        self.session_cap
            .store(cap.0 & SessionPermissions::ALL.0, Ordering::Release);
    }

    pub(crate) fn effective(&self) -> SessionPermissions {
        let host = self.bits.load(Ordering::Acquire);
        let cap = self.session_cap.load(Ordering::Acquire);
        SessionPermissions(host & cap)
    }

    /// Replaces the bitmap and returns `(previous, newly_revoked)`.
    pub(crate) fn set(
        &self,
        permissions: SessionPermissions,
    ) -> (SessionPermissions, SessionPermissions) {
        let clamped = SessionPermissions(permissions.0 & SessionPermissions::ALL.0);
        let previous = SessionPermissions(self.bits.swap(clamped.0, Ordering::AcqRel));
        (previous, SessionPermissions(previous.0 & !clamped.0))
    }

    pub(crate) fn allows(&self, permission: SessionPermissions) -> bool {
        let current = self.effective().0;
        (current & permission.0) == permission.0
    }

    pub(crate) fn record_denial(&self, kind: DenialKind) {
        let counter = match kind {
            DenialKind::Input => &self.denied_input,
            DenialKind::Control => &self.denied_control,
            DenialKind::Audio => &self.denied_audio,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn denial_snapshot(&self) -> (u64, u64, u64) {
        (
            self.denied_input.load(Ordering::Relaxed),
            self.denied_control.load(Ordering::Relaxed),
            self.denied_audio.load(Ordering::Relaxed),
        )
    }
}

/// Which inbound path a permission denial happened on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DenialKind {
    Input,
    Control,
    Audio,
}

pub(crate) fn media_runtime() -> Result<&'static Runtime> {
    static RT: OnceLock<Result<Runtime, String>> = OnceLock::new();
    match RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("kfr-media-quic")
            .build()
            .map_err(|e| e.to_string())
    }) {
        Ok(rt) => Ok(rt),
        Err(msg) => Err(anyhow!("failed to start kfr-media runtime: {msg}")),
    }
}

pub(crate) fn codec_from_code(code: u8) -> Option<VideoCodec> {
    match code {
        1 => Some(VideoCodec::H264),
        2 => Some(VideoCodec::Hevc),
        3 => Some(VideoCodec::Av1),
        _ => None,
    }
}

fn codec_to_code(codec: VideoCodec) -> u8 {
    match codec {
        VideoCodec::H264 => 1,
        VideoCodec::Hevc => 2,
        VideoCodec::Av1 => 3,
    }
}

pub(crate) fn codecs_from_mask(mask: u8) -> Vec<VideoCodec> {
    let mut out = Vec::new();
    // Respect Q11 preference order: HEVC -> AV1 -> H.264
    if (mask & 0x02) != 0 {
        out.push(VideoCodec::Hevc);
    }
    if (mask & 0x04) != 0 {
        out.push(VideoCodec::Av1);
    }
    if (mask & 0x01) != 0 {
        out.push(VideoCodec::H264);
    }
    if out.is_empty() {
        out.push(VideoCodec::Hevc);
        out.push(VideoCodec::H264);
    }
    out
}

pub(crate) fn media_transport_config() -> Arc<TransportConfig> {
    Arc::new(base_media_transport_config())
}

fn base_media_transport_config() -> TransportConfig {
    let mut cfg = TransportConfig::default();
    cfg.congestion_controller_factory(Arc::new(BbrConfig::default()));
    cfg.datagram_receive_buffer_size(Some(DATAGRAM_RECV_BUFFER_BYTES));
    cfg.datagram_send_buffer_size(DATAGRAM_SEND_BUFFER_BYTES);
    cfg.stream_receive_window(STREAM_RECV_WINDOW_BYTES.into());
    cfg.receive_window(CONN_RECV_WINDOW_BYTES.into());
    cfg.send_window(CONN_SEND_WINDOW_BYTES);
    cfg.max_concurrent_bidi_streams(32u8.into());
    cfg.max_concurrent_uni_streams(256u32.into());
    cfg.keep_alive_interval(Some(Duration::from_secs(5)));
    cfg.max_idle_timeout(Some(quinn::VarInt::from_u32(20_000).into()));
    cfg
}

fn spki_sha256(cert: &CertificateDer<'_>) -> Result<[u8; 32], TlsError> {
    let parsed = ParsedCertificate::try_from(cert)?;
    let spki = parsed.subject_public_key_info();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, spki.as_ref()).as_ref());
    Ok(out)
}

fn parse_spki_hex(hex: &str) -> Result<[u8; 32]> {
    let trimmed = hex.trim();
    ensure!(trimmed.len() == 64, "SPKI SHA-256 pin must be 64 hex chars");
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(trimmed.as_bytes().as_chunks::<2>().0) {
        let hi = char::from(pair[0])
            .to_digit(16)
            .context("invalid hex in SPKI pin")?;
        let lo = char::from(pair[1])
            .to_digit(16)
            .context("invalid hex in SPKI pin")?;
        *slot = ((hi << 4) | lo) as u8;
    }
    Ok(out)
}

#[derive(Debug)]
pub(crate) struct PinnedSpkiVerifier {
    pub(crate) expected_name: ServerName<'static>,
    pub(crate) expected_pin: [u8; 32],
    pub(crate) provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedSpkiVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if *server_name != self.expected_name {
            return Err(TlsError::InvalidCertificate(CertificateError::NotValidForName));
        }
        let actual = spki_sha256(end_entity)?;
        if actual != self.expected_pin {
            return Err(TlsError::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("kfr-media-v1 requires TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn frame_header_aad(header: &VideoFrameHeader) -> [u8; VIDEO_FRAME_HEADER_LEN] {
    let mut normalized = *header;
    normalized.payload_len = 0;
    normalized.encode()
}

pub(crate) struct OutgoingFrame {
    pub(crate) header: VideoFrameHeader,
    pub(crate) payload: Vec<u8>,
    pub(crate) timing: crate::extensions::telemetry::FrameTimingStats,
}
