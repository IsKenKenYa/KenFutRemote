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

const BOOTSTRAP_PAYLOAD: &str = r#"{
    "api_url":"https://api.example.test/", "id_server":"id.example.test:21116",
    "relay_server":"relay.example.test:21117", "public_key":"TEST_KEY",
    "stun_addr":"stun.example.test:3478", "derp_ws_url":"wss://relay.example.test/derp",
    "signal_ws_url":"wss://api.example.test/api/v1/signal/ws",
    "udp_relay_addr":"relay.example.test:21118", "access_code":"kfr://TEST_CODE",
    "allow_register":false, "server_version":"1.2.3"
}"#;

#[test]
fn bootstrap_parses_required_and_optional_server_fields() {
    let parsed = api::parse_bootstrap_response(BOOTSTRAP_PAYLOAD).unwrap();
    assert_eq!(parsed.api_url, "https://api.example.test");
    assert_eq!(parsed.id_server, "id.example.test:21116");
    assert_eq!(parsed.relay_server, "relay.example.test:21117");
    assert_eq!(parsed.public_key, "TEST_KEY");
    assert_eq!(parsed.stun_addr.as_deref(), Some("stun.example.test:3478"));
    assert_eq!(parsed.signal_ws_url.as_deref(), Some("wss://api.example.test/api/v1/signal/ws"));
    assert_eq!(parsed.udp_relay_addr.as_deref(), Some("relay.example.test:21118"));
    assert_eq!(parsed.access_code.as_deref(), Some("kfr://TEST_CODE"));
    assert_eq!(parsed.derp_ws_url.as_deref(), Some("wss://relay.example.test/derp"));
    assert_eq!(parsed.allow_register, Some(false));
    assert_eq!(parsed.server_version.as_deref(), Some("1.2.3"));

    let mut body: Value = serde_json::from_str(BOOTSTRAP_PAYLOAD).unwrap();
    for field in ["stun_addr", "derp_ws_url", "allow_register", "server_version"] {
        body.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(api::parse_bootstrap_response(&body.to_string()).unwrap().allow_register, None);
    for field in ["api_url", "id_server", "relay_server", "public_key"] {
        let mut invalid = body.clone();
        invalid.as_object_mut().unwrap().remove(field);
        assert!(api::parse_bootstrap_response(&invalid.to_string()).is_err());
        invalid[field] = json!(" ");
        assert!(api::parse_bootstrap_response(&invalid.to_string()).is_err());
    }
    body["api_url"] = json!("api.example.test");
    assert!(api::parse_bootstrap_response(&body.to_string()).is_err());
    assert!(api::parse_bootstrap_response("{").is_err());
}

#[test]
fn trust_ticket_uses_server_signature_and_checks_local_policy_and_replay() {
    use hbb_common::{
        base64::{Engine as _, engine::general_purpose::STANDARD},
        sodiumoxide::crypto::sign,
    };
    use librustdesk::embedded_cm::{TrustTicket, TrustTicketReplay, verify_trust_ticket};

    hbb_common::sodiumoxide::init().unwrap();
    let (key, secret) = sign::gen_keypair();
    let (other_key, other_secret) = sign::gen_keypair();
    let key = STANDARD.encode(key.as_ref());
    // 服务端按这个字段顺序生成签名。
    let canonical = br#"{"nonce":"nonce-1","caller_user_id":"user-1","target_peer_id":"peer-1","exp":110}"#;
    let signature = sign::sign_detached(canonical, &secret);
    let mut body: Value = serde_json::from_slice(canonical).unwrap();
    body["signature"] = json!(STANDARD.encode(signature.to_bytes()));
    body["public_key"] = json!(key);
    let encode = |body: Value| serde_json::from_value::<TrustTicket>(body).unwrap().encode().unwrap();
    let token = encode(body.clone());
    let mut replay = TrustTicketReplay::default();
    for (server_key, peer, user, now, allow) in [
        (STANDARD.encode(other_key.as_ref()), "peer-1", "user-1", 100, true),
        (key.clone(), "peer-2", "user-1", 100, true),
        (key.clone(), "peer-1", "user-2", 100, true),
        (key.clone(), "peer-1", "user-1", 110, true),
        (key.clone(), "peer-1", "user-1", 100, false),
    ] {
        assert!(verify_trust_ticket(&token, &server_key, peer, user, now, allow, &mut replay).is_err());
    }
    let mut tampered = body.clone();
    tampered["exp"] = json!(120);
    assert!(verify_trust_ticket(&encode(tampered), &key, "peer-1", "user-1", 100, true, &mut replay).is_err());
    let mut forged = body.clone();
    forged["signature"] = json!(STANDARD.encode(sign::sign_detached(canonical, &other_secret).to_bytes()));
    assert!(verify_trust_ticket(&encode(forged), &key, "peer-1", "user-1", 100, true, &mut replay).is_err());

    assert_eq!(verify_trust_ticket(&token, &key, "peer-1", "user-1", 100, true, &mut replay), Ok(110));
    assert!(verify_trust_ticket(&token, &key, "peer-1", "user-1", 100, true, &mut replay).is_err());
    let renewed = br#"{"nonce":"nonce-1","caller_user_id":"user-1","target_peer_id":"peer-1","exp":120}"#;
    body["exp"] = json!(120);
    body["signature"] = json!(STANDARD.encode(sign::sign_detached(renewed, &secret).to_bytes()));
    assert_eq!(verify_trust_ticket(&encode(body), &key, "peer-1", "user-1", 110, true, &mut replay), Ok(120));
}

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

    let mut local_peer = PeerConfig::default();
    local_peer.info.platform = "Linux".into();
    local_peer.store("123456789");
    verify_stream_preferences();
    crate::rpc::verify_multi_protocol_rpcs();
    crate::rpc::verify_auto_lock_rpcs();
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

fn verify_bootstrap_rpc() {
    use std::io::{BufRead, BufReader, Write};

    let before = rpc("get_server_config", json!({}));
    for bad in [
        "example.test",
        "https:example.test",
        "ftp://example.test",
        "https://example.test?x=1",
    ] {
        assert_eq!(
            rpc("bootstrap_server", json!({"server_url":bad}))["ok"],
            false
        );
    }
    assert_eq!(rpc("get_server_config", json!({})), before);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("bootstrap test listener: {error}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(&socket);
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        assert_eq!(request.trim_end(), "GET /api/v1/bootstrap HTTP/1.1");
        loop {
            request.clear();
            assert_ne!(reader.read_line(&mut request).unwrap(), 0);
            if request == "\r\n" {
                break;
            }
        }
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BOOTSTRAP_PAYLOAD}",
            BOOTSTRAP_PAYLOAD.len(),
        )
        .unwrap();
    });
    let result = rpc("bootstrap_server", json!({"server_url":format!("http://{address}///")}));
    worker.join().unwrap();
    let saved = json!({
        "api_server": "https://api.example.test",
        "id_server": "id.example.test:21116",
        "relay_server": "relay.example.test:21117",
        "key": "TEST_KEY",
        "signal_ws_url": "wss://api.example.test/api/v1/signal/ws",
        "udp_relay_addr": "relay.example.test:21118",
        "stun_addr": "stun.example.test:3478",
        "access_code": "kfr://TEST_CODE",
    });
    let mut response = saved.clone();
    response["allow_register"] = json!(false);
    response["server_version"] = json!("1.2.3");
    assert_eq!(result, response);
    assert_eq!(rpc("get_server_config", json!({})), saved);
}

