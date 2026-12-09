use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::Notify;

pub(super) const MAX_INFLIGHT_FRAMES: usize = 24;
const FRAME_RTT_MARGIN: Duration = Duration::from_millis(5);
const MAX_FRAME_BUDGET: Duration = Duration::from_secs(2);

pub(crate) struct InflightFrame {
    pub(crate) frame_id: u64,
    pub(crate) is_idr: bool,
    pub(crate) started: Instant,
    pub(crate) cancel: Arc<Notify>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum WindowDecision {
    Send,
    DropNew,
    ExpireOld(u64),
}

pub(super) fn max_inflight_p_frames(rtt: Duration, target_fps: u16, bitrate_kbps: u32) -> usize {
    let frames_per_rtt = rtt.as_secs_f64() * f64::from(target_fps.clamp(1, 240));
    // 按码率给帧大小波动留出余量，再给正在提交的帧留一个位置。
    let headroom = 1.0 + f64::from(bitrate_kbps.min(100_000)) / 200_000.0;
    (1.0 + (frames_per_rtt * headroom).ceil()).clamp(2.0, MAX_INFLIGHT_FRAMES as f64) as usize
}

pub(crate) fn frame_budget(rtt: Duration, target_fps: u16) -> Duration {
    let two_frames = Duration::from_secs_f64(2.0 / f64::from(target_fps.clamp(1, 240)));
    two_frames.max(
        rtt.saturating_mul(2)
            .saturating_add(FRAME_RTT_MARGIN)
            .min(MAX_FRAME_BUDGET),
    )
}

pub(crate) fn decide_new_frame(
    inflight: &[InflightFrame],
    now: Instant,
    is_idr: bool,
    budget: Duration,
    max_p: usize,
) -> WindowDecision {
    if is_idr {
        return WindowDecision::Send;
    }
    let p_frames = inflight.iter().filter(|frame| !frame.is_idr);
    if p_frames.clone().count() < max_p {
        return WindowDecision::Send;
    }
    match p_frames.min_by_key(|frame| frame.started) {
        Some(oldest) if oldest.is_expired(now, budget) => {
            WindowDecision::ExpireOld(oldest.frame_id)
        }
        _ => WindowDecision::DropNew,
    }
}

pub(crate) fn expired_frames(
    inflight: &[InflightFrame],
    now: Instant,
    budget: Duration,
) -> impl Iterator<Item = (usize, &InflightFrame)> {
    inflight
        .iter()
        .enumerate()
        .filter(move |(_, frame)| frame.is_expired(now, budget))
}

impl InflightFrame {
    pub(super) fn is_expired(&self, now: Instant, budget: Duration) -> bool {
        !self.is_idr && now.saturating_duration_since(self.started) >= budget
    }
}

#[cfg(test)]
#[path = "frame_window_tests.rs"]
mod frame_window_tests;
