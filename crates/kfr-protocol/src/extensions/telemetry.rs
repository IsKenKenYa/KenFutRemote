//! Placeholder (M2+): Per-frame 11-timestamp monotonic telemetry and 6-stage jank attribution
//! (`Capture / Encode / Transport / Decode / Render / FrameLoss`).

use serde::{Deserialize, Serialize};

/// Monotonic microsecond timestamps across host send (6) and client receive/present (5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameTimingStats {
    pub frame_index: u64,
    pub capture_start_us: u64,
    pub capture_done_us: u64,
    pub encode_start_us: u64,
    pub encode_done_us: u64,
    pub packetize_done_us: u64,
    pub pacer_exit_us: u64,
    pub recv_first_pkt_us: u64,
    pub assembly_done_us: u64,
    pub decode_start_us: u64,
    pub decode_done_us: u64,
    pub present_done_us: u64,
    pub frames_dropped_before: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JankCause {
    Capture,
    Encode,
    Transport,
    Decode,
    Render,
    FrameLoss,
}
