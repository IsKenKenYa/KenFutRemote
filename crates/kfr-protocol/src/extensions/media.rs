//! Single-QUIC native media protocol (`kfr-media-v1`) shared by Windows and macOS:
//! - Control bi-stream: capability negotiation (`HEVC -> AV1 -> H.264`), chroma/HDR/audio codec, session permissions
//! - Per-frame uni-streams: 26-byte binary `VideoFrameHeader` + raw Annex-B H.264/HEVC or AV1 OBU bytes
//! - RFC 9221 `QUIC DATAGRAM`: compact binary input events (abs/rel mouse, keyboard w/ Ctrl<->Cmd) + Opus 48kHz stereo audio + clock sync

use serde::{Deserialize, Serialize};

use crate::auth::SharePermission;
use crate::stream::{ChromaFormat, VideoCodec};

pub const MEDIA_ALPN: &[u8] = b"kfr-media-v1";
pub const UNIFIED_ALPN: &[u8] = b"kfr-unified-v1";
pub const DEFAULT_MEDIA_PORT: u16 = 52_888;
pub const VIDEO_FRAME_HEADER_LEN: usize = 26;
/// Bit assignments for the `codecs_mask` byte crossing the C ABI and `kfr-policy` overrides.
pub const CODEC_MASK_H264: u8 = 0x01;
pub const CODEC_MASK_HEVC: u8 = 0x02;
pub const CODEC_MASK_AV1: u8 = 0x04;
/// Opt-in bit: hardware encoder can produce 4:4:4 for at least one supported codec.
pub const CODEC_MASK_ALLOW_CHROMA_444: u8 = 0x08;
/// Opt-in bit: hardware encoder can produce 10-bit HDR10.
pub const CODEC_MASK_ALLOW_HDR10: u8 = 0x10;
pub const MAX_VIDEO_FRAME_BYTES: usize = 8 * 1024 * 1024; // 8 MiB hard bound per frame
pub const MAX_OPUS_DATAGRAM_BYTES: usize = 1200;
/// Upper bound for a single E2EE control-stream JSON frame (covers 8 MiB PNG base64 + envelope).
pub const MAX_CONTROL_MSG_BYTES: usize = 12 * 1024 * 1024;
/// Clipboard images travel as base64 PNG inside one control stream message; bound the decoded PNG.
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Longest accepted clipboard text payload, matching the Windows and macOS clipboard adapters.
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 64 * 1024;

pub const AUDIO_CODEC_OPUS: u8 = 0x00;

/// Opus always runs 48 kHz stereo with 10 ms frames so one packet fits one QUIC DATAGRAM.
pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: usize = 2;
pub const AUDIO_FRAME_MS: u32 = 10;
pub const AUDIO_FRAME_SAMPLES: usize = (AUDIO_SAMPLE_RATE as usize / 1000) * AUDIO_FRAME_MS as usize;
pub const AUDIO_FRAME_PCM16_VALUES: usize = AUDIO_FRAME_SAMPLES * AUDIO_CHANNELS;
/// Default Opus target bitrate for stereo music/desktop audio; overridden per session by policy.
pub const AUDIO_DEFAULT_BITRATE_BPS: i32 = 96_000;

// ---- Session permissions ---------------------------------------------------------------

/// Bitmap of capabilities granted to one authenticated remote session.
///
/// The host owns the authoritative copy: it stamps every accepted session and re-validates
/// each inbound input, clipboard, file and forwarding request against it. Revocation is
/// effective on the next packet because the bitmap lives behind a shared snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionPermissions(pub u16);

