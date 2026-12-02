//! Single-QUIC native media protocol (`kfr-media-v1`) shared by Windows and macOS:
//! - Control bi-stream: capability negotiation (`HEVC -> AV1 -> H.264`), static-desktop FPS, E2EE key exchange
//! - Per-frame uni-streams: 26-byte binary `VideoFrameHeader` + raw Annex-B H.264/HEVC or AV1 OBU bytes
//! - RFC 9221 `QUIC DATAGRAM`: compact binary input events (abs/rel mouse, keyboard w/ Ctrl<->Cmd) + Opus 48kHz stereo audio + clock sync

use serde::{Deserialize, Serialize};

use crate::stream::{ChromaFormat, VideoCodec};

pub const MEDIA_ALPN: &[u8] = b"kfr-media-v1";
pub const UNIFIED_ALPN: &[u8] = b"kfr-unified-v1";
pub const DEFAULT_MEDIA_PORT: u16 = 52_888;
pub const VIDEO_FRAME_HEADER_LEN: usize = 26;
pub const MAX_VIDEO_FRAME_BYTES: usize = 8 * 1024 * 1024; // 8 MiB hard bound per frame
pub const MAX_OPUS_DATAGRAM_BYTES: usize = 1200;
pub const MAX_CONTROL_MSG_BYTES: usize = 256 * 1024; // 256 KiB bound for clipboard/control JSON

pub const AUDIO_CODEC_OPUS: u8 = 0x00;
pub const AUDIO_CODEC_IMA_ADPCM_48K_STEREO: u8 = 0x01;
pub const AUDIO_CODEC_PCM16_48K_STEREO: u8 = 0x02;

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

/// Reliable E2EE control-channel messages exchanged over the dedicated `kfr-media-v1` control stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionControlMsg {
    /// Bidirectional UTF-8 clipboard sync (loop-guarded by sequence & content hash on endpoints).
    ClipboardText { seq: u64, text: String },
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
}

/// Pure-Rust 4:1 IMA-ADPCM encoder/decoder for 48 kHz interleaved stereo PCM16 (10 ms = 480 frames -> 488 bytes),
/// enabling zero-dependency cross-platform low-latency audio inside a single 1200-byte QUIC DATAGRAM.
const IMA_INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

fn ima_encode_sample(sample: i16, predictor: &mut i32, step_index: &mut i32) -> u8 {
    let step = IMA_STEP_TABLE[*step_index as usize];
    let mut diff = i32::from(sample) - *predictor;
    let mut nibble: u8 = 0;
    if diff < 0 {
        nibble = 8;
        diff = -diff;
    }
    let mut vpdiff = step >> 3;
    if diff >= step {
        nibble |= 4;
        diff -= step;
        vpdiff += step;
    }
    if diff >= (step >> 1) {
        nibble |= 2;
        diff -= step >> 1;
        vpdiff += step >> 1;
    }
    if diff >= (step >> 2) {
        nibble |= 1;
        vpdiff += step >> 2;
    }
    if (nibble & 8) != 0 {
        *predictor -= vpdiff;
    } else {
        *predictor += vpdiff;
    }
    *predictor = (*predictor).clamp(-32_768, 32_767);
    *step_index = (*step_index + i32::from(IMA_INDEX_TABLE[nibble as usize])).clamp(0, 88);
    nibble
}

fn ima_decode_sample(nibble: u8, predictor: &mut i32, step_index: &mut i32) -> i16 {
    let step = IMA_STEP_TABLE[*step_index as usize];
    let mut vpdiff = step >> 3;
    if (nibble & 4) != 0 {
        vpdiff += step;
    }
    if (nibble & 2) != 0 {
        vpdiff += step >> 1;
    }
    if (nibble & 1) != 0 {
        vpdiff += step >> 2;
    }
    if (nibble & 8) != 0 {
        *predictor -= vpdiff;
    } else {
        *predictor += vpdiff;
    }
    *predictor = (*predictor).clamp(-32_768, 32_767);
    *step_index = (*step_index + i32::from(IMA_INDEX_TABLE[(nibble & 0x0F) as usize])).clamp(0, 88);
    *predictor as i16
}

