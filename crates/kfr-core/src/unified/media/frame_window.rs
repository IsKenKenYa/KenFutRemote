use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::Notify;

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

pub(crate) fn frame_budget(target_fps: u16) -> Duration {
    Duration::from_secs_f64(2.0 / f64::from(target_fps.clamp(1, 240)))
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
) -> Vec<u64> {
    inflight
        .iter()
        .filter(|frame| frame.is_expired(now, budget))
        .map(|frame| frame.frame_id)
        .collect()
}

impl InflightFrame {
    pub(super) fn is_expired(&self, now: Instant, budget: Duration) -> bool {
        !self.is_idr && now.saturating_duration_since(self.started) >= budget
    }
}

#[cfg(test)]
#[path = "frame_window_tests.rs"]
mod frame_window_tests;
