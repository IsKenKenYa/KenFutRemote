use std::{
    ffi::CString,
    net::TcpListener,
    ptr,
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use hbb_common::config::Config;
use serde_json::{Value, json};

use crate::{
    KfrRdInputEvent, config, kfr_rd_incoming_accept, kfr_rd_incoming_disconnect, kfr_rd_incoming_reject,
    kfr_rd_session_connect, kfr_rd_session_disconnect, kfr_rd_session_send_files_json,
    kfr_rd_session_send_input_events, kfr_rd_session_send_input_json, kfr_rd_session_send_sas,
    kfr_rd_session_set_audio_mute, kfr_rd_session_set_fps, kfr_rd_session_set_privacy_mode,
    kfr_rd_session_set_video_callback, kfr_rd_session_stats_json, kfr_rd_session_submit_2fa,
    kfr_rd_session_switch_display, kfr_rd_session_terminal_call,
};

use super::{call as rpc, files::verify_file_commands, take_json, wait_event};

#[cfg(target_os = "macos")]
pub(super) fn verify_live_stream_preferences(observed: &Mutex<Vec<Value>>) {
    use base::message_proto::{
        DisplayInfo, Hash, ImageQuality, LoginResponse, Message, PeerInfo, message, misc,
        supported_decoding::PreferCodec,
    };
    use hbb_common::{
        Stream, protobuf::Message as _, tcp::FramedStream, tokio::{self, net::TcpListener as AsyncListener},
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let target = CString::new(listener.local_addr().unwrap().to_string()).unwrap();
    let runtime = config::STATE.lock().unwrap().as_ref().unwrap().runtime.handle().clone();
    let peer = runtime.spawn(async move {
        tokio::time::timeout(Duration::from_secs(8), async move {
            let listener = AsyncListener::from_std(listener).unwrap();
            let (socket, address) = listener.accept().await.unwrap();
            let mut client = Stream::Tcp(FramedStream::from(socket, address));
            let mut message = Message::new();
            message.set_hash(Hash::new());
            client.send(&message).await.unwrap();
            let login = Message::parse_from_bytes(&client.next().await.unwrap().unwrap()).unwrap();
            assert_eq!(login.login_request().option.custom_fps, 144);
            assert_eq!(login.login_request().option.kfr_stream_bitrate.bitrate_mbps, 0);
            let mut response = LoginResponse::new();
            response.set_peer_info(PeerInfo {
                username: "test-user".into(),
                platform: "Mac OS".into(),
                version: "1.5.3".into(),
                displays: vec![DisplayInfo {
                    width: 1920,
                    height: 1080,
                    ..Default::default()
                }],
                ..Default::default()
            });
            message.set_login_response(response);
            client.send(&message).await.unwrap();
            let (mut got_preset, mut got_codec, mut got_bitrate) = (false, false, false);
            while !got_preset || !got_codec || !got_bitrate {
                let frame = client.next().await.unwrap().unwrap();
                let message = Message::parse_from_bytes(&frame).unwrap();
                let Some(message::Union::Misc(misc)) = message.union else {
                    continue;
                };
                let Some(misc::Union::Option(option)) = misc.union else {
                    continue;
                };
                got_preset |= option.custom_fps == 240
                    && option.image_quality.enum_value() == Ok(ImageQuality::Best);
                got_codec |= option.supported_decoding.prefer.enum_value() == Ok(PreferCodec::H265);
                got_bitrate |= option.kfr_stream_bitrate.bitrate_mbps == 50 && option.kfr_stream_bitrate.chroma_444;
            }
        }).await.unwrap();
    });
    let handle = unsafe { kfr_rd_session_connect(target.as_ptr(), c"TEST_PASSWORD".as_ptr(), 1) };
    assert_ne!(handle, 0);
    wait_connected(observed, handle);
    assert_eq!(
        rpc("set_stream_bitrate", json!({"bitrate_mbps":50, "chroma_444":true, "session_handle":handle})),
        json!({"ok":true, "bitrate_mbps":50, "chroma_444":true}),
    );
    let event = KfrRdInputEvent { kind: 5, code: 0, flags: 0, reserved: 0, a: 0.0, b: 0.0 };
    assert_eq!(unsafe { kfr_rd_session_send_input_events(handle, &event, 1) }, crate::ffi::UNAVAILABLE);
    assert_eq!(
        rpc("set_stream_preset", json!({"preset":"ultra_240", "session_handle":handle})),
        json!({"ok":true, "preset":"ultra_240", "target_fps":240}),
    );
    assert_eq!(
        rpc("set_preferred_codec", json!({"codec":"h265", "session_handle":handle})),
        json!({"ok":true, "codec":"h265"}),
    );
    runtime.block_on(peer).unwrap();
    kfr_rd_session_disconnect(handle);
}

pub(super) fn verify_full_duplex(observed: &Mutex<Vec<Value>>, directory: &std::path::Path) {
    use hbb_common::{
        base64::{Engine, engine::general_purpose::STANDARD},
        password_security::{self, encrypt_vec_or_original},
    };
    use totp_rs::{Algorithm, TOTP};

    Config::set_option("enable-file-transfer".into(), "Y".into());
    Config::set_option("enable-terminal".into(), "Y".into());
    Config::set_option("verification-method".into(), "use-both-passwords".into());
    Config::set_option("approve-mode".into(), "click".into());
    let server = librustdesk::new();

    let accepted = loopback_session(&server, 2, "");
    let request = wait_event(observed, |event| event["type"] == "incoming_request");
    let id = request["conn_id"].as_u64().unwrap() as u32;
    assert_eq!(request["ip"], "127.0.0.1");
    assert_eq!(request["authorized"], false);
    assert!(!request["peer_id"].as_str().unwrap().is_empty());
    assert!(request["name"].is_string());
    assert_eq!(kfr_rd_incoming_accept(id), 0);
    wait_event(observed, |event| {
        event["type"] == "incoming_connected" && event["conn_id"] == id
    });
    wait_connected(observed, accepted);
    assert!(kfr_rd_incoming_accept(id) < 0);
    assert!(kfr_rd_incoming_reject(id) < 0);
    assert_eq!(kfr_rd_incoming_disconnect(id), 0);
    wait_event(observed, |event| {
        event["type"] == "incoming_closed" && event["conn_id"] == id
    });
    assert!(kfr_rd_incoming_disconnect(id) < 0);
    kfr_rd_session_disconnect(accepted);

    let rejected = loopback_session(&server, 2, "");
    let request = wait_event(observed, |event| {
        event["type"] == "incoming_request" && event["conn_id"] != id
    });
    let id = request["conn_id"].as_u64().unwrap() as u32;
    assert_eq!(kfr_rd_incoming_reject(id), 0);
    wait_event(observed, |event| {
        event["type"] == "incoming_closed" && event["conn_id"] == id
    });
    assert!(kfr_rd_incoming_accept(id) < 0);
    kfr_rd_session_disconnect(rejected);

    Config::set_option("approve-mode".into(), "password".into());
    let temporary = password_security::temporary_password();
    assert_eq!(
        rpc("set_remote_assist_enabled", json!({"enabled": false})),
        json!({"ok": true, "enabled": false})
    );
    let blocked = loopback_session(&server, 2, &temporary);
    wait_event(observed, |event| {
        event["type"] == "session_state" && event["session_handle"] == blocked
            && event["state"] == "auth_required"
    });
    kfr_rd_session_disconnect(blocked);
    assert_eq!(rpc("set_permanent_password", json!({"password":"TEST_TOKEN"}))["ok"], true);
    let unattended = loopback_session(&server, 2, "TEST_TOKEN");
    wait_connected(observed, unattended);
    kfr_rd_session_disconnect(unattended);
    verify_reconnect(&server, observed);
    assert_eq!(rpc("clear_permanent_password", json!({}))["has_password"], false);
    assert_eq!(rpc("get_remote_assist_enabled", json!({})), json!({"enabled": false}));
    assert_eq!(
        rpc("set_remote_assist_enabled", json!({"enabled": true})),
        json!({"ok": true, "enabled": true})
    );
    let retry = loopback_session(&server, 2, "incorrect");
    let retry_event = wait_event(observed, |event| {
        event["type"] == "session_password_required" && event["handle"] == retry
    });
    assert_eq!(retry_event["is_retry"], true);
    kfr_rd_session_disconnect(retry);

    let totp = TOTP::new(
        Algorithm::SHA1,
        6,
        1,
        30,
        b"TEST_TOKEN_0123456789".to_vec(),
        None,
        "example.test".into(),
    )
    .unwrap();
    let two_factor = json!({
        "name": "example.test",
        "secret": encrypt_vec_or_original(&totp.secret, "00", 1024),
        "digits": 6,
        "created_at": 0,
    });
    Config::set_option("2fa".to_owned(), two_factor.to_string());
    let pending = loopback_session(&server, 2, &password_security::temporary_password());
    wait_event(observed, |event| {
        event["type"] == "session_state" && event["session_handle"] == pending
            && event["state"] == "two_factor_required"
    });
    assert_eq!(rpc("set_remote_assist_enabled", json!({"enabled":false}))["ok"], true);
    let code = CString::new(totp.generate_current().unwrap()).unwrap();
    assert_eq!(unsafe { kfr_rd_session_submit_2fa(pending, code.as_ptr(), 0) }, 0);
    wait_event(observed, |event| {
        event["type"] == "session_state" && event["session_handle"] == pending
            && event["state"] == "auth_required"
    });
    kfr_rd_session_disconnect(pending);
    assert_eq!(rpc("set_remote_assist_enabled", json!({"enabled":true}))["ok"], true);
    let files = loopback_session(&server, 2, &password_security::temporary_password());
    wait_event(observed, |event| {
        event["type"] == "session_2fa_required" && event["handle"] == files
    });
    unsafe {
        assert!(kfr_rd_session_submit_2fa(files, ptr::null(), 0) < 0);
        assert!(kfr_rd_session_submit_2fa(files, c"not-a-code".as_ptr(), 0) < 0);
        assert!(kfr_rd_session_submit_2fa(files, c"123456".as_ptr(), 2) < 0);
    }
    let code = CString::new(totp.generate_current().unwrap()).unwrap();
    assert_eq!(
        unsafe { kfr_rd_session_submit_2fa(files, code.as_ptr(), 0) },
        0
    );
    wait_connected(observed, files);
    Config::set_option("2fa".to_owned(), String::new());
    verify_file_commands(observed, directory, files);
    kfr_rd_session_disconnect(files);

    let terminal = loopback_session(&server, 3, &password_security::temporary_password());
    wait_connected(observed, terminal);
    assert!(
        terminal_call(
            terminal,
            "open",
            json!({"terminal_id":7,"rows":0,"cols":80})
        ) < 0
    );
    assert_eq!(
        terminal_call(
            terminal,
            "open",
            json!({"terminal_id":7,"rows":24,"cols":80})
        ),
        0
    );
    let opened = wait_event(observed, |event| {
        event["type"] == "terminal_output"
            && event["handle"] == terminal
            && event["terminal_id"] == 7
            && event["data_base64"] == ""
    });
    assert_eq!(opened["closed"], false, "{opened}");
    assert_eq!(
        terminal_call(
            terminal,
            "resize",
            json!({"terminal_id":7,"rows":28,"cols":100})
        ),
        0
    );
    let command = if cfg!(windows) {
        "echo ('TEST_' + 'TERMINAL')\r"
    } else {
        "printf '%s%s\\n' TEST_ TERMINAL\r"
    };
    assert_eq!(
        terminal_call(terminal, "input", json!({"terminal_id":7,"data":command})),
        0
    );
    wait_event(observed, |event| {
        event["type"] == "terminal_output"
            && event["handle"] == terminal
            && event["terminal_id"] == 7
            && event["data_base64"]
                .as_str()
                .and_then(|data| STANDARD.decode(data).ok())
                .is_some_and(|data| {
                    data.windows(b"TEST_TERMINAL".len())
                        .any(|part| part == b"TEST_TERMINAL")
                })
    });
    assert_eq!(
        terminal_call(terminal, "close", json!({"terminal_id":7})),
        0
    );
    wait_event(observed, |event| {
        event["type"] == "terminal_output"
            && event["handle"] == terminal
            && event["terminal_id"] == 7
            && event["closed"] == true
    });
    kfr_rd_session_disconnect(terminal);
}

fn loopback_session(server: &librustdesk::ServerPtr, mode: i32, password: &str) -> u64 {
    use hbb_common::tokio::net::TcpListener as AsyncListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = CString::new(listener.local_addr().unwrap().to_string()).unwrap();
    let password = CString::new(password).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = server.clone();
    config::STATE
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .runtime
        .spawn(async move {
            let listener = AsyncListener::from_std(listener).unwrap();
            serve_loopback_connection(&listener, &server).await;
        });
    let handle = unsafe { kfr_rd_session_connect(peer.as_ptr(), password.as_ptr(), mode) };
    assert_ne!(handle, 0);
    handle
}

async fn serve_loopback_connection(
    listener: &hbb_common::tokio::net::TcpListener,
    server: &librustdesk::ServerPtr,
) {
    use hbb_common::{Stream, tcp::FramedStream};
    use librustdesk::{Connection, admit_unauthorized};

    let (socket, address) = listener.accept().await.unwrap();
    let id = server.write().unwrap().get_new_id();
    let unauthorized = admit_unauthorized(id, address.ip()).unwrap();
    Connection::start(
        address,
        Stream::Tcp(FramedStream::from(socket, address)),
        id,
        std::sync::Arc::downgrade(server),
        Default::default(),
        unauthorized,
    ).await;
}

fn verify_reconnect(server: &librustdesk::ServerPtr, observed: &Mutex<Vec<Value>>) {
    use hbb_common::tokio::{self, net::TcpListener as AsyncListener, sync::oneshot};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let peer = CString::new(listener.local_addr().unwrap().to_string()).unwrap();
    let (end_first, first_ended) = oneshot::channel::<()>();
    let server = server.clone();
    config::STATE.lock().unwrap().as_ref().unwrap().runtime.spawn(async move {
        let listener = AsyncListener::from_std(listener).unwrap();
        tokio::select! {
            _ = first_ended => {}
            _ = serve_loopback_connection(&listener, &server) => {}
        }
        serve_loopback_connection(&listener, &server).await;
    });
    let handle = unsafe { kfr_rd_session_connect(peer.as_ptr(), c"TEST_TOKEN".as_ptr(), 2) };
    wait_connected(observed, handle);
    observed.lock().unwrap().retain(|event| {
        !(event["type"] == "session_state" && event["session_handle"] == handle
            && event["state"] == "connected")
    });
    end_first.send(()).unwrap();
    let event = wait_event(observed, |event| {
        event["type"] == "session_state" && event["session_handle"] == handle
            && event["state"] == "reconnecting"
    });
    assert_eq!(event["attempt"], 1);
    assert_eq!(event["max_attempts"], 5);
    wait_connected(observed, handle);
    kfr_rd_session_disconnect(handle);
}

fn wait_connected(observed: &Mutex<Vec<Value>>, handle: u64) {
    wait_event(observed, |event| {
        event["type"] == "session_state"
            && event["session_handle"] == handle
            && event["state"] == "connected"
    });
}

fn terminal_call(handle: u64, op: &str, parameters: Value) -> i32 {
    let op = CString::new(op).unwrap();
    let parameters = CString::new(parameters.to_string()).unwrap();
    unsafe { kfr_rd_session_terminal_call(handle, op.as_ptr(), parameters.as_ptr()) }
}

pub(super) fn verify_session(observed: &Mutex<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = CString::new(listener.local_addr().unwrap().to_string()).unwrap();
    let handle = unsafe { kfr_rd_session_connect(target.as_ptr(), c"".as_ptr(), 2) };
    assert_ne!(handle, 0);
    listener.set_nonblocking(true).unwrap();
    let (accepted, wait) = mpsc::channel();
    let (close, close_requested) = mpsc::channel();
    let peer = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((socket, _)) => {
                    accepted.send(true).unwrap();
                    close_requested.recv_timeout(Duration::from_secs(5)).ok();
                    drop(socket);
                    return;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(_) => {
                    accepted.send(false).unwrap();
                    return;
                }
            }
        }
    });
    assert!(wait.recv_timeout(Duration::from_secs(6)).unwrap());
    let stats = take_json(kfr_rd_session_stats_json(handle));
    assert_eq!(stats["engine"], "rustdesk");
    assert_eq!(rpc("send_gamepad_event", json!({
        "session_handle": handle, "controller_number": 0, "active_gamepad_mask": 1,
        "button_flags": 0, "left_trigger": 0, "right_trigger": 0,
        "left_stick_x": 0, "left_stick_y": 0, "right_stick_x": 0, "right_stick_y": 0,
    }))["ok"], false);
    for key in ["fps", "rtt_ms", "width", "height", "bitrate_kbps"] {
        assert!(stats[key].is_number());
    }
    for key in ["route_tag", "codec"] {
        assert!(stats[key].is_string());
    }
    // 真实连接尚未通过登录，且文件传输会话不允许桌面控制。
    assert_eq!(
        rpc("set_stream_preset", json!({"preset":"smooth_144","session_handle":handle}))["ok"],
        false,
    );
    assert_eq!(
        rpc("set_preferred_codec", json!({"codec":"av1","session_handle":handle}))["ok"],
        false,
    );
    assert!(kfr_rd_session_set_fps(handle, 60) < 0);
    assert!(kfr_rd_session_switch_display(handle, 0) < 0);
    assert!(kfr_rd_session_set_privacy_mode(handle, 1) < 0);
    assert!(kfr_rd_session_set_audio_mute(handle, 1) < 0);
    assert!(kfr_rd_session_send_sas(handle) < 0);
    unsafe {
        assert!(kfr_rd_session_send_input_json(handle, ptr::null()) < 0);
        assert!(kfr_rd_session_send_input_json(handle, c"{".as_ptr()) < 0);
        assert!(
            kfr_rd_session_send_input_json(
                handle,
                c"{\"type\":\"mouse_move\",\"x\":0.5,\"y\":0.5}".as_ptr()
            ) < 0
        );
        assert!(kfr_rd_session_send_files_json(handle, c"[]".as_ptr()) < 0);
        assert!(kfr_rd_session_send_files_json(handle, c"[\"/example.txt\"]".as_ptr()) < 0);
    }
    kfr_rd_session_set_video_callback(handle, None, ptr::null_mut());
    kfr_rd_session_disconnect(handle);
    close.send(()).unwrap();
    peer.join().unwrap();
    kfr_rd_session_disconnect(handle);
    assert_eq!(take_json(kfr_rd_session_stats_json(handle))["ok"], false);
    assert!(kfr_rd_session_set_fps(handle, 60) < 0);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !observed.lock().unwrap().iter().any(|event| {
        event["session_handle"] == handle
            && event["type"] == "session_state"
            && event["state"] == "closed"
    }) {
        assert!(
            Instant::now() < deadline,
            "did not receive the session close event"
        );
        thread::sleep(Duration::from_millis(10));
    }
}
