use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr,
    sync::Mutex,
};

use hbb_common::config::{Config, Config2, PeerConfig};
use serde_json::{Value, json};

use crate::{
    config, diagnostics, ffi, kfr_rd_abi_version, kfr_rd_free_string, kfr_rd_incoming_accept,
    kfr_rd_incoming_disconnect, kfr_rd_incoming_reject, kfr_rd_init, kfr_rd_rpc_call,
    kfr_rd_session_connect, kfr_rd_session_fs_call, kfr_rd_session_submit_2fa,
    kfr_rd_session_terminal_call, kfr_rd_set_event_callback, kfr_rd_shutdown, session_ui,
};

#[cfg(target_os = "macos")]
use super::session::verify_live_stream_preferences;
use super::{
    api::{verify_bootstrap_rpc, verify_encrypted_trust_ticket_login},
    call as rpc,
    rpc::{verify_audio_devices, verify_permanent_password, verify_stream_preferences},
    session::{verify_full_duplex, verify_session},
    take_json,
};

#[test]
fn reports_abi_version_one() {
    assert_eq!(kfr_rd_abi_version(), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_annex_b_advertises_h264_and_h265_unless_marked_unsupported() {
    use scrap::{CodecFormat, codec::Decoder};

    let initial = Decoder::supported_decodings_for_macos(None, &vec![], true);
    assert_eq!((initial.ability_h264, initial.ability_h265), (1, 1));
    for (blocked, expected) in [(CodecFormat::H264, (0, 1)), (CodecFormat::H265, (1, 0))] {
        let caps = Decoder::supported_decodings_for_macos(None, &vec![blocked], true);
        assert_eq!((caps.ability_h264, caps.ability_h265), expected);
    }
}

#[test]
fn rejects_bad_arguments_without_initializing() {
    unsafe {
        assert!(kfr_rd_init(ptr::null()) < 0);
        assert_eq!(kfr_rd_session_connect(ptr::null(), c"".as_ptr(), 0), 0);
        assert_eq!(kfr_rd_session_connect(c"123".as_ptr(), ptr::null(), 0), 0);
        assert!(take_json(kfr_rd_rpc_call(ptr::null(), c"{}".as_ptr()))["ok"] == false);
        assert!(take_json(kfr_rd_rpc_call(c"list_peers".as_ptr(), ptr::null()))["ok"] == false);
        assert!(kfr_rd_incoming_accept(0) < 0);
        assert!(kfr_rd_incoming_reject(u32::MAX) < 0);
        assert!(kfr_rd_incoming_disconnect(0) < 0);
        assert!(kfr_rd_session_submit_2fa(0, ptr::null(), 0) < 0);
        assert!(kfr_rd_session_terminal_call(0, ptr::null(), ptr::null()) < 0);
        assert_eq!(
            take_json(kfr_rd_session_fs_call(0, c"\xff".as_ptr(), c"{}".as_ptr()))["ok"],
            false
        );
        kfr_rd_free_string(ptr::null_mut());
    }
    assert_eq!(ffi::boundary(-3, || panic!("test FFI panic")), -3);
}

#[test]
fn bridge_lifecycle_through_public_abi() {
    struct Shutdown;
    impl Drop for Shutdown {
        fn drop(&mut self) {
            kfr_rd_shutdown();
        }
    }

    let temporary = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let mut fixture = Config2::default();
    fixture.options.extend([
        (
            "custom-rendezvous-server".to_owned(),
            "127.0.0.1:1".to_owned(),
        ),
        ("stop-service".to_owned(), "Y".to_owned()),
    ]);
    let server_file = temporary.path().join("KenFutRemote2.toml");
    hbb_common::config::store_path(server_file.clone(), &fixture).unwrap();
    let directory = CString::new(temporary.path().to_str().unwrap()).unwrap();
    let observed = Mutex::new(Vec::new());
    let _shutdown = Shutdown;
    unsafe {
        assert_eq!(kfr_rd_init(directory.as_ptr()), 0);
        assert_eq!(kfr_rd_init(directory.as_ptr()), 0);
    }
    kfr_rd_set_event_callback(Some(record_event), (&raw const observed).cast_mut().cast());

    let initial = rpc("get_server_config", json!({}));
    let wanted = json!({
        "id_server": "127.0.0.1:1", "relay_server": "relay.example.test",
        "api_server": "https://api.example.test", "key": "TEST_KEY",
    });
    assert_eq!(initial["id_server"], "127.0.0.1:1");
    verify_permanent_password();
    verify_audio_devices();
    verify_bootstrap_rpc();
    assert_eq!(rpc("set_server_config", wanted.clone()), wanted);
    assert!(server_file.metadata().unwrap().len() > 0);
    assert_eq!(rpc("get_server_config", json!({})), wanted);
    let persisted: Config2 = hbb_common::config::load_path(server_file);
    assert_eq!(
        persisted.options.get("api-server").unwrap(),
        "https://api.example.test"
    );
    assert_eq!(
        persisted.options.get("relay-server").unwrap(),
        "relay.example.test"
    );
    assert_eq!(persisted.options.get("key").unwrap(), "TEST_KEY");
    assert_eq!(
        rpc("set_server_config", json!({"id_server": "incomplete"}))["ok"],
        false
    );

    let identity = rpc("get_local_identity", json!({}));
    assert!(!identity["device_id"].as_str().unwrap().is_empty());
    let original_id = identity["device_id"].as_str().unwrap();
    Config::set_id("1881846512");
    let numeric_identity = rpc("get_local_identity", json!({}));
    Config::set_id(original_id);
    assert_eq!(numeric_identity["device_id"], "1881846512");
    assert_eq!(numeric_identity["formatted_id"], "188 184 651 2");
    assert!(!identity["one_time_password"].as_str().unwrap().is_empty());
    assert!(identity["online_state"].is_string());
    let changed = rpc("refresh_one_time_password", json!({}));
    assert_ne!(changed["one_time_password"], identity["one_time_password"]);
    assert_eq!(
        rpc("get_local_identity", json!({}))["one_time_password"],
        changed["one_time_password"]
    );
    crate::service::tests::verify_cross_process(temporary.path());
    let service = rpc("get_service_status", json!({}));
    assert!(service["installed"].is_boolean() && service["running"].is_boolean());
    assert!(matches!(service["backend"].as_str(), Some("in_process" | "macos_launchd" | "windows_scm")));
    assert_eq!(rpc("control_service", json!({"action": "reload_config"}))["ok"], true);
    assert_eq!(rpc("control_service", json!({"action": "unknown"}))["ok"], false);
    assert_eq!(rpc("set_clipboard", json!({"session_handle": 0, "text": "中文"}))["error"], "Unknown session");
    assert_eq!(rpc("set_clipboard", json!({"session_handle": 0, "text": null}))["error"], "Invalid RPC parameters");
    assert_eq!(rpc("set_clipboard_image", json!({"session_handle": 0, "png_base64": "iVBORw=="}))["error"], "Unknown session");
    assert_eq!(rpc("set_clipboard_image", json!({"session_handle": 0, "png_base64": "%%%"}))["error"], "Invalid PNG base64 payload");
    assert_eq!(rpc("send_wol", json!({"mac": "AA:BB:CC:DD:EE:FF", "broadcast_ip": "127.0.0.1", "port": 9}))["ok"], true);
    assert!(rpc("send_wol", json!({"mac": "bad-mac"}))["error"].is_string());
    let diagnosis = rpc("diagnose_network", json!({}));
    assert!(diagnosis["api"]["configured"].is_boolean());
    assert!(diagnosis["direct_paths"]["lan_v4"].is_u64());
    assert!(diagnosis["summary"].as_str().is_some_and(|s| !s.is_empty()));

    let mut local_peer = PeerConfig::default();
    local_peer.info.platform = "Linux".into();
    local_peer.store("123456789");
    verify_stream_preferences();
    verify_moonlight_mute_sync_and_persisted_stream_config();
    crate::rpc::verify_multi_protocol_rpcs();
    crate::rpc::verify_auto_lock_rpcs();
    let config_dir = Config::file().parent().unwrap().canonicalize().unwrap();
    assert!(config_dir.starts_with(temporary.path().canonicalize().unwrap()));
    let peer_id = json!({"id":"123456789"});
    assert_eq!(
        rpc("list_peers", json!({}))["peers"][0]["platform"],
        "Linux"
    );
    let peer_without_alias = rpc("list_peers", json!({}))["peers"][0].clone();
    assert_eq!(peer_without_alias["formatted_id"], "123 456 789");
    assert_eq!(peer_without_alias["display_name"], "123 456 789");
    local_peer
        .options
        .insert("alias".into(), "  Legacy alias  ".into());
    local_peer.store("123456789");
    let peer_with_legacy_alias = rpc("list_peers", json!({}))["peers"][0].clone();
    assert_eq!(peer_with_legacy_alias["display_name"], "Legacy alias");
    assert_eq!(
        rpc(
            "set_peer_alias",
            json!({"id": "123456789", "alias":"Remote desktop"})
        )["ok"],
        true
    );
    assert_eq!(
        rpc(
            "set_peer_favorite",
            json!({"id": "123456789", "favorite": true})
        )["ok"],
        true
    );
    let peer = rpc("list_peers", json!({}))["peers"][0].clone();
    assert_eq!(peer["id"], peer_id["id"]);
    assert_eq!(peer["alias"], "Remote desktop");
    assert_eq!(peer["formatted_id"], "123 456 789");
    assert_eq!(peer["display_name"], "Remote desktop");
    assert_eq!(peer["favorite"], true);
    assert_eq!(
        rpc("set_peer_alias", json!({"id": "123456789", "alias":""}))["ok"],
        true
    );
    assert_eq!(rpc("list_peers", json!({}))["peers"][0]["alias"], "");
    assert_eq!(
        rpc("list_peers", json!({}))["peers"][0]["display_name"],
        "123 456 789"
    );
    assert_eq!(rpc("remove_peer", peer_id.clone())["ok"], true);
    assert_eq!(rpc("remove_peer", peer_id)["ok"], true);
    assert_eq!(rpc("list_peers", json!({}))["peers"], json!([]));
    #[cfg(target_os = "macos")]
    verify_live_stream_preferences(&observed);

    unsafe {
        for invalid in [c"{", c"null", c"[]"] {
            assert_eq!(
                take_json(kfr_rd_rpc_call(c"list_peers".as_ptr(), invalid.as_ptr()))["ok"],
                false
            );
        }
        assert_eq!(
            kfr_rd_session_connect(c"../peer".as_ptr(), c"".as_ptr(), 0),
            0
        );
        assert_eq!(
            kfr_rd_session_connect(c"123456789".as_ptr(), c"".as_ptr(), 5),
            0
        );
    }
    assert_eq!(rpc("does_not_exist", json!({}))["ok"], false);
    assert_eq!(rpc("remove_peer", json!({"id": "../peer"}))["ok"], false);
    let too_large = json!({"unused":"x".repeat(65 * 1024)});
    assert_eq!(rpc("list_peers", too_large)["ok"], false);

    verify_session(&observed);
    verify_full_duplex(&observed, temporary.path());
    verify_encrypted_trust_ticket_login();
    kfr_rd_set_event_callback(None, ptr::null_mut());
    let count = observed.lock().unwrap().len();
    assert_eq!(
        rpc(
            "set_peer_favorite",
            json!({"id":"123456789","favorite":true})
        )["ok"],
        true
    );
    kfr_rd_shutdown();
    kfr_rd_shutdown();
    assert_eq!(observed.lock().unwrap().len(), count);
    assert_eq!(rpc("get_server_config", json!({}))["ok"], false);
    assert_eq!(unsafe { kfr_rd_init(directory.as_ptr()) }, 0);
    assert_eq!(rpc("get_server_config", json!({})), wanted);
    assert_eq!(rpc("list_peers", json!({}))["peers"][0]["favorite"], true);
}

#[test]
fn authentication_prompt_events_preserve_legacy_password_state() {
    use librustdesk::InvokeUiSession;

    let (events, mut receiver) = config::Events::channel();
    let ui = session_ui::SessionUi::new(37, "123456789".to_owned(), events);
    ui.msgbox("input-2fa", "Code required", "Enter the code", "", false);
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({"type":"session_state", "session_handle":37, "state":"two_factor_required"})
    );
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({"type":"session_2fa_required", "handle":37, "title":"Code required",
               "text":"Enter the code"})
    );
    ui.msgbox(
        "re-input-password",
        "Wrong password",
        "Try again?",
        "",
        true,
    );
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({"type":"session_state", "session_handle":37, "state":"auth_required",
               "prompt":"Try again?"})
    );
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({"type":"session_password_required", "handle":37, "title":"Wrong password",
               "text":"Try again?", "is_retry":true})
    );
    assert!(receiver.try_recv().is_err());
}

