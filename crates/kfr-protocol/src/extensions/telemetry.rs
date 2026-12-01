//! Per-frame latency and rolling statistics for stream diagnostics.

use serde::{Deserialize, Serialize};

/// Monotonic microsecond timestamps in the host (first six) and client (last
/// five) clock domains. Zero indicates an unavailable timestamp.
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameLatencyBreakdown {
    pub capture_us: u64,
    pub encode_us: u64,
    pub network_us: u64,
    pub jitter_us: u64,
    pub decode_us: u64,
    pub render_us: u64,
    pub total_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatencyPercentiles {
    pub sample_count: usize,
    pub p50: FrameLatencyBreakdown,
    pub p90: FrameLatencyBreakdown,
    pub p95: FrameLatencyBreakdown,
    pub p99: FrameLatencyBreakdown,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_timing_and_latency_keep_distinct_wire_fields() {
        let timestamps = FrameTimingStats {
            frame_index: 42,
            capture_start_us: 101,
            capture_done_us: 102,
            encode_start_us: 103,
            encode_done_us: 104,
            packetize_done_us: 105,
            pacer_exit_us: 106,
            recv_first_pkt_us: 207,
            assembly_done_us: 208,
            decode_start_us: 209,
            decode_done_us: 210,
            present_done_us: 211,
            frames_dropped_before: 2,
        };
        let value = serde_json::to_value(timestamps).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 13);
        assert_eq!(value["pacer_exit_us"], 106);
        assert_eq!(value["recv_first_pkt_us"], 207);
        assert_eq!(
            serde_json::from_value::<FrameTimingStats>(value).unwrap(),
            timestamps
        );

        let stats = LatencyPercentiles {
            sample_count: 5,
            p50: FrameLatencyBreakdown::default(),
            p90: FrameLatencyBreakdown {
                encode_us: 6,
                total_us: 16,
                ..Default::default()
            },
            p95: FrameLatencyBreakdown {
                jitter_us: 8,
                total_us: 20,
                ..Default::default()
            },
            p99: FrameLatencyBreakdown {
                network_us: 14,
                total_us: 34,
                ..Default::default()
            },
        };
        let value = serde_json::to_value(stats).unwrap();
        assert_eq!(value["p90"]["encode_us"], 6);
        assert_eq!(value["p95"]["jitter_us"], 8);
        assert_eq!(value["p99"]["network_us"], 14);
        assert_eq!(
            serde_json::from_value::<LatencyPercentiles>(value).unwrap(),
            stats
        );
    }
}
