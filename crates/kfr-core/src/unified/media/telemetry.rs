use std::{
    collections::{HashMap, VecDeque},
    sync::OnceLock,
    time::Instant,
};

use crate::extensions::telemetry::{
    FrameLatencyBreakdown, FrameTimingStats, JankCause, classify_jank_cause,
};

const SAMPLE_CAPACITY: usize = 128;
const PENDING_CAPACITY: usize = 64;

pub(crate) fn timing_now_us() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    // Instant 使用系统单调时钟；保留 0 表示未采集的时间戳。
    ORIGIN.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1
}

pub(crate) struct SessionTiming {
    capture: VecDeque<u64>,
    encode: VecDeque<u64>,
    packetize: VecDeque<u64>,
    pacer: VecDeque<u64>,
    recv_assembly: VecDeque<u64>,
    decode: VecDeque<u64>,
    render: VecDeque<u64>,
    accepted: u32,
    dropped: u32,
    last_jank: JankCause,
}

impl Default for SessionTiming {
    fn default() -> Self {
        Self {
            capture: VecDeque::new(),
            encode: VecDeque::new(),
            packetize: VecDeque::new(),
            pacer: VecDeque::new(),
            recv_assembly: VecDeque::new(),
            decode: VecDeque::new(),
            render: VecDeque::new(),
            accepted: 0,
            dropped: 0,
            last_jank: JankCause::Transport,
        }
    }
}

impl SessionTiming {
    pub(crate) fn record_host_frame(
        &mut self,
        capture_us: u64,
        encode_us: u64,
        packetize_us: u64,
        pacer_us: u64,
    ) {
        record_sample(&mut self.capture, capture_us);
        record_sample(&mut self.encode, encode_us);
        record_sample(&mut self.packetize, packetize_us);
        record_sample(&mut self.pacer, pacer_us);
        self.record_accepted(FrameLatencyBreakdown {
            capture_us,
            encode_us: encode_us.saturating_add(packetize_us),
            jitter_us: pacer_us,
            ..Default::default()
        });
    }

    pub(crate) fn record_client_frame(
        &mut self,
        recv_us: u64,
        assembly_us: u64,
        decode_us: u64,
        render_us: u64,
    ) {
        let recv_assembly_us = elapsed_us(recv_us, assembly_us);
        record_sample(&mut self.recv_assembly, recv_assembly_us);
        record_sample(&mut self.decode, decode_us);
        record_sample(&mut self.render, render_us);
        self.record_accepted(FrameLatencyBreakdown {
            jitter_us: recv_assembly_us,
            decode_us,
            render_us,
            ..Default::default()
        });
    }

    pub(crate) fn record_host_timing(&mut self, timing: &FrameTimingStats) {
        self.record_host_frame(
            elapsed_us(timing.capture_start_us, timing.capture_done_us),
            elapsed_us(timing.encode_start_us, timing.encode_done_us),
            elapsed_us(timing.encode_done_us, timing.packetize_done_us),
            elapsed_us(timing.packetize_done_us, timing.pacer_exit_us),
        );
    }

    pub(crate) fn record_dropped(&mut self, count: u32) {
        if count != 0 {
            self.dropped = self.dropped.saturating_add(count);
            self.last_jank = JankCause::FrameLoss;
        }
    }

    pub(crate) fn snapshot_json(&self) -> String {
        serde_json::json!({
            "samples": (self.accepted as usize).min(SAMPLE_CAPACITY),
            "accepted": self.accepted,
            "dropped": self.dropped,
            "capture": percentiles(&self.capture),
            "encode": percentiles(&self.encode),
            "packetize": percentiles(&self.packetize),
            "pacer": percentiles(&self.pacer),
            "recv_to_assembly": percentiles(&self.recv_assembly),
            "decode": percentiles(&self.decode),
            "render": percentiles(&self.render),
            "network": percentiles(&VecDeque::new()),
            "e2e": percentiles(&VecDeque::new()),
            "last_jank": format!("{:?}", self.last_jank),
            "e2e_available": false,
        })
        .to_string()
    }

    fn record_accepted(&mut self, breakdown: FrameLatencyBreakdown) {
        self.accepted = self.accepted.saturating_add(1);
        self.last_jank = classify_jank_cause(&breakdown, 0);
    }
}

#[derive(Default)]
pub(super) struct ClientTiming {
    pub(super) session: SessionTiming,
    pending: HashMap<u64, FrameTimingStats>,
    arrival_order: VecDeque<u64>,
}

impl ClientTiming {
    pub(super) fn record_received(
        &mut self,
        frame_id: u64,
        recv_first_pkt_us: u64,
        assembly_done_us: u64,
    ) {
        self.arrival_order.retain(|&id| id != frame_id);
        if self.pending.remove(&frame_id).is_some() {
            self.session.record_dropped(1);
        }
        if self.pending.len() == PENDING_CAPACITY
            && let Some(oldest) = self.arrival_order.pop_front()
        {
            self.pending.remove(&oldest);
            self.session.record_dropped(1);
        }
        self.pending.insert(
            frame_id,
            FrameTimingStats {
                frame_index: frame_id,
                recv_first_pkt_us,
                assembly_done_us,
                ..Default::default()
            },
        );
        self.arrival_order.push_back(frame_id);
    }

