use super::*;
use crate::{
    assembly::PreferredEngine,
    session::{StartError, next_recovery_attempt, rustdesk_after_moonlight_failure},
};

#[test]
fn auto_reports_why_it_uses_rustdesk() {
    let (events, mut receiver) = Events::channel();
    let ui = SessionUi::new(17, "example.test".into(), events);
    assert!(rustdesk_after_moonlight_failure(
        &ui,
        PreferredEngine::Auto,
        StartError::peer_unavailable(),
    ));
    assert_eq!(ui.stats()["engine"], "rustdesk");
    assert_eq!(ui.stats()["engine_fallback_reason"], "peer_apollo_unavailable");
    let quality = receiver.try_recv().unwrap();
    assert_eq!(quality["type"], "quality");
    assert_eq!(quality["engine"], "rustdesk");
    assert_eq!(quality["engine_fallback_reason"], "peer_apollo_unavailable");
    assert!(quality["transport_tier"].is_null());
    ui.set_connection_type(true, false, "Relay");
    let route = receiver.try_recv().unwrap();
    assert_eq!(route["type"], "route_changed");
    assert_eq!(route["engine"], "rustdesk");
    assert_eq!(route["engine_fallback_reason"], "peer_apollo_unavailable");
}

#[test]
fn forced_moonlight_reports_the_failure_and_declines_rustdesk() {
    let (events, mut receiver) = Events::channel();
    let ui = SessionUi::new(17, "example.test".into(), events);
    assert!(!rustdesk_after_moonlight_failure(
        &ui,
        PreferredEngine::ApolloMoonlight,
        StartError::peer_unavailable(),
    ));
    let event = receiver.try_recv().unwrap();
    assert_eq!(event["type"], "session_state");
    assert_eq!(event["state"], "error");
    assert_eq!(event["error_message"], "Apollo is unavailable for this peer");
    assert_eq!(event["error_detail"], "Apollo/Moonlight: Apollo is unavailable for this peer");
    assert!(ui.stats()["engine_fallback_reason"].is_null());
}

#[test]
fn quality_events_and_stats_use_the_active_displays_refresh_and_measured_bitrate() {
    let (events, mut receiver) = Events::channel();
    let ui = SessionUi::new(17, "example.test".into(), events);
    ui.set_peer_info(&PeerInfo {
        displays: vec![
            DisplayInfo { width: 1920, height: 1080, refresh_rate_hz: 60, ..Default::default() },
            DisplayInfo { width: 2560, height: 1440, refresh_rate_hz: 144, ..Default::default() },
        ],
        ..Default::default()
    });
    ui.set_current_display(1);
    ui.kfr_stream_profile("192.168.1.2".parse().unwrap(), false, "Relay");
    ui.set_connection_type(true, false, "Relay");
    // 本地零字节定时统计不得误刷新远端活性。
    ui.update_quality_status(QualityStatus {
        speed: Some("0.00kB/s".into()),
        fps: [(1, 0)].into(),
        delay: None,
        ..Default::default()
    });
    assert!(ui.stats()["last_peer_activity_age_ms"].is_null());
    while receiver.try_recv().is_ok() {}
    ui.update_quality_status(QualityStatus {
        speed: Some("5000kB/s".into()),
        fps: [(1, 120)].into(),
        delay: Some(11),
        target_bitrate: Some(20_000),
        kfr_target_bitrate_kbps: Some(50_000),
        ..Default::default()
    });
    let mut stats = ui.stats();
    assert!(stats.as_object_mut().unwrap().remove("last_peer_activity_age_ms").and_then(|v| v.as_u64()).is_some());
    assert_eq!(stats, json!({
        "engine":"rustdesk", "engine_fallback_reason":null, "fps":120, "rx_fps":120, "decode_fps":0, "rtt_ms":11, "route_tag":"relay", "codec":"",
        "width":2560, "height":1440, "bitrate_kbps":40_960.0,
        "transport_tier":"relay", "target_bitrate_mbps":50.0,
        "effective_ceiling_mbps":120, "ceiling_reason":"public_relay_cap",
        "fec_recovery_rate":f64::default(), "udp_video_packets_received":0,
        "udp_video_frames_received":0, "udp_video_frames_recovered":0,
        "udp_video_frames_dropped":0, "tcp_video_frames_received":0,
        "udp_video_frame_sequence_gaps":0,
        "actual_bitrate_mbps":40.96, "display_refresh_hz":144,
        "last_frame_age_ms":null,
        "capabilities": {
            "live_fps_switch": true,
            "live_display_switch": true,
            "live_privacy_mode": true,
            "live_bitrate_switch": true,
            "live_transport_switch": true,
            "clipboard": true,
            "sas": true,
            "gamepad": false,
        },
    }));
    ui.note_video_frame();
    assert!(ui.stats()["last_frame_age_ms"].as_u64().is_some());
    ui.moonlight_started("lan", (1920, 1080), 144, 50_000, false);
    assert_eq!(ui.stats()["capabilities"], json!({
        "live_fps_switch": false,
        "live_display_switch": false,
        "live_privacy_mode": false,
        "live_bitrate_switch": false,
        "live_transport_switch": false,
        "clipboard": false,
        "sas": false,
        "gamepad": true,
    }));
    let mut event = std::iter::from_fn(|| receiver.try_recv().ok())
        .find(|event| event["type"] == "quality").unwrap();
    assert_eq!(event.as_object_mut().unwrap().remove("session_handle"), Some(json!(17)));
    event.as_object_mut().unwrap().remove("type");
    assert!(event.as_object_mut().unwrap().remove("last_peer_activity_age_ms").and_then(|v| v.as_u64()).is_some());
    assert_eq!(event, stats);
}