impl SessionPermissions {
    pub const VIEW: Self = Self(1 << 0);
    pub const INPUT: Self = Self(1 << 1);
    pub const AUDIO: Self = Self(1 << 2);
    pub const CLIPBOARD: Self = Self(1 << 3);
    pub const FILE_TRANSFER: Self = Self(1 << 4);
    pub const PORT_FORWARD: Self = Self(1 << 5);
    pub const PRIVACY_MODE: Self = Self(1 << 6);
    /// Every capability this protocol version understands.
    pub const ALL: Self = Self(0b0111_1111);
    pub const NONE: Self = Self(0);

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn grants(self, other: Self) -> bool {
        self.contains(other)
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Trusted-device and full-control sessions may drive the remote pointer and keyboard.
    pub const fn allows_input(self) -> bool {
        self.contains(Self::INPUT)
    }

    pub const fn allows_view(self) -> bool {
        self.contains(Self::VIEW)
    }

    /// Maps the account-level friend sharing level onto the session bitmap.
    pub const fn from_share_permission(permission: SharePermission) -> Self {
        match permission {
            SharePermission::ViewOnly => Self::VIEW,
            SharePermission::Control => Self(
                Self::VIEW.0 | Self::INPUT.0 | Self::AUDIO.0 | Self::CLIPBOARD.0 | Self::PRIVACY_MODE.0,
            ),
            SharePermission::Admin => Self::ALL,
        }
    }

    /// Clamps a requested bitmap to `allowed`, so a client can never escalate by asking for more.
    pub const fn clamp_to(self, allowed: Self) -> Self {
        Self(self.0 & allowed.0)
    }
}

/// Kind of change applied to a session permission snapshot (used for audit logging).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionChange {
    Granted,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayDescriptor {
    pub index: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u16,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorShapeKind {
    Arrow,
    IBeam,
    PointingHand,
    Crosshair,
    ResizeLeftRight,
    ResizeUpDown,
    OpenHand,
    ClosedHand,
    NotAllowed,
    Wait,
    Hidden,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ClipboardFileOfferEntry {
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub remote_path: String,
}

/// Reliable E2EE control-channel messages exchanged over the dedicated `kfr-media-v1` control stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionControlMsg {
    /// Bidirectional UTF-8 clipboard sync (loop-guarded by sequence & content hash on endpoints).
    ClipboardText { seq: u64, text: String },
    /// Bidirectional clipboard image sync. `data_base64` holds PNG bytes; capped by
    /// `MAX_CLIPBOARD_IMAGE_BYTES` after decoding so a hostile peer cannot exhaust memory.
    ClipboardImage {
        seq: u64,
        mime: String,
        width: u32,
        height: u32,
        data_base64: String,
    },
    /// Bidirectional delayed-materialization clipboard file offer metadata.
    ClipboardFileOffer {
        #[serde(default)]
        seq: u64,
        #[serde(default)]
        offer_id: String,
        #[serde(alias = "entries")]
        files: Vec<ClipboardFileOfferEntry>,
    },
    /// Host -> Client: current authoritative session capability bitmap.
    SessionPermissions { permissions: SessionPermissions },
    /// Host -> Client: emitted once per revoked capability so the UI can explain the change.
    PermissionRevoked {
        permission: SessionPermissions,
        reason: String,
    },
    /// Client -> Host: request an immediate IDR keyframe (PLI) after decode error or packet loss.
    RequestKeyframe { reason: String },
    /// Client -> Host: live stream quality / FPS / display switch request.
    ReconfigureStream {
        width: u32,
        height: u32,
        fps: u16,
        bitrate_kbps: u32,
        display_index: Option<u32>,
    },
    /// Host -> Client: current attached physical/virtual displays and active captured index.
    DisplayList {
        displays: Vec<DisplayDescriptor>,
        active_index: u32,
    },
    /// Host -> Client: semantic remote cursor shape update for native local cursor rendering.
    CursorShape { shape: CursorShapeKind },
    /// Client -> Host: toggle live system audio capture/streaming.
    AudioConfig { enabled: bool },
    /// Client -> Host: toggle remote privacy mask overlay.
    PrivacyMode { enabled: bool },
    /// Client -> Host: inject Windows Secure Attention Sequence (Ctrl+Alt+Del) via service host.
    SendSas,
    /// Client -> Host: attach or detach a virtual display on the remote host.
    VirtualDisplayToggle {
        enabled: bool,
        width: u32,
        height: u32,
        refresh_hz: u16,
    },
}

impl SessionControlMsg {
    /// Capability required before the peer may act on this message, if any.
    pub fn required_permission(&self) -> Option<SessionPermissions> {
        match self {
            Self::ClipboardText { .. }
            | Self::ClipboardImage { .. }
            | Self::ClipboardFileOffer { .. } => Some(SessionPermissions::CLIPBOARD),
            Self::PrivacyMode { .. } => Some(SessionPermissions::PRIVACY_MODE),
            Self::SendSas => Some(SessionPermissions::INPUT),
            Self::AudioConfig { .. } => Some(SessionPermissions::AUDIO),
            Self::RequestKeyframe { .. }
            | Self::ReconfigureStream { .. }
            | Self::VirtualDisplayToggle { .. } => Some(SessionPermissions::VIEW),
            Self::SessionPermissions { .. }
            | Self::PermissionRevoked { .. }
            | Self::DisplayList { .. }
            | Self::CursorShape { .. } => None,
        }
    }
}

// ---- Capability negotiation ------------------------------------------------------------

pub const FRAME_FLAG_IDR: u8 = 0x01;
pub const FRAME_FLAG_CHROMA_444: u8 = 0x02;
pub const FRAME_FLAG_HDR10: u8 = 0x04;
pub const FRAME_FLAG_ENCRYPTED: u8 = 0x08;

/// Negotiation preference order locked by Q11: HEVC -> AV1 -> H.264.
pub const DEFAULT_CODEC_PREFERENCE: [VideoCodec; 3] = [
    VideoCodec::Hevc,
    VideoCodec::Av1,
    VideoCodec::H264,
];

/// What this host machine can actually encode, after the declarative policy table is applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostMediaCapabilities {
    pub codecs: Vec<VideoCodec>,
    pub allow_chroma_444: bool,
    pub allow_hdr10: bool,
    pub max_fps: u16,
    pub default_static_fps: u16,
    /// Opus target bitrate the host will produce.
    pub audio_bitrate_bps: u32,
}

impl Default for HostMediaCapabilities {
    fn default() -> Self {
        Self {
            codecs: vec![VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264],
            allow_chroma_444: true,
            allow_hdr10: true,
            max_fps: 165,
            default_static_fps: 5,
            audio_bitrate_bps: AUDIO_DEFAULT_BITRATE_BPS as u32,
        }
    }
}

impl HostMediaCapabilities {
    /// Builds the capability set from the platform-provided `codecs_mask` byte.
    ///
    /// Only bits explicitly requested by the native shell are honoured: a missing
    /// `CODEC_MASK_ALLOW_CHROMA_444` / `CODEC_MASK_ALLOW_HDR10` bit means the encoder was not
    /// proven capable, so the host will negotiate 4:2:0 SDR instead of guessing.
    pub fn from_mask(codecs_mask: u8, max_fps: u16, default_static_fps: u16) -> Self {
        let mut codecs = Vec::with_capacity(3);
        if codecs_mask & CODEC_MASK_HEVC != 0 {
            codecs.push(VideoCodec::Hevc);
        }
        if codecs_mask & CODEC_MASK_AV1 != 0 {
            codecs.push(VideoCodec::Av1);
        }
        if codecs_mask & CODEC_MASK_H264 != 0 {
            codecs.push(VideoCodec::H264);
        }
        if codecs.is_empty() {
            codecs.push(VideoCodec::Hevc);
            codecs.push(VideoCodec::H264);
        }
        Self {
            codecs,
            allow_chroma_444: codecs_mask & CODEC_MASK_ALLOW_CHROMA_444 != 0,
            allow_hdr10: codecs_mask & CODEC_MASK_ALLOW_HDR10 != 0,
            max_fps: max_fps.max(30),
            default_static_fps: default_static_fps.clamp(1, 15),
            audio_bitrate_bps: AUDIO_DEFAULT_BITRATE_BPS as u32,
        }
    }

