use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::Notify;

use super::{
    InflightFrame, WindowDecision, decide_new_frame, expired_frames, frame_budget,
    max_inflight_p_frames,
};

const LAN_RTT: Duration = Duration::from_millis(1);

#[test]
fn frame_budget_covers_two_periods_and_clamps_fps() {
    assert_eq!(frame_budget(LAN_RTT, 60), Duration::from_nanos(33_333_333));
    assert_eq!(frame_budget(LAN_RTT, 144), Duration::from_nanos(13_888_889));
    assert_eq!(frame_budget(LAN_RTT, 0), Duration::from_secs(2));
    assert_eq!(
        frame_budget(LAN_RTT, u16::MAX),
        Duration::from_nanos(8_333_333)
    );
    assert_eq!(frame_budget(Duration::MAX, 165), Duration::from_secs(2));
}

#[test]
fn wan_window_keeps_frames_in_flight_for_two_round_trips() {
    let now = Instant::now();
    let fps = 165;
    let bitrate = 24_000;
    assert_eq!(max_inflight_p_frames(LAN_RTT, fps, bitrate), 2);
    assert_eq!(max_inflight_p_frames(Duration::MAX, fps, bitrate), 24);
    for (ms, expected_min) in [(50, 9), (80, 14)] {
        let rtt = Duration::from_millis(ms);
        let capacity = max_inflight_p_frames(rtt, fps, bitrate);
        assert!((expected_min..=24).contains(&capacity));
        assert!(max_inflight_p_frames(rtt, fps, 100_000) > capacity);
        let budget = frame_budget(rtt, fps);
        let inflight: Vec<_> = (0..capacity - 1)
            .map(|id| frame(id as u64, false, now - rtt * 2))
            .collect();
        assert!(expired_frames(&inflight, now, budget).next().is_none());
        assert_eq!(
            decide_new_frame(&inflight, now, false, budget, capacity),
            WindowDecision::Send
        );
    }
}

#[test]
fn full_window_expires_oldest_p_frame_at_budget() {
    let now = Instant::now();
    let budget = frame_budget(LAN_RTT, 60);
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
    let budget = frame_budget(LAN_RTT, 60);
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
        decide_new_frame(&inflight, now, true, frame_budget(LAN_RTT, 60), 2),
        WindowDecision::Send
    );
}

#[test]
fn expired_frames_only_returns_overdue_p_frames() {
    let now = Instant::now();
    let budget = frame_budget(LAN_RTT, 144);
    let inflight = [
        frame(1, false, now - budget * 2),
        frame(2, true, now - budget * 2),
        frame(3, false, now - budget + Duration::from_nanos(1)),
        frame(4, false, now - budget),
    ];
    let expired: Vec<_> = expired_frames(&inflight, now, budget)
        .map(|(_, frame)| frame.frame_id)
        .collect();
    assert_eq!(expired, vec![1, 4]);
}

fn frame(frame_id: u64, is_idr: bool, started: Instant) -> InflightFrame {
    InflightFrame {
        frame_id,
        is_idr,
        started,
        cancel: Arc::new(Notify::new()),
    }
}
