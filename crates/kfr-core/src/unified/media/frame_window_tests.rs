use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::Notify;

use super::{InflightFrame, WindowDecision, decide_new_frame, expired_frames, frame_budget};

#[test]
fn frame_budget_covers_two_periods_and_clamps_fps() {
    assert_eq!(frame_budget(60), Duration::from_nanos(33_333_333));
    assert_eq!(frame_budget(144), Duration::from_nanos(13_888_889));
    assert_eq!(frame_budget(0), Duration::from_secs(2));
    assert_eq!(frame_budget(u16::MAX), Duration::from_nanos(8_333_333));
}

#[test]
fn full_window_expires_oldest_p_frame_at_budget() {
    let now = Instant::now();
    let budget = frame_budget(60);
    let inflight = [
        frame(1, true, now - budget * 2),
        frame(3, false, now),
        frame(2, false, now - budget),
    ];
    assert_eq!(
        decide_new_frame(&inflight, now, false, budget, 2),
        WindowDecision::ExpireOld(2)
    );
}

#[test]
fn p_frame_uses_free_slot_or_drops_when_no_slot_has_expired() {
    let now = Instant::now();
    let budget = frame_budget(60);
    let inflight = [
        frame(1, true, now),
        frame(2, false, now),
        frame(3, false, now),
    ];
    assert_eq!(
        decide_new_frame(&inflight[..2], now, false, budget, 2),
        WindowDecision::Send
    );
    assert_eq!(
        decide_new_frame(&inflight, now, false, budget, 2),
        WindowDecision::DropNew
    );
    assert_eq!(
        decide_new_frame(&[], now, false, budget, 0),
        WindowDecision::DropNew
    );
}

#[test]
fn idr_can_send_when_p_window_is_full() {
    let now = Instant::now();
    let inflight = [frame(1, false, now), frame(2, false, now)];
    assert_eq!(
        decide_new_frame(&inflight, now, true, frame_budget(60), 2),
        WindowDecision::Send
    );
}

#[test]
fn expired_frames_only_returns_overdue_p_frames() {
    let now = Instant::now();
    let budget = frame_budget(144);
    let inflight = [
        frame(1, false, now - budget * 2),
        frame(2, true, now - budget * 2),
        frame(3, false, now - budget + Duration::from_nanos(1)),
        frame(4, false, now - budget),
    ];
    assert_eq!(expired_frames(&inflight, now, budget), vec![1, 4]);
}

fn frame(frame_id: u64, is_idr: bool, started: Instant) -> InflightFrame {
    InflightFrame {
        frame_id,
        is_idr,
        started,
        cancel: Arc::new(Notify::new()),
    }
}
