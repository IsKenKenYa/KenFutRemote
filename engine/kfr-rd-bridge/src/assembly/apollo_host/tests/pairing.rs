use std::{
    fs::OpenOptions,
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    routing::{get, post},
};
use hbb_common::{
    base64::engine::general_purpose::STANDARD,
    tokio::{
        self,
        net::TcpListener,
        runtime::Handle,
        task::JoinSet,
        time::{sleep, timeout},
    },
};
use reqwest::{Client, StatusCode};
use serde_json::Value;

use super::*;
use crate::{
    assembly::{APOLLO_TEST_PORTS, Assembly},
    multiproto::ws_signal_client::{SignalClient, SignalConfig},
    tests::TlsListener,
};

const ADMIN_TOKEN: &str = "TEST_ADMIN_TOKEN_FOR_KFRS";
const PIN: &str = "0123";
const WAIT: Duration = Duration::from_secs(10);
const LISTENER_TEST: &str = "assembly::apollo_host::tests::pairing::managed_pin_listener";

#[tokio::test]
async fn pairs_only_same_account_via_kfrs_and_local_https() {
    let _ports = APOLLO_TEST_PORTS.lock().await;
    let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let exe = env::current_exe().unwrap();
    let script = root.path().join("sunshine");
    let executable = exe.to_str().unwrap().replace('\'', "'\"'\"'");
    fs::write(&script, format!(
        "#!/bin/sh\nKFR_TEST_APOLLO_CONFIG=\"$1\" exec '{executable}' --ignored --exact {LISTENER_TEST}\n"
    )).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let mut host_assembly = Assembly::new(root.path().join("host"));
    host_assembly.apollo.binary_path = Some(script);
    host_assembly.apollo.start().unwrap();
    let host_assembly = Arc::new(Mutex::new(host_assembly));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let ports = kfr_server::Ports {
        http: listener.local_addr().unwrap().port(),
        id: 21116,
        nat: 21115,
        relay: 21117,
        udp_relay: 21118,
    };
    let server = kfr_server::State::open(root.path(), "127.0.0.1", ports, true, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let base = reqwest::Url::parse(&server.info().api_url).unwrap();
    let signal_url = server.info().signal_ws_url.clone();
    let router = server.router(None);
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        axum::serve(TlsListener::new(listener), router)
            .await
            .unwrap()
    });

    let http = Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let member = login(&http, &base, "member").await;
    let other = login(&http, &base, "other").await;
    let mut clients = Vec::new();
    for (peer, token, assembly) in [
        (
            "same-peer",
            &member,
            Arc::new(Mutex::new(Assembly::new(root.path().join("same")))),
        ),
        (
            "other-peer",
            &other,
            Arc::new(Mutex::new(Assembly::new(root.path().join("other")))),
        ),
        ("host-peer", &member, host_assembly.clone()),
    ] {
        http.post(base.join("/api/v1/devices/heartbeat").unwrap())
            .bearer_auth(token)
            .json(&json!({"peer_id":peer}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let (client, worker) =
            SignalClient::start_with_assembly(&Handle::current(), Some(assembly));
        client.configure(Some(
            SignalConfig::new(
                &base,
                &signal_url,
                token.clone(),
                peer.into(),
                true,
                String::new(),
                String::new(),
            )
            .unwrap(),
        ));
        client.wait_for_candidates().await.unwrap();
        clients.push((client, worker));
    }
    let same = &clients[0].0;
    let other = &clients[1].0;
    timeout(WAIT, async {
        loop {
            if same
                .peer_caps()
                .get("host-peer")
                .is_some_and(|caps| caps.apollo_ready && caps.supports_hdr)
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let status = host_assembly.lock().unwrap().apollo.status();
        panic!(
            "host status: {}, peer caps: {}",
            json!(status),
            json!(same.peer_caps())
        );
    });
    assert!(!other.peer_caps().contains_key("host-peer"));

    let (good, bad) = tokio::join!(
        same.request_remote_apollo_pin("host-peer", PIN, "Test client", WAIT),
        same.request_remote_apollo_pin("host-peer", "9999", "Test client", WAIT)
    );
    assert_eq!(good, Ok(()));
    assert_eq!(bad.unwrap_err(), "Apollo rejected the pairing PIN");
    assert!(
        same.request_remote_apollo_pin("host-peer", "１２３４", "Test client", WAIT)
            .await
            .is_err()
    );
    assert!(
        same.request_remote_apollo_pin("host-peer", PIN, &"x".repeat(65), WAIT)
            .await
            .is_err()
    );
    assert_eq!(
        other
            .request_remote_apollo_pin("host-peer", PIN, "Test client", WAIT)
            .await
            .unwrap_err(),
        "peer_unavailable"
    );
    let untrusted = rcgen::generate_simple_self_signed(vec!["example.test".into()]).unwrap();
    fs::write(
        app_data(&root.path().join("host/apollo-host")).join("host.crt"),
        untrusted.cert.pem(),
    )
    .unwrap();
    assert_eq!(
        same.request_remote_apollo_pin("host-peer", PIN, "Test client", WAIT)
            .await
            .unwrap_err(),
        "Could not reach Apollo admin on localhost"
    );
    assert_eq!(
        fs::read_to_string(root.path().join("host/apollo-host/accepted-requests"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert!(other.wait_for_candidates().await.is_ok());
    for (_, worker) in clients {
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
    }
    tasks.shutdown().await;
    host_assembly.lock().unwrap().apollo.stop().unwrap();
    assert!(!host_assembly.lock().unwrap().apollo.status().running);
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, ADMIN_PORT))
            .await
            .is_ok()
    );
}

async fn login(http: &Client, base: &reqwest::Url, username: &str) -> String {
    let credentials = json!({"username":username, "password":"TEST_PASSWORD"});
    http.post(base.join("/api/v1/admin/users").unwrap())
        .bearer_auth(ADMIN_TOKEN)
        .json(&credentials)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let response: Value = http
        .post(base.join("/api/v1/auth/login").unwrap())
        .json(&credentials)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    response["token"].as_str().unwrap().into()
}

#[tokio::test]
#[ignore = "Launched as the managed host child by the HTTPS pairing integration test"]
async fn managed_pin_listener() {
    let Some(config) = env::var_os("KFR_TEST_APOLLO_CONFIG") else {
        return;
    };
    assert!(Path::new(&config).is_file());
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let certificate = rcgen::generate_simple_self_signed(vec!["example.test".into()]).unwrap();
    fs::write(app_data(&home).join("host.crt"), certificate.cert.pem()).unwrap();
    let credentials =
        serde_json::from_slice(&fs::read(app_data(&home).join("admin.json")).unwrap()).unwrap();
    let signal = TcpListener::bind((Ipv4Addr::LOCALHOST, HTTP_PORT))
        .await
        .unwrap();
    let https = TcpListener::bind((Ipv4Addr::LOCALHOST, ADMIN_PORT))
        .await
        .unwrap();
    let server_info = Router::new().route(
        "/serverinfo",
        get(|| async { "<root><ServerCodecModeSupport>512</ServerCodecModeSupport></root>" }),
    );
    let admin = Router::new()
        .route("/api/pin", post(pin_handler))
        .with_state((home, credentials));
    tokio::select! {
        result = axum::serve(signal, server_info) => result.unwrap(),
        result = axum::serve(TlsListener::with_certificate(https, certificate), admin) => result.unwrap(),
    }
}

async fn pin_handler(
    State((home, credentials)): State<(PathBuf, Value)>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let authenticated = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Basic "))
        .and_then(|value| STANDARD.decode(value).ok())
        .and_then(|value| String::from_utf8(value).ok())
        .is_some_and(|basic| {
            let Some((user, password)) = basic.split_once(':') else {
                return false;
            };
            let Some(salt) = credentials["salt"].as_str() else {
                return false;
            };
            let mut digest = Sha256::digest(format!("{password}{salt}"));
            digest.reverse();
            credentials["username"] == user && credentials["password"] == format!("{digest:X}")
        });
    if !authenticated {
        return (StatusCode::UNAUTHORIZED, Json(json!({"status":false})));
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.join("accepted-requests"))
        .unwrap()
        .write_all(b"request\n")
        .unwrap();
    (
        StatusCode::OK,
        Json(json!({"status":request["pin"] == PIN && request["name"] == "Test client"})),
    )
}
