// SPDX-License-Identifier: AGPL-3.0-only
// Shared L3 TCP/TLS 443 relay fallback wire frame protocol used by both `kfr-core` and `kfr-server`.

/// 单帧最大负载上限（4 MiB），防止恶意超长帧耗尽内存。
pub const MAX_FALLBACK_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// 一次性中转票据十六进制字符串长度（32 字节 = 64 hex 字符）。
pub const TICKET_HEX_LEN: usize = 64;
/// 帧头固定长度：4 字节大端负载长度 + 1 字节帧类型。
pub const FRAME_HEADER_LEN: usize = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum FallbackFrameKind {
    Control = 0,
    Video = 1,
    Audio = 2,
    Input = 3,
}

impl FallbackFrameKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Control),
            1 => Some(Self::Video),
            2 => Some(Self::Audio),
            3 => Some(Self::Input),
            _ => None,
        }
    }
}

pub fn encode_frame_header(kind: FallbackFrameKind, payload_len: usize) -> Option<[u8; FRAME_HEADER_LEN]> {
    if payload_len > MAX_FALLBACK_FRAME_BYTES {
        return None;
    }
    let mut header = [0u8; FRAME_HEADER_LEN];
    header[..4].copy_from_slice(&(payload_len as u32).to_be_bytes());
    header[4] = kind as u8;
    Some(header)
}

pub fn decode_frame_header(header: [u8; FRAME_HEADER_LEN]) -> Option<(FallbackFrameKind, usize)> {
    let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > MAX_FALLBACK_FRAME_BYTES {
        return None;
    }
    let kind = FallbackFrameKind::from_u8(header[4])?;
    Some((kind, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_header_round_trips_and_rejects_oversized_or_unknown_kind() {
        let hdr = encode_frame_header(FallbackFrameKind::Video, 1024).expect("valid header");
        assert_eq!(decode_frame_header(hdr), Some((FallbackFrameKind::Video, 1024)));
        assert!(encode_frame_header(FallbackFrameKind::Control, MAX_FALLBACK_FRAME_BYTES + 1).is_none());
        let bad_kind = [0, 0, 0, 10, 99];
        assert!(decode_frame_header(bad_kind).is_none());
    }
}