#[test]
fn display_hotplug_clamps_capture_and_input_to_a_live_display() {
    let (events, mut messages) = Events::channel();
    let ui = SessionUi::new(7, "example".into(), events);
    let first = DisplayInfo { width: 1920, height: 1080, ..Default::default() };
    let second = DisplayInfo { x: 1920, width: 1200, height: 800, ..Default::default() };
    ui.set_displays(&vec![first.clone(), second]);
    ui.set_current_display(1);
    assert_eq!(ui.mouse_position(0.0, 0.0), Ok((1920, 0)));
    assert_eq!(ui.sync_displays(&vec![first]), Some(0));
    assert_eq!(ui.mouse_position(0.0, 0.0), Ok((0, 0)));
    assert!(ui.check_display(1).is_err());
    ui.on_connected(ConnType::DEFAULT_CONN);
    ui.set_display(-1280, 20, 1280, 720, false, 1.0);
    assert_eq!(ui.mouse_position(1.0, 1.0), Ok((-1, 739)));
    let last = std::iter::from_fn(|| messages.try_recv().ok()).last().unwrap();
    assert_eq!(last["active_index"], 0);
    assert_eq!(last["displays"][0]["width"], 1280);
    assert_eq!(last["displays"][0]["height"], 720);
    assert_eq!(ui.sync_displays(&vec![]), None);
    assert!(ui.mouse_position(0.0, 0.0).is_err());
}

#[test]
fn cursor_visibility_follows_transparent_shape_and_cached_ids() {
    let (events, mut messages) = Events::channel();
    let ui = SessionUi::new(7, "example".into(), events);
    let hidden = CursorData { id: 42, width: 1, height: 1, colors: vec![0; 4].into(), ..Default::default() };
    ui.set_cursor_data(hidden);
    ui.set_cursor_id("43".into());
    ui.set_cursor_id("42".into());
    let all: Vec<_> = std::iter::from_fn(|| messages.try_recv().ok()).collect();
    let visibility: Vec<_> = all.iter().filter(|event| event["type"] == "cursor_visibility").cloned().collect();
    assert_eq!(visibility, [false, true, false].map(|visible| json!({
        "type": "cursor_visibility", "session_handle": 7, "visible": visible,
    })));
    let cursor: Vec<_> = all.iter().filter(|event| event["type"] == "cursor").map(|event| event["visible"].clone()).collect();
    assert_eq!(cursor, [json!(false), json!(true), json!(false)]);
}

