use std::{
    net::SocketAddr,
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

use kfr_server::udp_relay::UdpRelay;
use tokio::{
    net::UdpSocket,
    task::JoinSet,
    time::{Instant, timeout},
};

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