fn verify_stream_preferences() {
    use base::message_proto::supported_decoding::PreferCodec;
    use scrap::codec::Decoder;

    let peer = "123456789";
    for (preset, fps, quality) in [
        ("balanced_60", 60, "best"),
        ("smooth_144", 144, "best"),
        ("ultra_240", 240, "best"),
    ] {
        assert_eq!(
            rpc("set_stream_preset", json!({"preset":preset, "peer_id":peer})),
            json!({"ok":true, "preset":preset, "target_fps":fps}),
        );
        let config = PeerConfig::load(peer);
        assert_eq!(config.options["kfr-stream-preset"], preset);
        assert_eq!(config.options["custom-fps"], fps.to_string());
        assert_eq!(config.image_quality, quality);
    }
    assert_eq!(
        rpc("set_stream_preset", json!({"preset":"smooth_144"})),
        json!({"ok":true, "preset":"smooth_144", "target_fps":144}),
    );
    assert_eq!(Config::get_option("custom-fps"), "144");
    assert_eq!(PeerConfig::load(peer).options["custom-fps"], "240");
    for (codec, expected) in [
        ("h265", PreferCodec::H265),
        ("h264", PreferCodec::H264),
        ("av1", PreferCodec::AV1),
        ("auto", PreferCodec::Auto),
    ] {
        assert_eq!(
            rpc("set_preferred_codec", json!({"codec":codec, "peer_id":peer})),
            json!({"ok":true, "codec":codec}),
        );
        assert_eq!(Config::get_option("codec-preference"), codec);
        assert_eq!(PeerConfig::load(peer).options["codec-preference"], codec);
        for id in [peer, "peer-without-override"] {
            let capabilities = Decoder::supported_decodings(Some(id), false, None, &vec![]);
            assert_eq!(capabilities.prefer.enum_value().unwrap(), expected);
        }
    }
    let legacy_peer = "legacy-auto-peer";
    PeerConfig::default().store(legacy_peer);
    assert_eq!(rpc("set_preferred_codec", json!({"codec":"h265"}))["ok"], true);
    for (id, expected) in [(legacy_peer, PreferCodec::H265), (peer, PreferCodec::Auto)] {
        let capabilities = Decoder::supported_decodings(Some(id), false, None, &vec![]);
        assert_eq!(capabilities.prefer.enum_value().unwrap(), expected);
    }
    let future_peer = "future-peer";
    assert_eq!(
        rpc("set_stream_preset", json!({"preset":"balanced_60", "peer_id":future_peer}))["ok"],
        true,
    );
    assert_eq!(
        rpc("set_preferred_codec", json!({"codec":"av1", "peer_id":future_peer}))["ok"],
        true,
    );
    rpc("list_peers", json!({}));
    let saved = PeerConfig::load(future_peer);
    assert_eq!(saved.options["kfr-stream-preset"], "balanced_60");
    assert_eq!(saved.options["codec-preference"], "av1");
    assert_eq!(rpc("set_preferred_codec", json!({"codec":"auto"}))["ok"], true);
    for (method, invalid) in [
        ("set_stream_preset", json!({"preset":"240"})),
        ("set_stream_preset", json!({"preset":"balanced_60", "peer_id":"../peer"})),
        ("set_stream_preset", json!({"preset":"balanced_60", "session_handle":0})),
        ("set_preferred_codec", json!({"codec":"hevc"})),
        ("set_preferred_codec", json!({"codec":"h265", "peer_id":""})),
        ("set_preferred_codec", json!({"codec":"h265", "session_handle":0})),
    ] {
        assert_eq!(rpc(method, invalid)["ok"], false);
    }
    assert_eq!(Config::get_option("custom-fps"), "144");
    assert_eq!(Config::get_option("codec-preference"), "auto");
}

