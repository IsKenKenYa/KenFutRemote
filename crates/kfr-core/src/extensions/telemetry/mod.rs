//! Frame timing attribution and bounded rolling latency statistics.

use std::collections::VecDeque;
use std::num::NonZeroUsize;

pub use kfr_protocol::extensions::telemetry::{
    FrameLatencyBreakdown, FrameTimingStats, JankCause, LatencyPercentiles,
};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TimingError {
    #[error("frame timing is missing a timestamp")]
    MissingTimestamp,
    #[error("frame timestamps go backwards within a clock domain")]
    InvalidOrder,
    #[error("aligned client receive timestamp precedes host send")]
    InvalidClockAlignment,
    #[error("frame latency exceeds the microsecond counter range")]
    Overflow,
}

/// Add `host_to_client_offset_us` to a host timestamp to express it in the
/// client clock domain. The caller supplies the offset measured for the session.
///
/// Encode includes the wait for the encoder and packetization. Jitter includes
/// time queued in the host pacer, client packet assembly and wait for decoding.
/// These assignments make the six stages add up to capture-to-present time.
pub fn frame_latency(
    timing: &FrameTimingStats,
    host_to_client_offset_us: i64,
) -> Result<FrameLatencyBreakdown, TimingError> {
    let host = [
        timing.capture_start_us,
        timing.capture_done_us,
        timing.encode_start_us,
        timing.encode_done_us,
        timing.packetize_done_us,
        timing.pacer_exit_us,
    ];
    let client = [
        timing.recv_first_pkt_us,
        timing.assembly_done_us,
        timing.decode_start_us,
        timing.decode_done_us,
        timing.present_done_us,
    ];
    if host.contains(&0) || client.contains(&0) {
        return Err(TimingError::MissingTimestamp);
    }
    if !host.is_sorted() || !client.is_sorted() {
        return Err(TimingError::InvalidOrder);
    }

    let offset = i128::from(host_to_client_offset_us);
    let network =
        i128::from(timing.recv_first_pkt_us) - (i128::from(timing.pacer_exit_us) + offset);
    if network < 0 {
        return Err(TimingError::InvalidClockAlignment);
    }
    let total = i128::from(timing.present_done_us) - (i128::from(timing.capture_start_us) + offset);
    let total_us = u64::try_from(total).map_err(|_| TimingError::Overflow)?;
    // Each term is nonnegative and no larger than the validated total.
    let network_us = network as u64;
    let jitter_us = (timing.pacer_exit_us - timing.packetize_done_us)
        + (timing.decode_start_us - timing.recv_first_pkt_us);

    Ok(FrameLatencyBreakdown {
        capture_us: timing.capture_done_us - timing.capture_start_us,
        encode_us: timing.packetize_done_us - timing.capture_done_us,
        network_us,
        jitter_us,
        decode_us: timing.decode_done_us - timing.decode_start_us,
        render_us: timing.present_done_us - timing.decode_done_us,
        total_us,
    })
}

/// Attributes a slow or dropped frame to its primary bottleneck stage for OSD diagnostics.
pub fn classify_jank_cause(
    breakdown: &FrameLatencyBreakdown,
    frames_dropped_before: u32,
) -> JankCause {
    if frames_dropped_before > 0 {
        return JankCause::FrameLoss;
    }
    let stages = [
        (breakdown.capture_us, JankCause::Capture),
        (breakdown.encode_us, JankCause::Encode),
        (
            breakdown.network_us.saturating_add(breakdown.jitter_us),
            JankCause::Transport,
        ),
        (breakdown.decode_us, JankCause::Decode),
        (breakdown.render_us, JankCause::Render),
    ];
    stages
        .into_iter()
        .max_by_key(|(us, _)| *us)
        .map(|(_, cause)| cause)
        .unwrap_or(JankCause::Transport)
}

#[derive(Debug)]
pub struct RollingTelemetry {
    capacity: NonZeroUsize,
    samples: VecDeque<FrameLatencyBreakdown>,
}

