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
    let config_dir = Config::file().parent().unwrap().canonicalize().unwrap();
    assert!(config_dir.starts_with(temporary.path().canonicalize().unwrap()));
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
    verify_full_duplex(&observed, temporary.path());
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

fn verify_full_duplex(observed: &Mutex<Vec<Value>>, directory: &std::path::Path) {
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

fn verify_file_commands(observed: &Mutex<Vec<Value>>, directory: &std::path::Path, handle: u64) {
    let source = directory.join("source.txt");
    let uploaded = directory.join("uploaded.txt");
    let downloaded = directory.join("downloaded.txt");
    let folder = directory.join("folder");
    std::fs::write(&source, b"TEST_FILE").unwrap();
    for is_remote in [false, true] {
        assert_eq!(
            fs_call(
                handle,
                "read_dir",
                json!({"path":directory, "is_remote":is_remote})
            )["ok"],
            true
        );
        let listing = wait_event(observed, |event| {
            event["type"] == "fs_dir_list"
                && event["handle"] == handle
                && event["is_local"] == !is_remote
                && event["path"] == directory.to_str().unwrap()
        });
        let entries = listing["entries"].as_array().unwrap();
        let entry = entries
            .iter()
            .find(|entry| entry["name"] == "source.txt")
            .unwrap();
        assert_eq!(entry["path"], source.to_str().unwrap());
        assert_eq!(entry["size"], 9);
        assert_eq!(entry["is_dir"], false);
        assert!(entry["modified"].as_u64().is_some_and(|time| time > 0));
    }
    for (op, params) in [
        ("create_dir", json!({"path":folder})),
        ("upload", json!({"path":source,"to":uploaded})),
        ("download", json!({"path":uploaded,"to":downloaded})),
    ] {
        let response = fs_call(handle, op, params);
        let job = response["job_id"]
            .as_i64()
            .unwrap_or_else(|| panic!("{response}"));
        let finished = wait_event(observed, |event| {
            event["type"] == "fs_job_progress"
                && event["handle"] == handle
                && event["job_id"] == job
                && event["done"] == true
        });
        assert_eq!(finished["error"], "", "{finished}");
    }
    assert!(folder.is_dir());
    assert_eq!(std::fs::read(&uploaded).unwrap(), b"TEST_FILE");
    assert_eq!(std::fs::read(&downloaded).unwrap(), b"TEST_FILE");

    std::fs::write(&downloaded, b"DIFFERENT").unwrap();
    let response = fs_call(handle, "download", json!({"path":uploaded,"to":downloaded}));
    let job_id = response["job_id"].as_i64().unwrap();
    let collision = wait_event(observed, |event| {
        event["type"] == "fs_override_confirm"
            && event["handle"] == handle
            && event["job_id"] == job_id
    });
    assert_eq!(collision["path"], downloaded.to_str().unwrap());
    assert_eq!(collision["is_upload"], false);
    assert_eq!(
        fs_call(
            handle,
            "confirm_override",
            json!({
                "job_id":job_id, "file_num":collision["file_num"], "need_override":false, "is_upload":false,
            })
        )["ok"],
        true
    );
    wait_event(observed, |event| {
        event["type"] == "fs_job_progress"
            && event["handle"] == handle
            && event["job_id"] == job_id
            && event["done"] == true
    });
    assert_eq!(std::fs::read(&downloaded).unwrap(), b"DIFFERENT");

    let canceled = fs_call(handle, "download", json!({"path":uploaded,"to":downloaded}));
    let pending = wait_event(observed, |event| {
        event["type"] == "fs_override_confirm"
            && event["handle"] == handle
            && event["job_id"] == canceled["job_id"]
    });
    assert_eq!(
        fs_call(handle, "cancel", json!({"job_id":pending["job_id"]}))["ok"],
        true
    );
    assert_eq!(
        fs_call(
            handle,
            "confirm_override",
            json!({
                "job_id":pending["job_id"], "file_num":pending["file_num"], "need_override":true, "is_upload":false,
            })
        )["ok"],
        true
    );
    let next_path = directory.join("after-cancel.txt");
    let next = fs_call(handle, "download", json!({"path":uploaded, "to":next_path}));
    let finished = wait_event(observed, |event| {
        event["type"] == "fs_job_progress"
            && event["handle"] == handle
            && event["job_id"] == next["job_id"]
            && event["done"] == true
    });
    assert_eq!(finished["error"], "", "{finished}");
    assert_eq!(std::fs::read(&next_path).unwrap(), b"TEST_FILE");
    assert_eq!(std::fs::read(&downloaded).unwrap(), b"DIFFERENT");
    let remove = fs_call(handle, "remove", json!({"path":uploaded}));
    wait_event(observed, |event| {
        event["type"] == "fs_job_progress"
            && event["handle"] == handle
            && event["job_id"] == remove["job_id"]
            && event["done"] == true
    });
    assert!(!uploaded.exists());

    for is_remote in [false, true] {
        let parent = folder.join(if is_remote { "remote" } else { "local" });
        let child = parent.join("keep");
        std::fs::create_dir_all(&child).unwrap();
        let remove = fs_call(
            handle,
            "remove",
            json!({"path":parent, "is_dir":true, "is_remote":is_remote}),
        );
        let result = wait_event(observed, |event| {
            event["type"] == "fs_job_progress"
                && event["handle"] == handle
                && event["job_id"] == remove["job_id"]
                && event["done"] == true
        });
        assert!(!result["error"].as_str().unwrap().is_empty());
        assert!(child.is_dir());
    }
}

fn loopback_session(server: &librustdesk::ServerPtr, mode: i32, password: &str) -> u64 {
    use hbb_common::{Stream, tcp::FramedStream, tokio::net::TcpListener as AsyncListener};
    use librustdesk::{Connection, admit_unauthorized};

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
            let (socket, address) = listener.accept().await.unwrap();
            let id = server.write().unwrap().get_new_id();
            let unauthorized = admit_unauthorized(id, address.ip()).unwrap();
            Connection::start(
                address,
                Stream::Tcp(FramedStream::from(socket, address)),
                id,
                std::sync::Arc::downgrade(&server),
                Default::default(),
                unauthorized,
            )
            .await;
        });
    let handle = unsafe { kfr_rd_session_connect(peer.as_ptr(), password.as_ptr(), mode) };
    assert_ne!(handle, 0);
    handle
}

