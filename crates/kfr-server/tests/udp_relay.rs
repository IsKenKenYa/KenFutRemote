mod support;

use std::{
    net::SocketAddr,
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

use axum::http::StatusCode;
use kfr_server::{Ports, State, udp_relay::UdpRelay};
use serde_json::Value;
use tokio::{
    net::UdpSocket,
    task::JoinSet,
    time::{Instant, sleep, timeout},
};

use support::{ADMIN_TOKEN, directory, json_request};

const REGISTER: u8 = 0x01;
const DATA: u8 = 0x02;
const KEEPALIVE: u8 = 0x03;
const ACK: u8 = 0x81;

fn packet(kind: u8, session: u8, payload: &[u8]) -> Vec<u8> {
    let mut packet = b"KFRU".to_vec();
    packet.extend([kind, 0, 0, 0]);
    packet.extend([session; 16]);
    packet.extend(payload);
    packet
}

async fn receive(socket: &UdpSocket) -> Vec<u8> {
    let mut buffer = vec![0; 65_536];
    let size = timeout(Duration::from_secs(1), socket.recv(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    buffer.truncate(size);
    buffer
}

async fn peer(address: SocketAddr) -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.connect(address).await.unwrap();
    socket
}

async fn register(socket: &UdpSocket, session: u8, paired: bool) {
    socket.send(&packet(REGISTER, session, &[])).await.unwrap();
    let mut ack = packet(ACK, session, &[]);
    ack[5] = u8::from(paired);
    assert_eq!(receive(socket).await, ack);
}

async fn start_relay(tasks: &mut JoinSet<anyhow::Result<()>>, max_mbps: u64) -> SocketAddr {
    let relay = Arc::new(UdpRelay::new(Arc::new(AtomicU64::new(max_mbps))));
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    tasks.spawn(relay.serve(socket));
    address
}

#[tokio::test]
async fn forwards_complete_datagrams_only_between_registered_peers() {
    let relay = Arc::new(UdpRelay::new(Arc::new(AtomicU64::new(200))));
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let task = tokio::spawn(relay.clone().serve(socket));
    let a = peer(address).await;
    let b = peer(address).await;
    let outsider = peer(address).await;

    register(&a, 1, false).await;
    register(&a, 1, false).await;
    assert_eq!(relay.active_sessions(), 0);
    register(&b, 1, true).await;
    register(&a, 1, true).await;
    assert_eq!(relay.active_sessions(), 1);

    outsider.send(&packet(REGISTER, 1, &[])).await.unwrap();
    outsider.send(&packet(DATA, 1, b"outsider")).await.unwrap();
    a.send(&packet(KEEPALIVE, 1, &[])).await.unwrap();
    a.send(b"KFRU").await.unwrap();
    // macOS 的 UDP 发送上限低于 IPv4 的 65,507 字节上限。
    let size = if cfg!(target_os = "macos") {
        8_192
    } else {
        65_507
    };
    let mut large = packet(DATA, 1, &vec![0xAB; size - 24]);
    large[5] = 0x20;
    a.send(&large).await.unwrap();
    assert_eq!(receive(&b).await, large);
    let reply = packet(DATA, 1, b"reply");
    b.send(&reply).await.unwrap();
    assert_eq!(receive(&a).await, reply);
    let mut buffer = [0; 128];
    for socket in [&a, &b, &outsider] {
        assert!(
            timeout(Duration::from_millis(25), socket.recv(&mut buffer))
                .await
                .is_err()
        );
    }

    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn drops_malformed_packets_and_keeps_forwarding() {
    let mut tasks = JoinSet::new();
    let address = start_relay(&mut tasks, 200).await;
    let a = peer(address).await;
    let b = peer(address).await;
    register(&a, 1, false).await;
    register(&b, 1, true).await;

    let valid = packet(DATA, 1, b"valid");
    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    let unknown_type = packet(0xff, 1, b"unknown type");
    for malformed in [&[][..], &valid[..23], &bad_magic, &unknown_type] {
        a.send(malformed).await.unwrap();
    }
    a.send(&valid).await.unwrap();
    assert_eq!(receive(&b).await, valid);
    let mut buffer = [0; 64];
    for socket in [&a, &b] {
        assert!(
            timeout(Duration::from_millis(25), socket.recv(&mut buffer))
                .await
                .is_err()
        );
    }

    tasks.shutdown().await;
}

#[tokio::test]
async fn drops_over_budget_datagrams_without_blocking_another_session() {
    const DATAGRAM_BYTES: usize = 8_192;
    const BYTES_PER_SECOND: usize = 125_000;
    const INITIAL_PACKETS: usize = BYTES_PER_SECOND / DATAGRAM_BYTES;
    const EXCESS_PACKETS: usize = 8;

    let mut tasks = JoinSet::new();
    let address = start_relay(&mut tasks, 1).await;
    let sender = peer(address).await;
    let receiver = peer(address).await;
    let independent = peer(address).await;
    register(&sender, 1, false).await;
    register(&receiver, 1, true).await;
    register(&sender, 2, false).await;
    register(&independent, 2, true).await;

    let burst = packet(DATA, 1, &[0xab; DATAGRAM_BYTES - 24]);
    let probe = packet(DATA, 2, &[0xcd; DATAGRAM_BYTES - 24]);
    let started = Instant::now();
    // 边发边收填满 125,000 字节额度，避免接收队列先丢包。
    for _ in 0..INITIAL_PACKETS {
        sender.send(&burst).await.unwrap();
        assert_eq!(receive(&receiver).await, burst);
    }
    for _ in 0..EXCESS_PACKETS {
        sender.send(&burst).await.unwrap();
    }
    // 用同一个发送 socket 将探测包排在超额包之后。
    sender.send(&probe).await.unwrap();
    assert_eq!(
        timeout(Duration::from_millis(250), receive(&independent))
            .await
            .expect("independent session stalled behind excess packets"),
        probe
    );
    let refill = (started.elapsed().as_secs_f64() * BYTES_PER_SECOND as f64) as usize;
    let packet_limit = (BYTES_PER_SECOND + refill) / DATAGRAM_BYTES;

    let mut received = 0;
    let mut buffer = [0; DATAGRAM_BYTES];
    while let Ok(size) = timeout(Duration::from_millis(100), receiver.recv(&mut buffer)).await {
        assert_eq!(&buffer[..size.unwrap()], burst.as_slice());
        received += 1;
        assert!(
            received < EXCESS_PACKETS,
            "all excess packets were forwarded"
        );
    }
    assert!(
        INITIAL_PACKETS + received <= packet_limit,
        "forwarded {} packets with budget for {packet_limit}",
        INITIAL_PACKETS + received
    );

    tasks.shutdown().await;
}

#[tokio::test]
async fn admin_sessions_exposes_audits_and_disconnects_udp_relay_sessions() {
    let dir = directory();
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp_addr = socket.local_addr().unwrap();
    let state = State::open(
        dir.path(),
        "127.0.0.1",
        Ports {
            http: 21114,
            id: 21116,
            nat: 21115,
            relay: 21117,
            udp_relay: udp_addr.port(),
        },
        false,
        200,
        ADMIN_TOKEN,
    )
    .await
    .unwrap();
    let mut tasks = JoinSet::new();
    tasks.spawn(state.udp_relay.clone().serve(socket));

    let a = peer(udp_addr).await;
    let b = peer(udp_addr).await;
    register(&a, 0x2A, false).await;
    register(&b, 0x2A, true).await;

    let msg = packet(DATA, 0x2A, b"hello-udp-relay");
    a.send(&msg).await.unwrap();
    assert_eq!(receive(&b).await, msg);

    let router = state.router(None);
    let sessions = json_request(
        &router,
        "GET",
        "/api/v1/admin/sessions",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    let expected_id = format!("udp-{}", "2a".repeat(16));
    let udp_session = sessions
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == expected_id)
        .expect("missing active udp relay session");
    assert_eq!(udp_session["mode"], "udp");
    assert_eq!(udp_session["peer_a"], a.local_addr().unwrap().to_string());
    assert_eq!(udp_session["peer_b"], b.local_addr().unwrap().to_string());

    let overview = json_request(
        &router,
        "GET",
        "/api/v1/admin/overview",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(overview["active_udp_relay_sessions"], 1);
    assert_eq!(overview["active_relay_sessions"], 1);

    json_request(
        &router,
        "DELETE",
        &format!("/api/v1/admin/sessions/{expected_id}"),
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(state.udp_relay.active_sessions(), 0);
    assert!(state.udp_relay.snapshot().is_empty());

    // 断开后继续发送报文不再被转发。
    sleep(Duration::from_millis(20)).await;
    a.send(&msg).await.unwrap();
    let mut buf = [0u8; 128];
    assert!(timeout(Duration::from_millis(50), b.recv(&mut buf)).await.is_err());

    timeout(Duration::from_secs(3), async {
        loop {
            let logs = json_request(
                &router,
                "GET",
                "/api/v1/admin/audit-logs?limit=20",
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
            if actions.contains(&"relay.udp.start")
                && actions.contains(&"relay.udp.end")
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