#[test]
fn display_and_cursor_events_carry_native_metadata() {
    use base::message_proto::{CursorData, CursorPosition, DisplayInfo};
    use librustdesk::InvokeUiSession;

    let (events, mut receiver) = config::Events::channel();
    let ui = session_ui::SessionUi::new(37, "123456789".to_owned(), events);
    ui.set_displays(&vec![DisplayInfo {
        width: 2560,
        height: 1440,
        refresh_rate_hz: 144,
        is_virtual: true,
        ..Default::default()
    }]);
    let event = receiver.try_recv().unwrap();
    assert_eq!(event["displays"][0]["refresh_rate_hz"], 144);
    assert_eq!(event["displays"][0]["refresh_hz"], 144);
    assert_eq!(event["displays"][0]["is_virtual"], true);
    assert_eq!(event["displays"][0]["width"], 2560);
    assert_eq!(event["displays"][0]["height"], 1440);

    ui.set_cursor_data(CursorData {
        id: 23,
        width: 1,
        height: 1,
        colors: vec![255, 0, 0, 255].into(),
        ..Default::default()
    });
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({"type":"cursor", "session_handle":37, "shape":"23", "visible":true})
    );
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({"type":"cursor_shape", "session_handle":37, "cursor_id":23, "hotx":0,
               "hoty":0, "width":1, "height":1, "colors_base64":"/wAA/w=="})
    );
    ui.set_cursor_position(CursorPosition {
        x: -20,
        y: 45,
        ..Default::default()
    });
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({"type":"cursor_position", "session_handle":37, "x":-20, "y":45})
    );
}