fn wait_connected(observed: &Mutex<Vec<Value>>, handle: u64) {
    wait_event(observed, |event| {
        event["type"] == "session_state"
            && event["session_handle"] == handle
            && event["state"] == "connected"
    });
}

fn wait_event(observed: &Mutex<Vec<Value>>, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let events = observed.lock().unwrap();
        if let Some(event) = events.iter().find(|event| predicate(event)) {
            return event.clone();
        }
        assert!(
            Instant::now() < deadline,
            "missing event; received {events:?}"
        );
        drop(events);
        thread::sleep(Duration::from_millis(10));
    }
}

fn fs_call(handle: u64, op: &str, parameters: Value) -> Value {
    let op = CString::new(op).unwrap();
    let parameters = CString::new(parameters.to_string()).unwrap();
    take_json(unsafe { kfr_rd_session_fs_call(handle, op.as_ptr(), parameters.as_ptr()) })
}

fn terminal_call(handle: u64, op: &str, parameters: Value) -> i32 {
    let op = CString::new(op).unwrap();
    let parameters = CString::new(parameters.to_string()).unwrap();
    unsafe { kfr_rd_session_terminal_call(handle, op.as_ptr(), parameters.as_ptr()) }
}

#[test]
fn authentication_prompt_events_preserve_legacy_password_state() {
    use librustdesk::InvokeUiSession;

    let (events, mut receiver) = config::Events::channel();
    let ui = session_ui::SessionUi::new(37, "123456789".to_owned(), events);
    ui.msgbox("input-2fa", "Code required", "Enter the code", "", false);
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
        json!({"type":"session_password_required", "handle":37, "title":"Wrong password",
               "text":"Try again?", "is_retry":true})
    );
    assert_eq!(
        receiver.try_recv().unwrap(),
        json!({"type":"session_state", "session_handle":37, "state":"error"})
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

#[test]
fn windows_drive_listing_returns_an_absolute_drive_root() {
    use base::message_proto::{FileEntry, FileType, PeerInfo};
    use librustdesk::InvokeUiSession;

    let (events, mut receiver) = config::Events::channel();
    let ui = session_ui::SessionUi::new(37, "123456789".to_owned(), events);
    ui.set_peer_info(&PeerInfo {
        platform: "Windows".into(),
        ..Default::default()
    });
    ui.update_folder_files(
        0,
        &vec![FileEntry {
            name: "C:".into(),
            entry_type: FileType::DirDrive.into(),
            ..Default::default()
        }],
        "/".into(),
        false,
        false,
    );
    let listing = std::iter::from_fn(|| receiver.try_recv().ok())
        .find(|event| event["type"] == "fs_dir_list")
        .unwrap();
    assert_eq!(listing["entries"][0]["path"], "C:\\");
    assert_eq!(listing["entries"][0]["is_dir"], true);
}

fn verify_permanent_password() {
    assert_eq!(
        rpc("get_permanent_password_status", json!({})),
        json!({"has_password": false, "verification_method": "use-both-passwords", "allow_same_account": true})
    );
    for invalid in [json!("invalid"), Value::Null, json!(1)] {
        assert_eq!(
            rpc(
                "set_permanent_password",
                json!({"password": "TEST_TOKEN", "verification_method": invalid})
            )["ok"],
            false
        );
    }
    assert_eq!(
        rpc("get_permanent_password_status", json!({}))["has_password"],
        false
    );
    assert_eq!(
        rpc(
            "set_permanent_password",
            json!({"password": "TEST_TOKEN", "verification_method": "use-permanent-password"})
        ),
        json!({"ok": true})
    );
    assert_eq!(
        rpc("get_permanent_password_status", json!({})),
        json!({"has_password": true, "verification_method": "use-permanent-password", "allow_same_account": true})
    );
    assert!(Config::file().is_file());
    assert!(
        !std::fs::read_to_string(Config::file())
            .unwrap()
            .contains("TEST_TOKEN")
    );
    assert_eq!(
        rpc("set_permanent_password", json!({"password": ""}))["ok"],
        true
    );
    assert_eq!(
        rpc("get_permanent_password_status", json!({})),
        json!({"has_password": false, "verification_method": "use-permanent-password", "allow_same_account": true})
    );
    assert_eq!(
        rpc("set_allow_same_account", json!({"enabled": false})),
        json!({"ok": true, "allow_same_account": false})
    );
    assert_eq!(
        rpc("get_permanent_password_status", json!({}))["allow_same_account"],
        false
    );
    assert_eq!(
        rpc("set_allow_same_account", json!({"enabled": true})),
        json!({"ok": true, "allow_same_account": true})
    );

    for (path, params) in [
        (Config::file(), json!({"password": "TEST_TOKEN"})),
        (
            Config2::file(),
            json!({"password":"", "verification_method":"use-both-passwords"}),
        ),
    ] {
        let original = path.with_extension("test-backup");
        std::fs::rename(&path, &original).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(rpc("set_permanent_password", params)["ok"], false);
        assert_eq!(
            rpc("get_permanent_password_status", json!({})),
            json!({"has_password": false, "verification_method": "use-permanent-password", "allow_same_account": true})
        );
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(original, path).unwrap();
    }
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