impl RollingTelemetry {
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            capacity,
            samples: VecDeque::new(),
        }
    }

    /// Records a valid frame and evicts the oldest frame when the window is full.
    pub fn record(
        &mut self,
        timing: &FrameTimingStats,
        host_to_client_offset_us: i64,
    ) -> Result<FrameLatencyBreakdown, TimingError> {
        let sample = frame_latency(timing, host_to_client_offset_us)?;
        if self.samples.len() == self.capacity.get() {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        Ok(sample)
    }

    /// Calculates nearest-rank percentiles independently for each latency field.
    pub fn percentiles(&self) -> Option<LatencyPercentiles> {
        let count = self.samples.len();
        if count == 0 {
            return None;
        }

        let ranks =
            [50, 90, 95, 99].map(|percent| ((count as u128 * percent).div_ceil(100) - 1) as usize);
        let mut values = Vec::with_capacity(count);
        let mut measure = |field: fn(&FrameLatencyBreakdown) -> u64| {
            values.clear();
            values.extend(self.samples.iter().map(field));
            values.sort_unstable();
            ranks.map(|rank| values[rank])
        };
        let capture = measure(|sample| sample.capture_us);
        let encode = measure(|sample| sample.encode_us);
        let network = measure(|sample| sample.network_us);
        let jitter = measure(|sample| sample.jitter_us);
        let decode = measure(|sample| sample.decode_us);
        let render = measure(|sample| sample.render_us);
        let total = measure(|sample| sample.total_us);
        let [p50, p90, p95, p99] = [0, 1, 2, 3].map(|index| FrameLatencyBreakdown {
            capture_us: capture[index],
            encode_us: encode[index],
            network_us: network[index],
            jitter_us: jitter[index],
            decode_us: decode[index],
            render_us: render[index],
            total_us: total[index],
        });
        Some(LatencyPercentiles {
            sample_count: count,
            p50,
            p90,
            p95,
            p99,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing() -> FrameTimingStats {
        FrameTimingStats {
            frame_index: 1,
            capture_start_us: 1_000,
            capture_done_us: 1_002,
            encode_start_us: 1_003,
            encode_done_us: 1_006,
            packetize_done_us: 1_008,
            pacer_exit_us: 1_011,
            recv_first_pkt_us: 116,
            assembly_done_us: 120,
            decode_start_us: 122,
            decode_done_us: 129,
            present_done_us: 137,
            frames_dropped_before: 0,
        }
    }

    #[test]
    fn aligns_host_and_client_and_accounts_for_every_interval() {
        let expected = FrameLatencyBreakdown {
            capture_us: 2,
            encode_us: 6,
            network_us: 5,
            jitter_us: 9,
            decode_us: 7,
            render_us: 8,
            total_us: 37,
        };
        assert_eq!(frame_latency(&timing(), -900), Ok(expected));
        let mut shifted = timing();
        shifted.recv_first_pkt_us += 1_000;
        shifted.assembly_done_us += 1_000;
        shifted.decode_start_us += 1_000;
        shifted.decode_done_us += 1_000;
        shifted.present_done_us += 1_000;
        assert_eq!(frame_latency(&shifted, 100), Ok(expected));
    }

    #[test]
    fn rejects_missing_reversed_unaligned_and_overflowing_frames() {
        let mut frame = timing();
        frame.encode_start_us = 0;
        assert_eq!(
            frame_latency(&frame, -900),
            Err(TimingError::MissingTimestamp)
        );
        frame.encode_start_us = 1_007;
        assert_eq!(frame_latency(&frame, -900), Err(TimingError::InvalidOrder));

        let mut frame = timing();
        frame.assembly_done_us = 123;
        assert_eq!(frame_latency(&frame, -900), Err(TimingError::InvalidOrder));
        assert_eq!(
            frame_latency(&timing(), -894),
            Err(TimingError::InvalidClockAlignment)
        );
        assert_eq!(frame_latency(&timing(), -895).unwrap().network_us, 0);

        let mut frame = timing();
        frame.present_done_us = u64::MAX;
        assert_eq!(frame_latency(&frame, -1_001), Err(TimingError::Overflow));
    }

    #[test]
    fn computes_nearest_rank_percentiles_and_evicts_only_after_valid_frames() {
        let mut rolling = RollingTelemetry::new(NonZeroUsize::new(20).unwrap());
        assert_eq!(rolling.percentiles(), None);
        for extra_render in 0..20 {
            let mut frame = timing();
            frame.present_done_us += extra_render;
            rolling.record(&frame, -900).unwrap();
        }
        let stats = rolling.percentiles().unwrap();
        assert_eq!(stats.sample_count, 20);
        assert_eq!(
            [
                stats.p50.render_us,
                stats.p90.render_us,
                stats.p95.render_us,
                stats.p99.render_us
            ],
            [17, 25, 26, 27]
        );
        assert_eq!(
            [
                stats.p50.total_us,
                stats.p90.total_us,
                stats.p95.total_us,
                stats.p99.total_us
            ],
            [46, 54, 55, 56]
        );
        assert_eq!(stats.p99.jitter_us, 9);

        assert!(rolling.record(&FrameTimingStats::default(), 0).is_err());
        assert_eq!(rolling.percentiles(), Some(stats));

        let mut frame = timing();
        frame.present_done_us += 20;
        rolling.record(&frame, -900).unwrap();
        let stats = rolling.percentiles().unwrap();
        assert_eq!(stats.sample_count, 20);
        assert_eq!(
            [
                stats.p50.render_us,
                stats.p95.render_us,
                stats.p99.render_us
            ],
            [18, 27, 28]
        );
    }

    #[test]
    fn single_sample_window_reports_the_latest_frame_at_every_percentile() {
        let mut rolling = RollingTelemetry::new(NonZeroUsize::MIN);
        rolling.record(&timing(), -900).unwrap();
        let sample = rolling.record(&timing(), -901).unwrap();
        let stats = rolling.percentiles().unwrap();
        assert_eq!(stats.sample_count, 1);
        assert_eq!([stats.p50, stats.p90, stats.p95, stats.p99], [sample; 4]);
    }

    #[test]
    fn classifies_jank_cause_by_frame_loss_or_dominant_stage() {
        let transport_heavy = FrameLatencyBreakdown {
            capture_us: 500,
            encode_us: 1_500,
            network_us: 6_000,
            jitter_us: 4_000,
            decode_us: 900,
            render_us: 300,
            total_us: 13_200,
        };
        assert_eq!(classify_jank_cause(&transport_heavy, 0), JankCause::Transport);
        assert_eq!(classify_jank_cause(&transport_heavy, 1), JankCause::FrameLoss);

        let decode_heavy = FrameLatencyBreakdown {
            decode_us: 9_500,
            ..transport_heavy
        };
        assert_eq!(classify_jank_cause(&decode_heavy, 0), JankCause::Transport);
        let render_heavy = FrameLatencyBreakdown {
            render_us: 15_000,
            ..transport_heavy
        };
        assert_eq!(classify_jank_cause(&render_heavy, 0), JankCause::Render);
    }
}