#[test]
fn callback_events_keep_transfer_sizes_and_binary_terminal_output() {
    use base::message_proto::{TerminalClosed, TerminalData, TerminalResponse};
    use librustdesk::InvokeUiSession;

    let (events, mut receiver) = config::Events::channel();
    let ui = session_ui::SessionUi::new(37, "123456789".to_owned(), events);
    let job = ui.next_transfer();
    let total = 9_007_199_254_740_993u64;
    ui.job_progress(job, 7, 3.5, 5.0);
    ui.transfer_progress(job, 5, total);
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({
            "type": "fs_job_progress", "handle":37, "job_id":job, "file_num":7, "speed":3.5,
            "finished_size":5, "total_size":total, "done":false, "error":"",
        })
    );
    assert_eq!(receiver.try_recv().unwrap()["type"], "file_progress");
    ui.job_error(job, "No space".into(), 7);
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({
            "type": "fs_job_progress", "handle":37, "job_id":job, "file_num":7, "speed":0.0,
            "finished_size":5, "total_size":total, "done":true, "error":"No space",
        })
    );
    assert_eq!(receiver.try_recv().unwrap()["type"], "file_progress");
    let mut response = TerminalResponse::new();
    response.set_data(TerminalData {
        terminal_id: 4,
        data: hbb_common::compress::compress(&[0, 255, 65]).into(),
        compressed: true,
        ..Default::default()
    });
    ui.handle_terminal_response(response);
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({
            "type":"terminal_output", "handle":37, "terminal_id":4, "data_base64":"AP9B", "closed":false,
        })
    );
    let mut response = TerminalResponse::new();
    response.set_closed(TerminalClosed {
        terminal_id: 4,
        exit_code: 0,
        ..Default::default()
    });
    ui.handle_terminal_response(response);
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({
            "type":"terminal_output", "handle":37, "terminal_id":4, "data_base64":"", "closed":true,
        })
    );
}