    pub(super) fn report_present(
        &mut self,
        frame_id: u64,
        decode_start_us: u64,
        decode_done_us: u64,
        present_done_us: u64,
    ) -> i32 {
        let Some(timing) = self.pending.get_mut(&frame_id) else {
            return -1;
        };
        if ![
            timing.assembly_done_us,
            decode_start_us,
            decode_done_us,
            present_done_us,
            timing_now_us(),
        ]
        .is_sorted()
        {
            return -6;
        }
        timing.decode_start_us = decode_start_us;
        timing.decode_done_us = decode_done_us;
        timing.present_done_us = present_done_us;
        self.session.record_client_frame(
            timing.recv_first_pkt_us,
            timing.assembly_done_us,
            elapsed_us(timing.decode_start_us, timing.decode_done_us),
            elapsed_us(timing.decode_done_us, timing.present_done_us),
        );
        self.pending.remove(&frame_id);
        self.arrival_order.retain(|&id| id != frame_id);
        0
    }
}

fn elapsed_us(start: u64, end: u64) -> u64 {
    if start == 0 {
        0
    } else {
        end.saturating_sub(start)
    }
}

fn record_sample(samples: &mut VecDeque<u64>, value: u64) {
    if samples.len() == SAMPLE_CAPACITY {
        samples.pop_front();
    }
    samples.push_back(value);
}

fn percentiles(samples: &VecDeque<u64>) -> serde_json::Value {
    let mut values: Vec<_> = samples.iter().copied().collect();
    values.sort_unstable();
    let [p50, p90, p99] = [50, 90, 99].map(|percent| {
        if values.is_empty() {
            0
        } else {
            values[(values.len() * percent).div_ceil(100) - 1]
        }
    });
    serde_json::json!({"p50": p50, "p90": p90, "p99": p99})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn snapshot(timing: &SessionTiming) -> Value {
        serde_json::from_str(&timing.snapshot_json()).unwrap()
    }

    #[test]
    fn session_timing_empty_window_reports_zero_without_e2e() {
        let value = snapshot(&SessionTiming::default());
        assert_eq!(value["samples"], 0);
        assert_eq!(value["e2e_available"], false);
        for stage in [
            "capture",
            "encode",
            "packetize",
            "pacer",
            "recv_to_assembly",
            "decode",
            "render",
            "network",
            "e2e",
        ] {
            assert_eq!(value[stage], json!({"p50": 0, "p90": 0, "p99": 0}));
        }
    }

    #[test]
    fn session_timing_single_sample_reports_each_stage() {
        let mut timing = SessionTiming::default();
        timing.record_host_frame(500, 1000, 100, 300);
        let value = snapshot(&timing);
        assert_eq!(value["samples"], 1);
        for (stage, us) in [
            ("capture", 500),
            ("encode", 1000),
            ("packetize", 100),
            ("pacer", 300),
        ] {
            assert_eq!(value[stage], json!({"p50": us, "p90": us, "p99": us}));
        }
        assert_eq!(value["last_jank"], "Encode");
        let mut timing = SessionTiming::default();
        timing.record_client_frame(100, 700, 900, 300);
        let value = snapshot(&timing);
        for (stage, us) in [("recv_to_assembly", 600), ("decode", 900), ("render", 300)] {
            assert_eq!(value[stage], json!({"p50": us, "p90": us, "p99": us}));
        }
        assert_eq!(value["last_jank"], "Decode");
    }

    #[test]
    fn session_timing_percentiles_use_nearest_rank_and_evict_oldest() {
        let mut timing = SessionTiming::default();
        for i in 1..=130 {
            timing.record_host_frame(i, 0, 0, 0);
        }
        let value = snapshot(&timing);
        assert_eq!(value["samples"], 128);
        assert_eq!(value["accepted"], 130);
        assert_eq!(value["capture"], json!({"p50": 66, "p90": 118, "p99": 129}));
        assert_eq!(value["last_jank"], "Capture");
    }

    #[test]
    fn session_timing_jank_uses_dominant_stage_or_loss() {
        let mut timing = SessionTiming::default();
        timing.record_host_frame(3, 5, 4, 20);
        assert_eq!(snapshot(&timing)["last_jank"], "Transport");
        timing.record_client_frame(100, 105, 6, 30);
        assert_eq!(snapshot(&timing)["last_jank"], "Render");
        timing.record_dropped(1);
        assert_eq!(snapshot(&timing)["last_jank"], "FrameLoss");
    }

    #[test]
    fn client_timing_evicts_oldest_arrival_and_consumes_reports_once() {
        let mut timing = ClientTiming::default();
        for id in (1..=65).rev() {
            let now = timing_now_us();
            timing.record_received(id, now, now);
        }
        let now = timing_now_us();
        assert_eq!(timing.report_present(65, now, now, now), -1);
        assert_eq!(timing.report_present(1, 0, now, now), -6);
        assert_eq!(timing.report_present(1, now, now, now), 0);
        assert_eq!(timing.report_present(1, now, now, now), -1);
        let value = snapshot(&timing.session);
        assert_eq!(value["samples"], 1);
        assert_eq!(value["dropped"], 1);
    }
}
