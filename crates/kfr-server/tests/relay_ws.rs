mod support;

use std::time::Duration;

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
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{Bytes, Error, Message, client::IntoClientRequest},
};

use support::{ADMIN_TOKEN, directory, json_request};

const PATH: &str = "/api/v1/relay/ws";
const DEADLINE: Duration = Duration::from_secs(5);
type Client = WebSocketStream<TcpStream>;

async fn connect_relay(
    address: std::net::SocketAddr,
    query: &str,
    bearer: Option<&str>,
) -> Result<Client, Error> {
    let url = if query.is_empty() {
        format!("ws://{address}{PATH}")
    } else {
        format!("ws://{address}{PATH}?{query}")
    };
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

async fn next_binary(client: &mut Client) -> Bytes {
    let msg = timeout(DEADLINE, client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match msg {
        Message::Binary(data) => data,
        other => panic!("expected binary frame, got {other:?}"),
    }
}

async fn expect_closed(client: &mut Client) {
    timeout(DEADLINE, async {
        while let Some(item) = client.next().await {
            match item {
                Ok(Message::Close(_)) | Err(_) => return,
                Ok(Message::Ping(_) | Message::Pong(_)) => {}
                Ok(other) => panic!("unexpected frame during teardown: {other:?}"),
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn relay_ws_pairs_exchanges_binary_frames_and_tears_down_cleanly() {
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

    let boot = json_request(
        &router,
        "GET",
        "/api/v1/bootstrap",
        None,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        boot["derp_ws_url"],
        format!("ws://127.0.0.1:{}{PATH}", addr.port())
    );

    json_request(
        &router,
        "POST",
        "/api/v1/admin/users",
        Some(ADMIN_TOKEN),
        json!({"username": "relay-user", "password": "TEST_PASSWORD_relay"}),
        StatusCode::CREATED,
    )
    .await;
    let login = json_request(
        &router,
        "POST",
        "/api/v1/auth/login",
        None,
        json!({"username": "relay-user", "password": "TEST_PASSWORD_relay"}),
        StatusCode::OK,
    )
    .await;
    let user_token = login["token"].as_str().unwrap().to_owned();

    let mut tasks = JoinSet::new();
    let listener = listener.tap_io(|socket| socket.set_nodelay(true).unwrap());
    let serving = router.clone();
    tasks.spawn(async move { axum::serve(listener, serving).await.unwrap() });

    // 未认证与非法 UUID 必须在握手阶段拒绝。
    assert!(matches!(
        connect_relay(addr, "uuid=room-unauth", None).await,
        Err(Error::Http(resp)) if resp.status() == StatusCode::UNAUTHORIZED
    ));
    assert!(matches!(
        connect_relay(addr, "uuid=bad!uuid", Some(&user_token)).await,
        Err(Error::Http(resp)) if resp.status() == StatusCode::BAD_REQUEST
    ));

    // 两端分别使用 Authorization Header 与 query token 完成配对。
    let mut peer_a = connect_relay(addr, "uuid=ws-room-1&peer_id=peer-a", Some(&user_token))
        .await
        .unwrap();
    let mut peer_b = connect_relay(
        addr,
        &format!("uuid=ws-room-1&peer_id=peer-b&token={user_token}"),
        None,
    )
    .await
    .unwrap();

    // 第三个连接尝试复用已活跃房间时应返回 409 Conflict。
    timeout(DEADLINE, async {
        while state.relay_ws.snapshot().is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        connect_relay(addr, "uuid=ws-room-1&peer_id=peer-c", Some(&user_token)).await,
        Err(Error::Http(resp)) if resp.status() == StatusCode::CONFLICT
    ));

    let payload_a = Bytes::from(vec![0xAB; 4096]);
    let payload_b = Bytes::from(vec![0xCD; 2048]);
    peer_a.send(Message::Binary(payload_a.clone())).await.unwrap();
    assert_eq!(next_binary(&mut peer_b).await, payload_a);
    peer_b.send(Message::Binary(payload_b.clone())).await.unwrap();
    assert_eq!(next_binary(&mut peer_a).await, payload_b);

    let sessions = json_request(
        &router,
        "GET",
        "/api/v1/admin/sessions",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    let ws_session = sessions
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "ws-room-1")
        .expect("missing active ws relay session");
    assert_eq!(ws_session["mode"], "ws");
    assert_eq!(ws_session["peer_a"], "peer-a");
    assert_eq!(ws_session["peer_b"], "peer-b");
    assert_eq!(ws_session["forwarded_bytes"], 6144);

    let overview = json_request(
        &router,
        "GET",
        "/api/v1/admin/overview",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(overview["active_ws_relay_sessions"], 1);
    assert_eq!(overview["active_relay_sessions"], 1);

    // 任一端主动关闭时，对端立即收到关闭信号并释放会话。
    peer_a.close(None).await.unwrap();
    expect_closed(&mut peer_b).await;
    timeout(DEADLINE, async {
        while !state.relay_ws.snapshot().is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // 验证管理员强制断开 WS 中继会话及审计日志。
    let mut peer_c = connect_relay(addr, "uuid=ws-room-2&peer_id=peer-c", Some(&user_token))
        .await
        .unwrap();
    let mut peer_d = connect_relay(addr, "uuid=ws-room-2&peer_id=peer-d", Some(&user_token))
        .await
        .unwrap();
    timeout(DEADLINE, async {
        while state.relay_ws.snapshot().is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    json_request(
        &router,
        "DELETE",
        "/api/v1/admin/sessions/ws-room-2",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    expect_closed(&mut peer_c).await;
    expect_closed(&mut peer_d).await;

    timeout(DEADLINE, async {
        loop {
            let logs = json_request(
                &router,
                "GET",
                "/api/v1/admin/audit-logs?limit=50",
                Some(ADMIN_TOKEN),
                Value::Null,
                StatusCode::OK,
            )
            .await;
            let actions: Vec<&str> = logs
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|item| item["action"].as_str())
                .collect();
            if actions.contains(&"relay.ws.start")
                && actions.contains(&"relay.ws.end")
                && actions.contains(&"relay.disconnect")
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    tasks.shutdown().await;
}