unsafe extern "C" fn record_event(event: *const c_char, data: *mut c_void) {
    let events = unsafe { &*data.cast::<Mutex<Vec<Value>>>() };
    if let Ok(value) = serde_json::from_slice(unsafe { CStr::from_ptr(event) }.to_bytes()) {
        events.lock().unwrap().push(value);
    }
}

fn verify_moonlight_mute_sync_and_persisted_stream_config() {
    use base::config::keys::{
        OPTION_CODEC_PREFERENCE, OPTION_CUSTOM_FPS, OPTION_KFR_STREAM_BITRATE_MBPS,
    };
    use hbb_common::rendezvous_proto::ConnType;

    let session = librustdesk::Session::<session_ui::SessionUi>::default();
    session.lc.write().unwrap().initialize(
        "kfr-test-reload-peer".into(),
        ConnType::DEFAULT_CONN,
        None,
        false,
        None,
        None,
        None,
        "",
    );
    crate::session::sync_rustdesk_mute(&session, true);
    assert!(session.lc.read().unwrap().disable_audio.v);
    assert!(session.get_toggle_option("disable-audio".into()));
    crate::session::sync_rustdesk_mute(&session, false);
    assert!(!session.lc.read().unwrap().disable_audio.v);
    assert!(!session.get_toggle_option("disable-audio".into()));

    // 会话建立后再持久化更新设备档位，模拟 Moonlight 会话内修改“重连生效”设置后的自动重连。
    let mut peer = PeerConfig::default();
    peer.options.insert(OPTION_CUSTOM_FPS.into(), "144".into());
    peer.options.insert(OPTION_KFR_STREAM_BITRATE_MBPS.into(), "50".into());
    peer.options.insert(OPTION_CODEC_PREFERENCE.into(), "h265".into());
    peer.store("kfr-test-reload-peer");
    let config = crate::session::moonlight_stream_config(
        &session,
        crate::multiproto::ws_signal_client::AssemblyCaps {
            apollo_ready: true,
            mesh_ipv4: None,
            supports_virtual_display: false,
            supports_hdr: false,
        },
        true,
    )
    .unwrap();
    assert_eq!(config.fps, 144);
    assert_eq!(config.bitrate_kbps, 50_000);
    PeerConfig::remove("kfr-test-reload-peer");
}

