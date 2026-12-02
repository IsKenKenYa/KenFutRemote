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
}
