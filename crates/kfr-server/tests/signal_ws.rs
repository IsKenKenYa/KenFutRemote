mod support;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    http::{HeaderValue, StatusCode},
    serve::ListenerExt,
};
use futures_util::{SinkExt, StreamExt};
use kfr_server::{Ports, State};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

use support::{ADMIN_TOKEN, directory, json_request, request};

const PATH: &str = "/api/v1/signal/ws";
const A: &str = "peer-a";
const B: &str = "peer-b";
const C: &str = "peer-c";
type Client = WebSocketStream<TcpStream>;

async fn connect(
    address: std::net::SocketAddr,
    query_token: Option<&str>,
    bearer: Option<&str>,
) -> Result<Client, Error> {
    let mut url = format!("ws://{address}{PATH}");
    if let Some(token) = query_token {
        url.push_str(&format!("?token={token}"));
    }
    let mut request = url.into_client_request().unwrap();
    if let Some(token) = bearer {
        request.headers_mut().insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
    }
    let stream = TcpStream::connect(address).await.unwrap();
    stream.set_nodelay(true).unwrap();
    client_async(request, stream)
        .await
        .map(|(client, _)| client)
}

async fn send(client: &mut Client, value: Value) {
    client
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

async fn next(client: &mut Client) -> Value {
    let message = timeout(Duration::from_secs(1), client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn register(client: &mut Client, peer_id: &str, candidates: &Value) {
    register_role(client, peer_id, candidates, true).await;
}

async fn register_role(client: &mut Client, peer_id: &str, candidates: &Value, host: bool) {
    send(
        client,
        json!({"type":"candidates", "peer_id":peer_id, "candidates":candidates, "host":host}),
    )
    .await;
    assert_eq!(
        next(client).await,
        json!({"type":"candidates_ack", "peer_id":peer_id, "count":candidates.as_array().unwrap().len()})
    );
}

fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

#[tokio::test]
async fn assembly_messages_stay_within_the_account() {
    let dir = directory();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ports = Ports {
        http: addr.port(),
        id: 21116,
        nat: 21115,
        relay: 21117,
        udp_relay: 21118,
    };
    let state = State::open(dir.path(), "127.0.0.1", ports, false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(None);
    for username in ["member", "other"] {
        json_request(
            &router,
            "POST",
            "/api/v1/admin/users",
            Some(ADMIN_TOKEN),
            json!({"username":username, "password":"TEST_PASSWORD_member"}),
            StatusCode::CREATED,
        )
        .await;
    }
    let mut tasks = JoinSet::new();
    let listener = listener.tap_io(|socket| socket.set_nodelay(true).unwrap());
    let serving = router.clone();
    tasks.spawn(async move { axum::serve(listener, serving).await.unwrap() });

    let mut peers = Vec::new();
    let mut desktop = None;
    for (username, peer_id) in [("member", A), ("member", B), ("other", C)] {
        let login = json_request(
            &router,
            "POST",
            "/api/v1/auth/login",
            None,
            json!({"username":username, "password":"TEST_PASSWORD_member"}),
            StatusCode::OK,
        )
        .await;
        let token = login["token"].as_str().unwrap();
        json_request(
            &router,
            "POST",
            "/api/v1/devices/heartbeat",
            Some(token),
            json!({"peer_id":peer_id, "name":peer_id, "platform":"test"}),
            StatusCode::OK,
        )
        .await;
        let mut peer = connect(addr, None, Some(token)).await.unwrap();
        register(&mut peer, peer_id, &json!([])).await;
        if peer_id == B {
            let mut controller = connect(addr, None, Some(token)).await.unwrap();
            register_role(&mut controller, peer_id, &json!([]), false).await;
            desktop = Some(controller);
        }
        peers.push(peer);
    }
    let [mut a, b, mut c]: [_; 3] = peers.try_into().unwrap();
    let mut desktop = desktop.unwrap();

    let caps = json!({"type":"assembly_caps", "apollo_ready":true,
        "mesh_ipv4":"10.144.2.3", "supports_virtual_display":true, "supports_hdr":false});
    send(&mut desktop, caps.clone()).await;
    let mut presence = caps;
    presence["from_peer_id"] = B.into();
    assert_eq!(next(&mut a).await, presence);
    register_role(&mut desktop, B, &json!([]), false).await;

    send(
        &mut a,
        json!({"type":"apollo_pair_request", "target_peer_id":B, "pin":"0000",
        "client_name":"Test client", "request_id":"test-pair", "from_peer_id":C}),
    )
    .await;
    assert_eq!(
        next(&mut desktop).await,
        json!({"type":"apollo_pair_request", "from_peer_id":A,
        "pin":"0000", "client_name":"Test client", "request_id":"test-pair"})
    );
    send(
        &mut desktop,
        json!({"type":"apollo_pair_response", "target_peer_id":A, "request_id":"test-pair",
        "ok":true, "error":null}),
    )
    .await;
    assert_eq!(
        next(&mut a).await,
        json!({"type":"apollo_pair_response", "from_peer_id":B,
        "request_id":"test-pair", "ok":true, "error":null})
    );

    send(
        &mut a,
        json!({"type":"apollo_pair_request", "target_peer_id":C, "pin":"0000",
        "client_name":"Test client", "request_id":"test-cross"}),
    )
    .await;
    assert_eq!(
        next(&mut a).await,
        json!({"type":"error", "request_id":"test-cross", "error":"peer_unavailable"})
    );

    send(
        &mut a,
        json!({"type":"assembly_caps_query", "target_peer_id":B}),
    )
    .await;
    assert_eq!(next(&mut a).await, presence);
    send(
        &mut c,
        json!({"type":"assembly_caps_query", "target_peer_id":B}),
    )
    .await;
    assert_eq!(
        next(&mut c).await,
        json!({"type":"error", "error":"peer_unavailable"})
    );
    drop((a, b, c, desktop));
    tasks.shutdown().await;
}

#[tokio::test]
async fn authenticates_and_delivers_both_punch_starts_with_one_deadline() {
    let dir = directory();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ports = Ports {
        http: addr.port(),
        id: 21116,
        nat: 21115,
        relay: 21117,
        udp_relay: 21118,
    };
    let state = State::open(dir.path(), "127.0.0.1", ports, false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(None);
    let path = "/api/v1/auth/login";
    let credentials = json!({"username":"member", "password":"TEST_PASSWORD_member"});
    json_request(
        &router,
        "POST",
        "/api/v1/admin/users",
        Some(ADMIN_TOKEN),
        credentials.clone(),
        StatusCode::CREATED,
    )
    .await;
    let login = json_request(&router, "POST", path, None, credentials, StatusCode::OK).await;
    let token = login["token"].as_str().unwrap();
    json_request(
        &router,
        "POST",
        "/api/v1/devices/heartbeat",
        Some(token),
        json!({"peer_id":B,"name":"Peer B","platform":"test"}),
        StatusCode::OK,
    )
    .await;
    let (status, _) = request(&router, "GET", PATH, None, Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mut tasks = JoinSet::new();
    let listener = listener.tap_io(|socket| socket.set_nodelay(true).unwrap());
    tasks.spawn(async move { axum::serve(listener, router).await.unwrap() });

    for (query, bearer) in [
        (None, None),
        (Some("TEST_TOKEN_invalid"), None),
        (None, Some("TEST_TOKEN_invalid")),
    ] {
        assert!(matches!(connect(addr, query, bearer).await,
            Err(Error::Http(response)) if response.status() == StatusCode::UNAUTHORIZED));
    }
    let mut a = connect(addr, None, Some(ADMIN_TOKEN)).await.unwrap();
    let mut b = connect(addr, Some(token), None).await.unwrap();
    let candidate_a = json!([{"kind":"lan","addr":"127.0.0.1:20001"}]);
    let candidate_b = json!([{"kind":"ipv6","addr":"[::1]:20002"}]);
    register(&mut a, A, &candidate_a).await;
    send(
        &mut b,
        json!({"type":"candidates","peer_id":"unbound","candidates":candidate_b}),
    )
    .await;
    assert_eq!(
        next(&mut b).await,
        json!({"type":"error","error":"peer_unavailable"})
    );
    send(
        &mut b,
        json!({"type":"candidates","peer_id":B,"candidates":[{"kind":"lan","addr":"invalid"}]}),
    )
    .await;
    assert_eq!(next(&mut b).await["type"], "error");
    register(&mut b, B, &candidate_b).await;
    assert!(state.peers.online_ids().contains(B));
    send(&mut a, json!({"type":"ping"})).await;
    let pong = next(&mut a).await;
    assert_eq!(pong["type"], "pong");
    assert!(pong["ts_unix_ms"].is_u64());

    let request = json!({"type":"punch_request", "target_peer_id":B, "session_id":"session-1", "candidates":candidate_a});
    let since = unix_ms();
    let start = Instant::now();
    send(&mut a, request.clone()).await;
    let (start_a, start_b) = tokio::join!(next(&mut a), next(&mut b));
    assert!(
        start.elapsed() < Duration::from_millis(20),
        "{:?}",
        start.elapsed()
    );
    let timestamp = start_a["start_at_unix_ms"].as_u64().unwrap() as u128;
    assert!(timestamp >= since + 15 && timestamp <= unix_ms() + 15);
    assert!(
        unix_ms() <= timestamp,
        "both peers must receive the start before the deadline"
    );
    assert_eq!(
        start_a,
        json!({"type":"punch_start","from_peer_id":B,"session_id":"session-1","candidates":candidate_b,"start_at_unix_ms":timestamp})
    );
    assert_eq!(
        start_b,
        json!({"type":"punch_start","from_peer_id":A,"session_id":"session-1","candidates":candidate_a,"start_at_unix_ms":timestamp})
    );

    let mut replacement = connect(addr, None, Some(token)).await.unwrap();
    register(&mut replacement, B, &candidate_b).await;
    let _closed = timeout(Duration::from_secs(1), b.next()).await.unwrap();
    drop(b);
    send(&mut a, request.clone()).await;
    let (start_a, start_b) = tokio::join!(next(&mut a), next(&mut replacement));
    assert_eq!(start_a["type"], "punch_start");
    assert_eq!(start_b["type"], "punch_start");

    json_request(
        &state.router(None),
        "DELETE",
        "/api/v1/admin/devices/peer-b",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    send(&mut a, request).await;
    assert_eq!(
        next(&mut a).await,
        json!({"type":"punch_error","target_peer_id":B,"session_id":"session-1","error":"peer_offline"})
    );

    json_request(
        &state.router(None),
        "POST",
        "/api/v1/devices/heartbeat",
        Some(token),
        json!({"peer_id":B,"name":"Peer B","platform":"test"}),
        StatusCode::OK,
    )
    .await;
    let mut member = connect(addr, Some(token), None).await.unwrap();
    register(&mut member, B, &candidate_b).await;
    json_request(
        &state.router(None),
        "POST",
        "/api/v1/auth/logout",
        Some(token),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(matches!(
        timeout(Duration::from_secs(1), member.next())
            .await
            .unwrap(),
        None | Some(Err(_)) | Some(Ok(Message::Close(_)))
    ));
    assert!(matches!(connect(addr, Some(token), None).await,
        Err(Error::Http(response)) if response.status() == StatusCode::UNAUTHORIZED));
    tasks.shutdown().await;
}

#[tokio::test]
async fn rejects_unauthenticated_upgrades_and_recovers_after_invalid_messages() {
    let dir = directory();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ports = Ports {
        http: addr.port(),
        id: 21116,
        nat: 21115,
        relay: 21117,
        udp_relay: 21118,
    };
    let state = State::open(dir.path(), "127.0.0.1", ports, false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let mut tasks = JoinSet::new();
    tasks.spawn(async move { axum::serve(listener, state.router(None)).await.unwrap() });

    for (case, query, bearer) in [
        ("missing token", None, None),
        ("short Bearer", None, Some("short")),
        ("invalid Bearer", None, Some("TEST_TOKEN_unknown_bearer")),
        (
            "invalid query token",
            Some("TEST_TOKEN_unknown_query"),
            None,
        ),
    ] {
        let result = timeout(Duration::from_secs(1), connect(addr, query, bearer))
            .await
            .unwrap();
        assert!(
            matches!(result, Err(Error::Http(response)) if response.status() == StatusCode::UNAUTHORIZED),
            "expected 401 for {case}"
        );
    }

    let mut client = connect(addr, None, Some(ADMIN_TOKEN)).await.unwrap();
    client
        .send(Message::Text("{not-json".into()))
        .await
        .unwrap();
    assert_eq!(
        next(&mut client).await,
        json!({"type":"error","error":"invalid_message"})
    );
    send(&mut client, json!({"type":"ping"})).await;
    assert_eq!(next(&mut client).await["type"], "pong");

    let candidates = json!([{"kind":"lan","addr":"127.0.0.1:20001"}]);
    let target = "peer-never-registered";
    let session = "offline-session";
    let punch = json!({"type":"punch_request","target_peer_id":target,"session_id":session,"candidates":candidates});
    send(&mut client, punch.clone()).await;
    assert_eq!(
        next(&mut client).await,
        json!({"type":"error","error":"peer_not_registered"})
    );
    register(&mut client, A, &candidates).await;
    send(&mut client, punch).await;
    assert_eq!(
        next(&mut client).await,
        json!({"type":"punch_error","session_id":session,"target_peer_id":target,"error":"peer_offline"})
    );

    drop(client);
    tasks.shutdown().await;
}