    /// Inverse of [`Self::from_mask`], used when the native shell reads capabilities back.
    pub fn to_mask(&self) -> u8 {
        let mut mask = 0u8;
        if self.codecs.contains(&VideoCodec::H264) {
            mask |= CODEC_MASK_H264;
        }
        if self.codecs.contains(&VideoCodec::Hevc) {
            mask |= CODEC_MASK_HEVC;
        }
        if self.codecs.contains(&VideoCodec::Av1) {
            mask |= CODEC_MASK_AV1;
        }
        if self.allow_chroma_444 {
            mask |= CODEC_MASK_ALLOW_CHROMA_444;
        }
        if self.allow_hdr10 {
            mask |= CODEC_MASK_ALLOW_HDR10;
        }
        mask
    }

    /// Applies one `config/kfr-policy.default.json` verdict so the policy table really drives
    /// encoder selection instead of only describing it in the UI.
    ///
    /// Codecs named in `disable_codecs` (`"av1"`, `"hevc"`, `"h264"`) are removed. A policy that
    /// would remove every codec is not honoured beyond capping FPS: refusing to stream at all
    /// would be worse than a slow stream, and the caller still sees the policy `reason` in the UI.
    pub fn apply_policy(
        &self,
        disable_codecs: &[String],
        disable_chroma_444: bool,
        disable_hdr: bool,
        max_fps: u16,
    ) -> Self {
        let mut codecs: Vec<VideoCodec> = self
            .codecs
            .iter()
            .copied()
            .filter(|codec| {
                !disable_codecs.iter().any(|raw| {
                    raw.eq_ignore_ascii_case(match codec {
                        VideoCodec::H264 => "h264",
                        VideoCodec::Hevc => "hevc",
                        VideoCodec::Av1 => "av1",
                    })
                })
            })
            .collect();
        if codecs.is_empty() {
            codecs = self.codecs.clone();
        }
        Self {
            codecs,
            allow_chroma_444: self.allow_chroma_444 && !disable_chroma_444,
            allow_hdr10: self.allow_hdr10 && !disable_hdr,
            max_fps: self.max_fps.min(if max_fps == 0 { self.max_fps } else { max_fps }),
            default_static_fps: self.default_static_fps,
            audio_bitrate_bps: self.audio_bitrate_bps,
        }
    }
}

/// Result of negotiating one session's media parameters against the host capability set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NegotiatedMedia {
    pub codec: VideoCodec,
    pub chroma: ChromaFormat,
    pub hdr10: bool,
    pub audio_codec: u8,
}