#[test]
fn cursor_shapes_are_emitted_when_new_changed_or_reconnected() {
    let (events, mut messages) = Events::channel();
    let ui = SessionUi::new(7, "example.test".into(), events);
    let shape = CursorData {
        id: 42,
        width: 1,
        height: 1,
        colors: vec![1; 4].into(),
        ..Default::default()
    };
    let other = CursorData {
        id: 43,
        ..shape.clone()
    };
    let changed = CursorData {
        colors: vec![2; 4].into(),
        ..shape.clone()
    };
    ui.set_cursor_data(shape.clone());
    ui.set_cursor_data(shape.clone());
    ui.set_cursor_data(other);
    ui.set_cursor_data(shape);
    ui.set_cursor_data(changed.clone());

    let events: Vec<_> = std::iter::from_fn(|| messages.try_recv().ok()).collect();
    let shapes: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "cursor_shape")
        .map(|event| {
            (
                event["cursor_id"].as_u64().unwrap(),
                event["colors_base64"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(shapes, [(42, "AQEBAQ=="), (43, "AQEBAQ=="), (42, "AgICAg==")]);
    let mut selected: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "cursor")
        .map(|event| event["shape"].as_str().unwrap())
        .collect();
    selected.dedup();
    assert_eq!(selected, ["42", "43", "42"]);

    assert!(ui.reconnecting(1, "Timeout"));
    ui.on_connected(ConnType::DEFAULT_CONN);
    ui.set_cursor_data(changed);
    let shape = std::iter::from_fn(|| messages.try_recv().ok())
        .find(|event| event["type"] == "cursor_shape")
        .unwrap();
    assert_eq!(shape["cursor_id"], 42);
}

#[test]
fn auth_prompts_stop_automatic_reconnect_without_emitting_error() {
    let (events, mut messages) = Events::channel();
    let ui = SessionUi::new(7, "example".into(), events);
    ui.on_connected(ConnType::DEFAULT_CONN);
    ui.msgbox("restarting", "Remote restarting", "", "", false);
    assert_eq!(ui.take_reconnect_reason().as_deref(), Some("Remote restarting"));
    assert!(ui.reconnecting(1, "Remote restarting"));
    ui.msgbox("re-input-password", "Password required", "", "", true);
    assert!(!ui.transport_lost("Timeout"));
    assert!(!ui.reconnecting(2, "Timeout"));
    ui.msgbox("input-2fa", "2FA", "", "", false);
    let states: Vec<_> = std::iter::from_fn(|| messages.try_recv().ok())
        .filter(|event| event["type"] == "session_state").collect();
    assert_eq!(states[1], json!({
        "type": "session_state", "session_handle": 7, "state": "reconnecting",
        "attempt": 1, "max_attempts": 5, "reason": "Remote restarting",
    }));
    assert_eq!(states[2]["state"], "auth_required");
    assert_eq!(states[3]["state"], "two_factor_required");
    assert_eq!(states.len(), 4);
}

#[test]
fn moonlight_cached_rtt_does_not_refresh_peer_activity_without_real_traffic() {
    let (events, _) = Events::channel();
    let ui = SessionUi::new(19, "example.test".into(), events);
    // 仅有缓存 RTT 而无视频帧与实时 ENet 收包时，不得伪造活跃时间。
    ui.moonlight_quality(0.0, 0.0, 0, Some(15), None);
    assert!(ui.stats()["last_peer_activity_age_ms"].is_null());

    // ENet 真实收包静默时长 1800ms 时，活跃年龄应反推为约 1800ms 而非 0ms。
    ui.moonlight_quality(0.0, 0.0, 0, Some(15), Some(1_800));
    let age = ui.stats()["last_peer_activity_age_ms"].as_u64().unwrap();
    assert!(age >= 1_700 && age <= 2_500, "unexpected peer age: {age}");

    // 真实视频流量到达后立即刷新到接近 0ms。
    ui.moonlight_quality(60.0, 15_000.0, 0, Some(15), Some(2_000));
    let refreshed = ui.stats()["last_peer_activity_age_ms"].as_u64().unwrap();
    assert!(refreshed < 500, "expected fresh peer age, got {refreshed}");
}

#[test]
fn moonlight_recovery_keeps_retrying_across_first_frame_failures_and_reports_max_two() {
    // 首次建连直接失败不重试，立即交由外层决定是否回退 RustDesk。
    assert_eq!(next_recovery_attempt(false, false, 0, 2), None);
    // 出画后中途断线：触发第 1 次重连。
    assert_eq!(next_recovery_attempt(true, false, 0, 2), Some(1));
    // 第 1 次重连在首帧前失败（midstream=false），但处于恢复态，仍应继续第 2 次重连。
    assert_eq!(next_recovery_attempt(false, true, 1, 2), Some(2));
    // 达到 2 次上限后停止。
    assert_eq!(next_recovery_attempt(false, true, 2, 2), None);

    let (events, mut messages) = Events::channel();
    let ui = SessionUi::new(21, "example.test".into(), events);
    assert!(ui.reconnecting_with_max(1, 2, "The Apollo host ended the stream"));
    let event = messages.try_recv().unwrap();
    assert_eq!(event["attempt"], 1);
    assert_eq!(event["max_attempts"], 2);
}

#[test]
fn separate_rx_and_decode_rate_counters_track_distinct_pipeline_stages() {
    let (events, _) = Events::channel();
    let ui = SessionUi::new(23, "example.test".into(), events);
    // 仅收到网络视频帧（尚未解码交付）时，rx_fps 与 decode_fps 独立计数。
    ui.note_rx_frame();
    assert!(ui.stats()["decode_fps"].as_i64() == Some(0));
    assert!(ui.stats()["last_peer_activity_age_ms"].as_u64().is_some());
    assert!(ui.stats()["last_frame_age_ms"].is_null());
    // 解码交付一帧后记录 last_frame_age_ms。
    ui.note_video_frame();
    assert!(ui.stats()["last_frame_age_ms"].as_u64().is_some());
}
