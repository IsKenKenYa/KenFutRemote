use std::{
    ffi::{CStr, CString, c_char, c_void},
    net::TcpListener,
    ptr,
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use hbb_common::config::{Config, Config2, PeerConfig};
use serde_json::{Value, json};

use crate::*;

#[test]
fn reports_abi_version_one() {
    assert_eq!(kfr_rd_abi_version(), 1);
}

#[test]
fn rejects_bad_arguments_without_initializing() {
    unsafe {
        assert!(kfr_rd_init(ptr::null()) < 0);
        assert_eq!(kfr_rd_session_connect(ptr::null(), c"".as_ptr(), 0), 0);
        assert_eq!(kfr_rd_session_connect(c"123".as_ptr(), ptr::null(), 0), 0);
        assert!(take_json(kfr_rd_rpc_call(ptr::null(), c"{}".as_ptr()))["ok"] == false);
        assert!(take_json(kfr_rd_rpc_call(c"list_peers".as_ptr(), ptr::null()))["ok"] == false);
        kfr_rd_free_string(ptr::null_mut());
    }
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
    assert!(!identity["one_time_password"].as_str().unwrap().is_empty());
    assert!(identity["online_state"].is_string());
    let changed = rpc("refresh_one_time_password", json!({}));
    assert_ne!(changed["one_time_password"], identity["one_time_password"]);
    assert_eq!(
        rpc("get_local_identity", json!({}))["one_time_password"],
        changed["one_time_password"]
    );

    let mut local_peer = PeerConfig::default();
    local_peer.info.platform = "Linux".into();
    local_peer.store("123456789");
    assert!(Config::file().starts_with(temporary.path().canonicalize().unwrap()));
    let peer_id = json!({"id":"123456789"});
    assert_eq!(
        rpc("list_peers", json!({}))["peers"][0]["platform"],
        "Linux"
    );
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
    assert_eq!(peer["favorite"], true);
    assert_eq!(
        rpc("set_peer_alias", json!({"id": "123456789", "alias":""}))["ok"],
        true
    );
    assert_eq!(rpc("list_peers", json!({}))["peers"][0]["alias"], "");
    assert_eq!(rpc("remove_peer", peer_id.clone())["ok"], true);
    assert_eq!(rpc("remove_peer", peer_id)["ok"], true);
    assert_eq!(rpc("list_peers", json!({}))["peers"], json!([]));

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

fn verify_session(observed: &Mutex<Vec<Value>>) {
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
    for key in ["fps", "rtt_ms", "width", "height", "bitrate_kbps"] {
        assert!(stats[key].is_number());
    }
    for key in ["route_tag", "codec"] {
        assert!(stats[key].is_string());
    }
    // 真实连接尚未通过登录，且文件传输会话不允许桌面控制。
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

unsafe extern "C" fn record_event(event: *const c_char, data: *mut c_void) {
    let events = unsafe { &*data.cast::<Mutex<Vec<Value>>>() };
    if let Ok(value) = serde_json::from_slice(unsafe { CStr::from_ptr(event) }.to_bytes()) {
        events.lock().unwrap().push(value);
    }
}

fn rpc(method: &str, parameters: Value) -> Value {
    let method = CString::new(method).unwrap();
    let parameters = CString::new(parameters.to_string()).unwrap();
    take_json(unsafe { kfr_rd_rpc_call(method.as_ptr(), parameters.as_ptr()) })
}

fn take_json(pointer: *mut c_char) -> Value {
    assert!(!pointer.is_null());
    unsafe {
        let result = serde_json::from_slice(CStr::from_ptr(pointer).to_bytes());
        kfr_rd_free_string(pointer);
        result.unwrap()
    }
}