/// Picks the codec, chroma sampling, HDR mode and audio codec for a session.
///
/// HDR10 requires a 10-bit capable codec, so it is only granted for HEVC or AV1. 4:4:4 and
/// HDR10 both require the client *and* the host to allow them; the client can therefore opt
/// out per session while the host policy table remains the upper bound.
pub fn negotiate_media_stream(
    client_codecs: &[VideoCodec],
    client_allow_chroma_444: bool,
    client_allow_hdr10: bool,
    host: &HostMediaCapabilities,
) -> Option<NegotiatedMedia> {
    let codec = negotiate_codec(client_codecs, &host.codecs)?;
    let allow_444 = client_allow_chroma_444 && host.allow_chroma_444;
    let chroma = if allow_444 {
        ChromaFormat::Yuv444
    } else {
        ChromaFormat::Yuv420
    };
    let hdr10 = client_allow_hdr10
        && host.allow_hdr10
        && matches!(codec, VideoCodec::Hevc | VideoCodec::Av1);
    Some(NegotiatedMedia {
        codec,
        chroma,
        hdr10,
        audio_codec: AUDIO_CODEC_OPUS,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaHello {
    pub session_id: String,
    pub supported_codecs: Vec<VideoCodec>,
    pub allow_chroma_444: bool,
    pub allow_hdr10: bool,
    pub preferred_width: u32,
    pub preferred_height: u32,
    pub preferred_fps: u16,
    pub static_fps: u16,
    pub bitrate_kbps: u32,
    pub audio_opus_48k_stereo: bool,
    /// Optional 32-byte X25519 ephemeral public key (hex) for inner E2EE over untrusted relays.
    pub e2ee_x25519_pub_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e2ee_mlkem768_ek_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e2ee_mlkem768_sig_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_pub_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_sig_hex: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaRejectReason {
    UnauthorizedSession,
    InvalidAuth,
    IdentityMismatch,
    NoCommonCodec,
    ViewPermissionDenied,
    HostBusy,
    PreemptedByOwner,
    QueueFull,
}

impl MediaRejectReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnauthorizedSession => "unauthorized_session",
            Self::InvalidAuth => "invalid_auth",
            Self::IdentityMismatch => "identity_mismatch",
            Self::NoCommonCodec => "no_common_codec",
            Self::ViewPermissionDenied => "view_permission_denied",
            Self::HostBusy => "host_busy",
            Self::PreemptedByOwner => "preempted_by_owner",
            Self::QueueFull => "queue_full",
        }
    }
}

/// Stable detail codes for the native media client state callback.
pub mod status_code {
    use super::MediaRejectReason;

    pub const MEDIA_SESSION_CONNECTING: &str = "media_session_connecting";
    pub const MEDIA_SESSION_READY: &str = "media_session_ready";
    pub const MEDIA_SESSION_CLOSED: &str = "media_session_closed";
    pub const MEDIA_CONNECT_TIMEOUT: &str = "media_connect_timeout";
    pub const RELAY_TIMEOUT: &str = "relay_timeout";
    pub const RELAY_TLS_FAILED: &str = "relay_tls_failed";
    pub const RELAY_ATTACH_FAILED: &str = "relay_attach_failed";
    pub const TLS_SPKI_MISMATCH: &str = "tls_spki_mismatch";
    pub const TLS_HANDSHAKE_FAILED: &str = "tls_handshake_failed";
    pub const E2EE_NEGOTIATION_FAILED: &str = "e2ee_negotiation_failed";
    pub const MEDIA_NEGOTIATION_FAILED: &str = "media_negotiation_failed";
    pub const AUDIO_DECODER_INIT_FAILED: &str = "audio_decoder_init_failed";
    pub const MEDIA_SESSION_REJECTED: &str = "media_session_rejected";
    pub const UNAUTHORIZED_SESSION: &str = MediaRejectReason::UnauthorizedSession.as_str();
    pub const INVALID_AUTH: &str = MediaRejectReason::InvalidAuth.as_str();
    pub const IDENTITY_MISMATCH: &str = MediaRejectReason::IdentityMismatch.as_str();
    pub const RELAY_IDENTITY_UNTRUSTED: &str = "relay_identity_untrusted";
    pub const PERMISSION_DENIED_CLIPBOARD: &str = "permission_denied_clipboard";
    pub const NO_COMMON_CODEC: &str = MediaRejectReason::NoCommonCodec.as_str();
    pub const HOST_BUSY: &str = MediaRejectReason::HostBusy.as_str();
    pub const QUEUE_FULL: &str = MediaRejectReason::QueueFull.as_str();
    pub const VIEW_PERMISSION_DENIED: &str = MediaRejectReason::ViewPermissionDenied.as_str();
    pub const PREEMPTED_BY_OWNER: &str = MediaRejectReason::PreemptedByOwner.as_str();
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAccept {
    pub accepted: bool,
    pub codec: VideoCodec,
    pub chroma: ChromaFormat,
    pub hdr10: bool,
    pub width: u32,
    pub height: u32,
    pub target_fps: u16,
    pub static_fps: u16,
    pub bitrate_kbps: u32,
    pub audio_enabled: bool,
    /// Wire codec for the audio DATAGRAM stream (`AUDIO_CODEC_OPUS` when enabled).
    #[serde(default)]
    pub audio_codec: u8,
    /// Authoritative capability bitmap granted to this session.
    #[serde(default = "SessionPermissions::default")]
    pub permissions: SessionPermissions,
    pub e2ee_x25519_pub_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e2ee_mlkem768_ct_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e2ee_mlkem768_sig_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_pub_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_sig_hex: Option<String>,
    pub reason: Option<String>,
}

impl MediaAccept {
    pub fn reject(
        reason: MediaRejectReason,
        caps: &HostMediaCapabilities,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            accepted: false,
            codec: VideoCodec::H264,
            chroma: ChromaFormat::Yuv420,
            hdr10: false,
            width,
            height,
            target_fps: 60,
            static_fps: caps.default_static_fps,
            bitrate_kbps: 0,
            audio_enabled: false,
            audio_codec: AUDIO_CODEC_OPUS,
            permissions: SessionPermissions::NONE,
            e2ee_x25519_pub_hex: None,
            e2ee_mlkem768_ct_hex: None,
            e2ee_mlkem768_sig_hex: None,
            identity_pub_hex: None,
            identity_sig_hex: None,
            reason: Some(reason.as_str().into()),
        }
    }
}

/// Negotiates the highest-priority codec supported by both endpoints (`HEVC -> AV1 -> H.264`).
pub fn negotiate_codec(
    client_codecs: &[VideoCodec],
    host_codecs: &[VideoCodec],
) -> Option<VideoCodec> {
    DEFAULT_CODEC_PREFERENCE
        .into_iter()
        .find(|codec| client_codecs.contains(codec) && host_codecs.contains(codec))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFrameHeader {
    pub frame_id: u64,
    pub pts_us: u64,
    pub codec: VideoCodec,
    pub flags: u8,
    pub width: u16,
    pub height: u16,
    pub payload_len: u32,
}

impl VideoFrameHeader {
    pub fn encode(&self) -> [u8; VIDEO_FRAME_HEADER_LEN] {
        let mut buf = [0u8; VIDEO_FRAME_HEADER_LEN];
        buf[0..8].copy_from_slice(&self.frame_id.to_be_bytes());
        buf[8..16].copy_from_slice(&self.pts_us.to_be_bytes());
        buf[16] = match self.codec {
            VideoCodec::H264 => 1,
            VideoCodec::Hevc => 2,
            VideoCodec::Av1 => 3,
        };
        buf[17] = self.flags;
        buf[18..20].copy_from_slice(&self.width.to_be_bytes());
        buf[20..22].copy_from_slice(&self.height.to_be_bytes());
        buf[22..26].copy_from_slice(&self.payload_len.to_be_bytes());
        buf
    }

    pub fn decode(buf: &[u8; VIDEO_FRAME_HEADER_LEN]) -> Option<Self> {
        let frame_id = u64::from_be_bytes(buf[0..8].try_into().ok()?);
        let pts_us = u64::from_be_bytes(buf[8..16].try_into().ok()?);
        let codec = match buf[16] {
            1 => VideoCodec::H264,
            2 => VideoCodec::Hevc,
            3 => VideoCodec::Av1,
            _ => return None,
        };
        let flags = buf[17];
        let width = u16::from_be_bytes(buf[18..20].try_into().ok()?);
        let height = u16::from_be_bytes(buf[20..22].try_into().ok()?);
        let payload_len = u32::from_be_bytes(buf[22..26].try_into().ok()?);
        if (payload_len as usize) > MAX_VIDEO_FRAME_BYTES {
            return None;
        }
        Some(Self {
            frame_id,
            pts_us,
            codec,
            flags,
            width,
            height,
            payload_len,
        })
    }

    pub fn is_idr(&self) -> bool {
        (self.flags & FRAME_FLAG_IDR) != 0
    }
}

/// Compact binary packets carried over RFC 9221 `QUIC DATAGRAM` (zero HOL blocking).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatagramPacket {
    /// Absolute pointer coordinates normalized to `0..=65535`.
    MouseAbs { x_norm: u16, y_norm: u16 },
    /// Relative mouse delta for 3D / FPS capture mode.
    MouseRel { dx: i16, dy: i16 },
    /// Mouse button state (`0=left, 1=right, 2=middle, 3=x1, 4=x2`).
    MouseButton { button: u8, pressed: bool },
    /// Horizontal/vertical scroll delta.
    MouseWheel { dx: i16, dy: i16 },
    /// Hardware scancode + modifier bitmask (`bit0=Shift, bit1=Ctrl, bit2=Alt, bit3=Meta/Cmd, bit4=SwapCtrlCmd`).
    KeyEvent {
        scancode: u16,
        pressed: bool,
        modifiers: u8,
    },
    /// 48 kHz stereo Opus audio frame (10–20 ms).
    OpusAudioFrame {
        seq: u32,
        timestamp_us: u64,
        payload: Vec<u8>,
    },
    /// Clock sync ping from client.
    ClockPing { client_us: u64 },
    /// Clock sync pong from host.
    ClockPong { client_us: u64, host_us: u64 },
}

impl DatagramPacket {
    /// Whether this packet injects remote input and therefore needs the `INPUT` permission.
    pub fn requires_input_permission(&self) -> bool {
        matches!(
            self,
            Self::MouseAbs { .. }
                | Self::MouseRel { .. }
                | Self::MouseButton { .. }
                | Self::MouseWheel { .. }
                | Self::KeyEvent { .. }
        )
    }

    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::MouseAbs { x_norm, y_norm } => {
                let mut out = Vec::with_capacity(5);
                out.push(0x01);
                out.extend_from_slice(&x_norm.to_be_bytes());
                out.extend_from_slice(&y_norm.to_be_bytes());
                out
            }
            Self::MouseRel { dx, dy } => {
                let mut out = Vec::with_capacity(5);
                out.push(0x02);
                out.extend_from_slice(&dx.to_be_bytes());
                out.extend_from_slice(&dy.to_be_bytes());
                out
            }
            Self::MouseButton { button, pressed } => vec![0x03, *button, u8::from(*pressed)],
            Self::MouseWheel { dx, dy } => {
                let mut out = Vec::with_capacity(5);
                out.push(0x04);
                out.extend_from_slice(&dx.to_be_bytes());
                out.extend_from_slice(&dy.to_be_bytes());
                out
            }
            Self::KeyEvent {
                scancode,
                pressed,
                modifiers,
            } => {
                let mut out = Vec::with_capacity(5);
                out.push(0x05);
                out.extend_from_slice(&scancode.to_be_bytes());
                out.push(u8::from(*pressed));
                out.push(*modifiers);
                out
            }
            Self::OpusAudioFrame {
                seq,
                timestamp_us,
                payload,
            } => {
                let mut out = Vec::with_capacity(15 + payload.len());
                out.push(0x10);
                out.extend_from_slice(&seq.to_be_bytes());
                out.extend_from_slice(&timestamp_us.to_be_bytes());
                out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
                out.extend_from_slice(payload);
                out
            }
            Self::ClockPing { client_us } => {
                let mut out = Vec::with_capacity(9);
                out.push(0x20);
                out.extend_from_slice(&client_us.to_be_bytes());
                out
            }
            Self::ClockPong { client_us, host_us } => {
                let mut out = Vec::with_capacity(17);
                out.push(0x21);
                out.extend_from_slice(&client_us.to_be_bytes());
                out.extend_from_slice(&host_us.to_be_bytes());
                out
            }
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&tag, rest) = bytes.split_first()?;
        match tag {
            0x01 if rest.len() == 4 => Some(Self::MouseAbs {
                x_norm: u16::from_be_bytes(rest[0..2].try_into().ok()?),
                y_norm: u16::from_be_bytes(rest[2..4].try_into().ok()?),
            }),
            0x02 if rest.len() == 4 => Some(Self::MouseRel {
                dx: i16::from_be_bytes(rest[0..2].try_into().ok()?),
                dy: i16::from_be_bytes(rest[2..4].try_into().ok()?),
            }),
            0x03 if rest.len() == 2 => Some(Self::MouseButton {
                button: rest[0],
                pressed: rest[1] != 0,
            }),
            0x04 if rest.len() == 4 => Some(Self::MouseWheel {
                dx: i16::from_be_bytes(rest[0..2].try_into().ok()?),
                dy: i16::from_be_bytes(rest[2..4].try_into().ok()?),
            }),
            0x05 if rest.len() == 4 => Some(Self::KeyEvent {
                scancode: u16::from_be_bytes(rest[0..2].try_into().ok()?),
                pressed: rest[2] != 0,
                modifiers: rest[3],
            }),
            0x10 if rest.len() >= 14 => {
                let seq = u32::from_be_bytes(rest[0..4].try_into().ok()?);
                let timestamp_us = u64::from_be_bytes(rest[4..12].try_into().ok()?);
                let len = u16::from_be_bytes(rest[12..14].try_into().ok()?) as usize;
                if len > MAX_OPUS_DATAGRAM_BYTES || rest.len() != 14 + len {
                    return None;
                }
                Some(Self::OpusAudioFrame {
                    seq,
                    timestamp_us,
                    payload: rest[14..].to_vec(),
                })
            }
            0x20 if rest.len() == 8 => Some(Self::ClockPing {
                client_us: u64::from_be_bytes(rest[0..8].try_into().ok()?),
            }),
            0x21 if rest.len() == 16 => Some(Self::ClockPong {
                client_us: u64::from_be_bytes(rest[0..8].try_into().ok()?),
                host_us: u64::from_be_bytes(rest[8..16].try_into().ok()?),
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_negotiation_prefers_hevc_then_av1_then_h264() {
        assert_eq!(
            negotiate_codec(
                &[VideoCodec::H264, VideoCodec::Av1, VideoCodec::Hevc],
                &[VideoCodec::H264, VideoCodec::Hevc]
            ),
            Some(VideoCodec::Hevc)
        );
        assert_eq!(
            negotiate_codec(
                &[VideoCodec::H264, VideoCodec::Av1],
                &[VideoCodec::Av1, VideoCodec::H264]
            ),
            Some(VideoCodec::Av1)
        );
    }

    #[test]
    fn media_negotiation_only_grants_capabilities_both_sides_allow() {
        let host = HostMediaCapabilities::default();
        let client = [VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264];

        let full = negotiate_media_stream(&client, true, true, &host).expect("negotiate");
        assert_eq!(full.codec, VideoCodec::Hevc);
        assert_eq!(full.chroma, ChromaFormat::Yuv444);
        assert!(full.hdr10);

        // Client opting out never forces the host to send 4:4:4 / HDR.
        let client_off = negotiate_media_stream(&client, false, false, &host).expect("negotiate");
        assert_eq!(client_off.chroma, ChromaFormat::Yuv420);
        assert!(!client_off.hdr10);

        // Host policy caps what the client asks for.
        let restricted = HostMediaCapabilities {
            allow_chroma_444: false,
            allow_hdr10: false,
            ..HostMediaCapabilities::default()
        };
        let capped = negotiate_media_stream(&client, true, true, &restricted).expect("negotiate");
        assert_eq!(capped.chroma, ChromaFormat::Yuv420);
        assert!(!capped.hdr10);

        // H.264-only sessions cannot claim HDR10.
        let h264_host = HostMediaCapabilities {
            codecs: vec![VideoCodec::H264],
            ..HostMediaCapabilities::default()
        };
        let only_h264 =
            negotiate_media_stream(&client, true, true, &h264_host).expect("negotiate h264");
        assert_eq!(only_h264.codec, VideoCodec::H264);
        assert!(!only_h264.hdr10);

        // No shared codec at all is a hard failure, never a silent fallback.
        let disjoint = HostMediaCapabilities {
            codecs: vec![VideoCodec::Av1],
            ..HostMediaCapabilities::default()
        };
        assert!(negotiate_media_stream(&[VideoCodec::H264], true, true, &disjoint).is_none());
    }

    #[test]
    fn session_permissions_map_from_sharing_and_clamp_requests() {
        assert_eq!(
            SessionPermissions::from_share_permission(SharePermission::ViewOnly),
            SessionPermissions::VIEW
        );
        assert!(!SessionPermissions::from_share_permission(SharePermission::ViewOnly).allows_input());
        assert!(
            SessionPermissions::from_share_permission(SharePermission::Control).allows_input()
        );
        assert_eq!(
            SessionPermissions::from_share_permission(SharePermission::Admin),
            SessionPermissions::ALL
        );

        let granted = SessionPermissions::VIEW.union(SessionPermissions::CLIPBOARD);
        assert!(granted.contains(SessionPermissions::VIEW));
        assert!(!granted.contains(SessionPermissions::INPUT));
        assert_eq!(
            SessionPermissions::ALL.clamp_to(granted),
            granted,
            "a client must never escalate beyond the granted bitmap"
        );
        assert_eq!(granted.without(SessionPermissions::VIEW), SessionPermissions::CLIPBOARD);

        // Every control message that mutates host state must name its capability.
        assert_eq!(
            SessionControlMsg::ClipboardText {
                seq: 1,
                text: String::new()
            }
            .required_permission(),
            Some(SessionPermissions::CLIPBOARD)
        );
        assert_eq!(
            SessionControlMsg::PrivacyMode { enabled: true }.required_permission(),
            Some(SessionPermissions::PRIVACY_MODE)
        );
        assert_eq!(
            SessionControlMsg::SessionPermissions {
                permissions: SessionPermissions::VIEW
            }
            .required_permission(),
            None
        );
    }

    #[test]
    fn input_datagrams_are_flagged_for_permission_checks() {
        assert!(
            DatagramPacket::KeyEvent {
                scancode: 0x1E,
                pressed: true,
                modifiers: 0
            }
            .requires_input_permission()
        );
        assert!(
            DatagramPacket::MouseAbs {
                x_norm: 1,
                y_norm: 2
            }
            .requires_input_permission()
        );
        assert!(
            !DatagramPacket::ClockPing { client_us: 1 }.requires_input_permission(),
            "clock sync must keep working on view-only sessions"
        );
        assert!(
            !DatagramPacket::OpusAudioFrame {
                seq: 1,
                timestamp_us: 1,
                payload: vec![0]
            }
            .requires_input_permission()
        );
    }

    #[test]
    fn frame_header_and_datagram_packets_round_trip() {
        let hdr = VideoFrameHeader {
            frame_id: 42,
            pts_us: 1_234_567,
            codec: VideoCodec::Hevc,
            flags: FRAME_FLAG_IDR | FRAME_FLAG_ENCRYPTED,
            width: 2560,
            height: 1440,
            payload_len: 16_384,
        };
        assert_eq!(VideoFrameHeader::decode(&hdr.encode()), Some(hdr));

        let packets = [
            DatagramPacket::MouseAbs {
                x_norm: 32768,
                y_norm: 16384,
            },
            DatagramPacket::MouseRel { dx: -12, dy: 8 },
            DatagramPacket::MouseButton {
                button: 0,
                pressed: true,
            },
            DatagramPacket::MouseWheel { dx: 0, dy: -120 },
            DatagramPacket::KeyEvent {
                scancode: 0x1E,
                pressed: true,
                modifiers: 0x12,
            },
            DatagramPacket::OpusAudioFrame {
                seq: 7,
                timestamp_us: 99_000,
                payload: vec![0xAA, 0xBB, 0xCC],
            },
            DatagramPacket::ClockPing { client_us: 1000 },
            DatagramPacket::ClockPong {
                client_us: 1000,
                host_us: 2500,
            },
        ];
        for pkt in packets {
            assert_eq!(DatagramPacket::decode(&pkt.encode()), Some(pkt));
        }
    }

    #[test]
    fn mask_round_trips_including_capability_bits() {
        let caps = HostMediaCapabilities::from_mask(
            CODEC_MASK_H264 | CODEC_MASK_HEVC | CODEC_MASK_ALLOW_CHROMA_444,
            120,
            5,
        );
        assert_eq!(
            caps.codecs,
            vec![VideoCodec::Hevc, VideoCodec::H264],
            "HEVC is preferred over H.264 when both are present"
        );
        assert!(caps.allow_chroma_444);
        assert!(!caps.allow_hdr10, "the HDR bit was not set");
        assert_eq!(caps.to_mask(), CODEC_MASK_H264 | CODEC_MASK_HEVC | CODEC_MASK_ALLOW_CHROMA_444);

        // A mask with no codec bit at all must still yield a usable set rather than nothing.
        let empty = HostMediaCapabilities::from_mask(0, 60, 0);
        assert_eq!(empty.codecs, vec![VideoCodec::Hevc, VideoCodec::H264]);
        assert_eq!(empty.default_static_fps, 1, "static fps is clamped to at least 1");
    }

    #[test]
    fn policy_verdict_caps_capabilities_without_producing_an_empty_codec_set() {
        let base = HostMediaCapabilities::default();

        let no_av1 = base.apply_policy(&["av1".into()], false, false, 144);
        assert!(!no_av1.codecs.contains(&VideoCodec::Av1));
        assert!(no_av1.codecs.contains(&VideoCodec::Hevc));
        assert!(no_av1.allow_chroma_444);
        assert_eq!(no_av1.max_fps, 144);

        let legacy = base.apply_policy(
            &["av1".into(), "hevc".into()],
            true,
            true,
            60,
        );
        assert_eq!(legacy.codecs, vec![VideoCodec::H264]);
        assert!(!legacy.allow_chroma_444);
        assert!(!legacy.allow_hdr10);
        assert_eq!(legacy.max_fps, 60);

        // Disabling every codec must not leave the host unable to stream.
        let impossible = base.apply_policy(
            &["av1".into(), "hevc".into(), "h264".into()],
            false,
            false,
            0,
        );
        assert_eq!(impossible.codecs.len(), 3);
        assert_eq!(impossible.max_fps, base.max_fps, "max_fps 0 means keep the current cap");
    }

    #[test]
    fn clipboard_file_offer_accepts_entries_alias_and_preserves_remote_path() {
        let raw = r#"{ "type": "clipboard_file_offer", "offer_id": "offer-42", "entries": [{ "name": "a.txt", "size": 10, "remote_path": "/tmp/a.txt" }] }"#;
        let msg: SessionControlMsg = serde_json::from_str(raw).expect("deserialize clipboard_file_offer");
        match msg {
            SessionControlMsg::ClipboardFileOffer { offer_id, files, .. } => {
                assert_eq!(offer_id, "offer-42");
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].name, "a.txt");
                assert_eq!(files[0].size, 10);
                assert_eq!(files[0].remote_path, "/tmp/a.txt");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn session_control_messages_round_trip_including_permissions_and_images() {
        let png = [0x89u8, b'P', b'N', b'G'];
        let msgs = [
            SessionControlMsg::ClipboardText {
                seq: 1,
                text: "hello 剪贴板".into(),
            },
            SessionControlMsg::ClipboardImage {
                seq: 2,
                mime: "image/png".into(),
                width: 1920,
                height: 1080,
                data_base64: "iVBORw0K".into(),
            },
            SessionControlMsg::SessionPermissions {
                permissions: SessionPermissions::VIEW.union(SessionPermissions::INPUT),
            },
            SessionControlMsg::PermissionRevoked {
                permission: SessionPermissions::INPUT,
                reason: "host_revoked".into(),
            },
            SessionControlMsg::RequestKeyframe {
                reason: "vt_decode_err".into(),
            },
            SessionControlMsg::ReconfigureStream {
                width: 2560,
                height: 1440,
                fps: 144,
                bitrate_kbps: 30_000,
                display_index: Some(1),
            },
            SessionControlMsg::DisplayList {
                displays: vec![DisplayDescriptor {
                    index: 0,
                    name: "Display 1".into(),
                    width: 2560,
                    height: 1440,
                    refresh_hz: 165,
                    is_primary: true,
                }],
                active_index: 0,
            },
            SessionControlMsg::CursorShape {
                shape: CursorShapeKind::IBeam,
            },
            SessionControlMsg::AudioConfig { enabled: true },
            SessionControlMsg::PrivacyMode { enabled: false },
            SessionControlMsg::SendSas,
            SessionControlMsg::VirtualDisplayToggle {
                enabled: true,
                width: 1920,
                height: 1080,
                refresh_hz: 60,
            },
        ];
        assert_eq!(
            SessionControlMsg::SendSas.required_permission(),
            Some(SessionPermissions::INPUT)
        );
        assert_eq!(
            SessionControlMsg::VirtualDisplayToggle {
                enabled: true,
                width: 1920,
                height: 1080,
                refresh_hz: 60,
            }
            .required_permission(),
            Some(SessionPermissions::VIEW)
        );
        for msg in msgs {
            let json = serde_json::to_vec(&msg).expect("serialize control msg");
            let back: SessionControlMsg = serde_json::from_slice(&json).expect("deserialize");
            assert_eq!(back, msg);
        }
        assert_eq!(png.len(), 4);

        // Permissions travel as a bare integer so the bitmap can grow without breaking peers.
        let json = serde_json::to_vec(&SessionControlMsg::SessionPermissions {
            permissions: SessionPermissions::ALL,
        })
        .expect("serialize permissions");
        assert_eq!(
            String::from_utf8(json).expect("utf8"),
            r#"{"type":"session_permissions","permissions":127}"#
        );
    }
}