/// Encodes interleaved stereo PCM16 (`[L0, R0, L1, R1, ...]`) into a self-contained packet
/// prefixed with `[AUDIO_CODEC_IMA_ADPCM_48K_STEREO, predL(2), idxL(1), predR(2), idxR(1), nibbles...]`.
pub fn encode_stereo_pcm16_adpcm(interleaved_pcm: &[i16]) -> Vec<u8> {
    let frames = interleaved_pcm.len() / 2;
    if frames == 0 {
        return Vec::new();
    }
    let mut pred_l = i32::from(interleaved_pcm[0]);
    let mut pred_r = i32::from(interleaved_pcm[1]);
    let mut idx_l: i32 = 24;
    let mut idx_r: i32 = 24;

    let mut out = Vec::with_capacity(7 + frames);
    out.push(AUDIO_CODEC_IMA_ADPCM_48K_STEREO);
    out.extend_from_slice(&(pred_l as i16).to_le_bytes());
    out.push(idx_l as u8);
    out.extend_from_slice(&(pred_r as i16).to_le_bytes());
    out.push(idx_r as u8);

    for f in 1..frames {
        let nl = ima_encode_sample(interleaved_pcm[f * 2], &mut pred_l, &mut idx_l);
        let nr = ima_encode_sample(interleaved_pcm[f * 2 + 1], &mut pred_r, &mut idx_r);
        out.push((nl & 0x0F) | ((nr & 0x0F) << 4));
    }
    out
}

/// Decodes a packet produced by `encode_stereo_pcm16_adpcm` back into interleaved stereo PCM16.
pub fn decode_stereo_adpcm_to_pcm16(packet: &[u8]) -> Option<Vec<i16>> {
    if packet.len() < 7 || packet[0] != AUDIO_CODEC_IMA_ADPCM_48K_STEREO {
        return None;
    }
    let mut pred_l = i32::from(i16::from_le_bytes([packet[1], packet[2]]));
    let mut idx_l = i32::from(packet[3].min(88));
    let mut pred_r = i32::from(i16::from_le_bytes([packet[4], packet[5]]));
    let mut idx_r = i32::from(packet[6].min(88));

    let extra_frames = packet.len() - 7;
    let mut out = Vec::with_capacity((extra_frames + 1) * 2);
    out.push(pred_l as i16);
    out.push(pred_r as i16);
    for &byte in &packet[7..] {
        let sl = ima_decode_sample(byte & 0x0F, &mut pred_l, &mut idx_l);
        let sr = ima_decode_sample((byte >> 4) & 0x0F, &mut pred_r, &mut idx_r);
        out.push(sl);
        out.push(sr);
    }
    Some(out)
}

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
    pub e2ee_x25519_pub_hex: Option<String>,
    pub reason: Option<String>,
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
    fn session_control_messages_and_stereo_adpcm_round_trip() {
        let msgs = [
            SessionControlMsg::ClipboardText {
                seq: 1,
                text: "hello 剪贴板".into(),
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
        ];
        for msg in msgs {
            let json = serde_json::to_vec(&msg).expect("serialize control msg");
            let back: SessionControlMsg = serde_json::from_slice(&json).expect("deserialize");
            assert_eq!(back, msg);
        }

        // 10 ms at 48 kHz stereo = 480 frames = 960 i16 samples -> 486 bytes (< 1200-byte QUIC DATAGRAM!)
        let mut pcm = Vec::with_capacity(480 * 2);
        for i in 0..480 {
            let t = i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0;
            let s = (t.sin() * 12_000.0) as i16;
            pcm.push(s);
            pcm.push(-s);
        }
        let encoded = encode_stereo_pcm16_adpcm(&pcm);
        assert_eq!(encoded.len(), 7 + 479);
        assert!(encoded.len() <= MAX_OPUS_DATAGRAM_BYTES);
        let decoded = decode_stereo_adpcm_to_pcm16(&encoded).expect("decode adpcm");
        assert_eq!(decoded.len(), pcm.len());
        let max_err = pcm
            .iter()
            .zip(decoded.iter())
            .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
            .max()
            .unwrap_or(0);
        assert!(max_err < 1200, "unexpected ADPCM distortion: {max_err}");
    }
}