#[test]
fn diagnostics_classify_and_redact_secrets() {
    let redacted = diagnostics::sanitize_log_line(
        "login password=mySecret123 token=abc999 Authorization: Bearer eyJhbGciOi",
    );
    assert!(!redacted.contains("mySecret123"));
    assert!(!redacted.contains("abc999"));
    assert!(!redacted.contains("eyJhbGciOi"));
    assert!(redacted.contains("[REDACTED]"));

    let offline = diagnostics::classify_connection_error("123456789", "Error", "Remote desktop is offline");
    assert_eq!(offline.error_code, "KFR-CONN-1001");
    assert!(offline.diagnostic_report.contains("KFR-CONN-1001"));
    assert!(offline.diagnostic_report.contains("123456789"));

    let auth = diagnostics::classify_connection_error("123456789", "Connection Error", "Wrong password");
    assert_eq!(auth.error_code, "KFR-CONN-1002");

    let timeout = diagnostics::classify_connection_error("123456789", "Connection Error", "Timeout");
    assert_eq!(timeout.error_code, "KFR-CONN-1003");

    let relay = diagnostics::classify_connection_error("123456789", "Error", "Failed to connect via relay server");
    assert_eq!(relay.error_code, "KFR-CONN-1004");

    let reset = diagnostics::classify_connection_error("123456789", "Connection Error", "Reset by the peer");
    assert_eq!(reset.error_code, "KFR-CONN-1005");
}