#[cfg(target_os = "macos")]
fn verify_live_stream_preferences(observed: &Mutex<Vec<Value>>) {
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

fn verify_encrypted_trust_ticket_login() {
    use base::message_proto::{FileTransfer, LoginRequest, Message, login_response};
    use hbb_common::{
        Stream,
        protobuf::Message as _,
        sodiumoxide::crypto::secretbox,
        tcp::FramedStream,
        tokio::{self, net::{TcpListener as AsyncListener, TcpStream}},
    };
    use librustdesk::{Connection, admit_unauthorized, embedded_cm::{SessionCredential, set_same_account}};

    let server_config = config::ServerConfig::get();
    Config::set_id("bridge-test-host");
    let runtime = config::STATE.lock().unwrap().as_ref().unwrap().runtime.handle().clone();
    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let (info, serving) = runtime.block_on(async {
        let listener = AsyncListener::bind("127.0.0.1:0").await.unwrap();
        let ports = kfr_server::Ports {
            http: listener.local_addr().unwrap().port(), id: 21116, nat: 21115, relay: 21117, udp_relay: 21118,
        };
        let state = kfr_server::State::open(directory.path(), "127.0.0.1", ports, false, 200, "TEST_ADMIN_TOKEN_FOR_KFRS").await.unwrap();
        let router = state.router(None);
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap(); });
        (state.info().clone(), task)
    });
    let client = reqwest::blocking::Client::new();
    let credentials = json!({"username":"same-account", "password":"TEST_PASSWORD"});
    let user: Value = client.post(format!("{}/api/v1/admin/users", info.api_url))
        .bearer_auth("TEST_ADMIN_TOKEN_FOR_KFRS").json(&credentials).send().unwrap()
        .error_for_status().unwrap().json().unwrap();

    let invalid_code = kfr_server::encode_access_code(&info.bootstrap_url, "TEST_DIFFERENT_KEY");
    assert_eq!(rpc("bootstrap_server", json!({"server_url": invalid_code}))["ok"], false);
    let result = rpc("bootstrap_server", json!({"server_url": info.access_code}));
    assert_eq!(result["signal_ws_url"], info.signal_ws_url);
    assert_eq!(result["udp_relay_addr"], info.udp_relay_addr);
    assert_eq!(result["stun_addr"], info.stun_addr);
    assert_eq!(result["access_code"], info.access_code);
    let login = rpc("api_login", credentials);
    assert!(login["access_token"].as_str().is_some());
    assert_eq!(api::current_account().as_deref(), Some("same-account"));
    hbb_common::config::LocalConfig::update_options(|options, _| {
        options.insert("user_info".into(), json!({"name":"same-account"}).to_string());
    }).unwrap();
    set_same_account(None, None).unwrap();
    api::sync_self_device_if_logged_in();
    let refreshed: Value = serde_json::from_str(&hbb_common::config::LocalConfig::get_option("user_info")).unwrap();
    assert_eq!(refreshed["id"], user["id"]);
    assert_eq!(refreshed["name"], "same-account");
    let peer_id = Config::get_id();
    let issued = runtime.block_on(api::session_credential(&peer_id, String::new()));
    let ticket = match issued {
        Ok(SessionCredential::TrustTicket { ticket, .. }) => ticket,
        Ok(SessionCredential::Password(_)) => {
            let diagnostic = diagnostics::snapshot_json()["report"].as_str().unwrap_or_default().lines()
                .filter(|line| line.contains("trust-ticket") || line.contains("sysinfo")).collect::<Vec<_>>().join("\n");
            panic!("Expected an account trust ticket, got password fallback\n{diagnostic}");
        }
        Err(api::SessionCredentialError::Transient(error) | api::SessionCredentialError::Fatal(error)) => {
            panic!("Could not obtain trust ticket: {error}");
        }
    };

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let listener = AsyncListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (client, (host, remote)) = tokio::try_join!(TcpStream::connect(address), listener.accept()).unwrap();
            let mut host = Stream::Tcp(FramedStream::from(host, remote));
            let mut client = Stream::Tcp(FramedStream::from(client, address));
            let key = secretbox::gen_key();
            client.set_key(key.clone());
            host.set_key(key);
            let server = librustdesk::new();
            let id = server.write().unwrap().get_new_id();
            let unauthorized = admit_unauthorized(id, remote.ip()).unwrap();
            let serving = Connection::start(
                remote, host, id, std::sync::Arc::downgrade(&server), Default::default(), unauthorized,
            );
            let login = async move {
                let challenge = Message::parse_from_bytes(&client.next().await.unwrap().unwrap()).unwrap();
                assert!(challenge.hash().kfr_trust_ticket_supported);
                let mut request = LoginRequest {
                    username: peer_id,
                    my_id: "test-controller".to_owned(),
                    my_name: "Test controller".to_owned(),
                    kfr_trust_ticket: ticket,
                    ..Default::default()
                };
                request.set_file_transfer(FileTransfer::new());
                let mut message = Message::new();
                message.set_login_request(request);
                client.send(&message).await.unwrap();
                loop {
                    let frame = client.next().await.unwrap().unwrap();
                    let message = Message::parse_from_bytes(&frame).unwrap();
                    if message.has_login_response() {
                        match message.login_response().union.as_ref() {
                            Some(login_response::Union::PeerInfo(_)) => break,
                            Some(login_response::Union::Error(error)) => {
                                panic!("Encrypted trust-ticket login failed: {error}");
                            }
                            _ => panic!("Empty login response"),
                        }
                    }
                }
            };
            tokio::join!(serving, login);
        }).await.unwrap();
    });
    let enrolled_server = config::ServerConfig::get();
    server_config.save().unwrap();
    assert_eq!(api::current_account(), None);
    enrolled_server.save().unwrap();
    assert_eq!(rpc("api_logout", json!({}))["ok"], true);
    serving.abort();
    assert!(runtime.block_on(serving).unwrap_err().is_cancelled());
    server_config.save().unwrap();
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
    for method in ["use-temporary-password", "use-both-passwords", "use-permanent-password"] {
        assert_eq!(
            rpc("set_approve_mode", json!({"verification_method":method})),
            json!({"ok":true, "verification_method":method})
        );
        let status = rpc("get_permanent_password_status", json!({}));
        assert_eq!(status["has_password"], true);
        assert_eq!(status["verification_method"], method);
    }
    assert_eq!(rpc("set_approve_mode", json!({"verification_method":"click"}))["ok"], false);
    assert_eq!(
        rpc("clear_permanent_password", json!({})),
        json!({"ok":true, "has_password":false})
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

fn verify_audio_devices() {
    let response = rpc("list_audio_devices", json!({}));
    let devices = response["devices"].as_array().unwrap();
    assert_eq!(devices[0], json!({"id":"default", "name":"System Default", "is_default":true}));
    assert_eq!(rpc("set_audio_device", json!({"device_id":"unknown"}))["ok"], false);
    if let Some(device) = devices.get(1) {
        let id = &device["id"];
        assert_eq!(rpc("set_audio_device", json!({"device_id":id})), json!({"ok":true, "selected":id}));
        assert_eq!(rpc("list_audio_devices", json!({}))["selected"], *id);
    }
    assert_eq!(
        rpc("set_audio_device", json!({"device_id":"default"})),
        json!({"ok":true, "selected":"default"})
    );
    assert_eq!(rpc("list_audio_devices", json!({}))["selected"], "default");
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
