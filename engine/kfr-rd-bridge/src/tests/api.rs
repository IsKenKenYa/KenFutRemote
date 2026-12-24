use std::{
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

use hbb_common::config::Config;
use serde_json::{Value, json};

use crate::{api, config, diagnostics};

use super::call as rpc;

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

pub(super) fn verify_bootstrap_rpc() {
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
        "derp_ws_url": "wss://relay.example.test/derp",
        "access_code": "kfr://TEST_CODE",
    });
    let mut response = saved.clone();
    response["allow_register"] = json!(false);
    response["server_version"] = json!("1.2.3");
    assert_eq!(result, response);
    assert_eq!(rpc("get_server_config", json!({})), saved);
}

pub(super) fn verify_encrypted_trust_ticket_login() {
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
