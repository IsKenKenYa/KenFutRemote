use std::{
    net::SocketAddr,
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

use kfr_server::udp_relay::UdpRelay;
use tokio::{net::UdpSocket, time::timeout};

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
