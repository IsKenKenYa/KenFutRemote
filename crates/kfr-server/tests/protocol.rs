mod support;

use std::{net::SocketAddr, time::Duration};

use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::{Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use kfr_server::{
    Ports, State,
    wire::{
        AddrMangle, BytesCodec, HealthCheck, IdPk, MAX_CONTROL_FRAME, OnlineRequest, Packet,
        PunchHoleRequest, PunchHoleSent, PunchResult, RegisterPeer, RegisterPk, RelayResponse,
        RequestRelay, TestNatRequest,
    },
};
use prost::Message;
use serde_json::Value;
use sodiumoxide::crypto::sign;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_util::codec::{Encoder, Framed};

use support::{ADMIN_TOKEN, directory, json_request};

const LOOPBACK: (&str, u16) = ("127.0.0.1", 0);
const DEADLINE: Duration = Duration::from_secs(5);

#[tokio::test]
async fn signed_key_exchange_encrypts_rendezvous_frames() {
    use kfr_server::wire::{KeyExchange, KxParams};
    use sodiumoxide::crypto::{box_, generichash, secretbox};

    let dir = directory();
    let id = TcpListener::bind(LOOPBACK).await.unwrap();
    let addr = id.local_addr().unwrap();
    let udp = UdpSocket::bind(addr).await.unwrap();
    let state = State::open(
        dir.path(),
        "127.0.0.1",
        Ports {
            http: 21114,
            id: addr.port(),
            nat: 21115,
            relay: 21117,
            udp_relay: 21118,
        },
        false,
        200,
        ADMIN_TOKEN,
    )
    .await
    .unwrap();
    let mut servers = JoinSet::new();
    servers.spawn(state.rendezvous(udp).serve_tcp(id, false));
    let mut connection = tcp(addr).await;
    let Packet::KeyExchange(exchange) = response(&mut connection).await else {
        panic!("missing key exchange")
    };
    let server_key =
        sign::PublicKey::from_slice(&STANDARD.decode(&state.info().public_key).unwrap()).unwrap();
    assert_eq!(exchange.version, 1);
    let server_box = sign::verify(&exchange.keys[0], &server_key).unwrap();
    let params = sign::verify(&exchange.signed_params, &server_key).unwrap();
    let params = KxParams::decode(params.strip_prefix(b"rdkx-params").unwrap()).unwrap();
    assert_eq!(params.pk, server_box);
    assert_eq!(params.version, 1);
    assert_ne!(server_box[31] & 0x80, 0);
    let client_box = box_::gen_keypair();
    let key = secretbox::gen_key();
    let sealed = box_::seal(
        &key.0,
        &box_::Nonce([0; 24]),
        &box_::PublicKey::from_slice(&server_box).unwrap(),
        &client_box.1,
    );
    connection
        .send(
            Packet::KeyExchange(KeyExchange {
                keys: vec![client_box.0.0.to_vec(), sealed],
                version: 1,
                ..Default::default()
            })
            .to_wire(),
        )
        .await
        .unwrap();
    let derived = |direction| {
        let transcript = [
            b"rdkx-spl".as_slice(),
            &[direction],
            &[1, 0, 0, 0, 1, 0, 0, 0],
            &client_box.0.0,
            &server_box,
        ]
        .concat();
        let key = generichash::hash(&transcript, Some(32), Some(&key.0)).unwrap();
        secretbox::Key::from_slice(key.as_ref()).unwrap()
    };
    let request = Packet::TestNatRequest(TestNatRequest { serial: 1 });
    let mut nonce = secretbox::Nonce([0; 24]);
    nonce.0[0] = 1;
    connection
        .send(secretbox::seal(&request.to_wire(), &nonce, &derived(1)).into())
        .await
        .unwrap();
    let inbound = timeout(DEADLINE, connection.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let plaintext = secretbox::open(&inbound, &nonce, &derived(2)).unwrap();
    let Some(Packet::TestNatResponse(reply)) = Packet::decode(&plaintext).unwrap() else {
        panic!("unexpected response")
    };
    assert_eq!(
        reply.port,
        i32::from(connection.get_ref().local_addr().unwrap().port())
    );
    servers.shutdown().await;
}

async fn tcp(addr: SocketAddr) -> Framed<TcpStream, BytesCodec> {
    Framed::new(
        TcpStream::connect(addr).await.unwrap(),
        BytesCodec(MAX_CONTROL_FRAME),
    )
}

async fn response(socket: &mut Framed<TcpStream, BytesCodec>) -> Packet {
    let frame = timeout(DEADLINE, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    Packet::decode(&frame).unwrap().unwrap()
}

async fn udp_reply(udp: &UdpSocket) -> Packet {
    let mut buf = [0; 2048];
    let len = timeout(DEADLINE, udp.recv(&mut buf))
        .await
        .unwrap()
        .unwrap();
    Packet::decode(&buf[..len]).unwrap().unwrap()
}

#[tokio::test]
async fn registrations_nat_online_and_peer_signed_punch() {
    let dir = directory();
    let id = TcpListener::bind(LOOPBACK).await.unwrap();
    let nat = TcpListener::bind(LOOPBACK).await.unwrap();
    let id_addr = id.local_addr().unwrap();
    let nat_addr = nat.local_addr().unwrap();
    let udp = UdpSocket::bind(id_addr).await.unwrap();
    let state = State::open(
        dir.path(),
        "127.0.0.1",
        Ports {
            http: 21114,
            id: id_addr.port(),
            nat: nat_addr.port(),
            relay: 21117,
            udp_relay: 21118,
        },
        false,
        200,
        ADMIN_TOKEN,
    )
    .await
    .unwrap();
    let mut servers = JoinSet::new();
    let rendezvous = state.rendezvous(udp);
    servers.spawn(rendezvous.clone().serve_tcp(id, false));
    servers.spawn(rendezvous.clone().serve_tcp(nat, true));
    servers.spawn(async move { rendezvous.serve_udp().await });

    let peer = UdpSocket::bind(LOOPBACK).await.unwrap();
    peer.connect(id_addr).await.unwrap();
    peer.send(&[0xff]).await.unwrap();
    let mut client = tcp(nat_addr).await;
    let nat_request = Packet::TestNatRequest(TestNatRequest { serial: 1 });
    client.send(nat_request.to_wire()).await.unwrap();
    let Packet::TestNatResponse(reply) = response(&mut client).await else {
        panic!("NAT response missing")
    };
    assert_eq!(
        reply.port,
        i32::from(client.get_ref().local_addr().unwrap().port())
    );

    peer.send(&Packet::TestNatRequest(TestNatRequest::default()).to_wire())
        .await
        .unwrap();
    let Packet::TestNatResponse(reply) = udp_reply(&peer).await else {
        panic!("UDP NAT response missing")
    };
    assert_eq!(reply.port, i32::from(peer.local_addr().unwrap().port()));
    let register = Packet::RegisterPeer(RegisterPeer {
        id: "peer123".into(),
        serial: 0,
    });
    peer.send(&register.clone().to_wire()).await.unwrap();
    let Packet::RegisterPeerResponse(r) = udp_reply(&peer).await else {
        panic!("peer response missing")
    };
    assert!(r.request_pk);
    let pk = vec![42; 32];
    let mut key = RegisterPk {
        id: "peer123".into(),
        uuid: b"TEST_UUID".to_vec(),
        pk: pk.clone(),
        ..Default::default()
    };
    peer.send(&Packet::RegisterPk(key.clone()).to_wire())
        .await
        .unwrap();
    let Packet::RegisterPkResponse(r) = udp_reply(&peer).await else {
        panic!("key response missing")
    };
    assert_eq!(r.result, 0);
    assert_eq!(r.keep_alive, 15);
    key.uuid = b"OTHER_TEST_UUID".to_vec();
    peer.send(&Packet::RegisterPk(key).to_wire()).await.unwrap();
    let Packet::RegisterPkResponse(r) = udp_reply(&peer).await else {
        panic!("key response missing")
    };
    assert_eq!(r.result, 2);
    peer.send(&register.to_wire()).await.unwrap();
    let Packet::RegisterPeerResponse(r) = udp_reply(&peer).await else {
        panic!("peer response missing")
    };
    assert!(!r.request_pk);

    let devices = json_request(
        &state.router(None),
        "GET",
        "/api/v1/admin/devices",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(devices[0]["peer_id"], "peer123");
    assert_eq!(devices[0]["online"], true);
    assert_eq!(devices[0]["rendezvous_online"], true);
    assert_eq!(devices[0]["connection_state"], "rendezvous");
    assert_eq!(devices[0]["ip"], "127.0.0.1");
    assert_eq!(devices[0]["remote_ip"], "127.0.0.1");

    let mut query = tcp(nat_addr).await;
    let mut peers = vec!["absent".to_owned(); 9];
    peers[0] = "peer123".into();
    peers[7] = "peer123".into();
    peers[8] = "peer123".into();
    query
        .send(
            Packet::OnlineRequest(OnlineRequest {
                id: String::new(),
                peers,
            })
            .to_wire(),
        )
        .await
        .unwrap();
    let Packet::OnlineResponse(r) = response(&mut query).await else {
        panic!("online response missing")
    };
    assert_eq!(r.states, [0x81, 0x80]);

    let mut controller = tcp(id_addr).await;
    controller
        .send(
            Packet::PunchHoleRequest(PunchHoleRequest {
                id: "peer123".into(),
                nat_type: 1,
                udp_port: 35_000,
                ..Default::default()
            })
            .to_wire(),
        )
        .await
        .unwrap();
    let Packet::PunchHole(punch) = udp_reply(&peer).await else {
        panic!("punch missing")
    };
    assert_eq!(punch.udp_port, 35_000);
    assert_eq!(
        AddrMangle::decode(&punch.socket_addr),
        Some(controller.get_ref().local_addr().unwrap())
    );
    let punch_socket = UdpSocket::bind(LOOPBACK).await.unwrap();
    punch_socket.connect(id_addr).await.unwrap();
    let sent = PunchHoleSent {
        socket_addr: punch.socket_addr,
        id: "peer123".into(),
        nat_type: 1,
        ..Default::default()
    };
    punch_socket
        .send(&Packet::PunchHoleSent(sent).to_wire())
        .await
        .unwrap();
    let Packet::PunchHoleResponse(reply) = response(&mut controller).await else {
        panic!("punch reply missing")
    };
    assert!(reply.is_udp);
    assert_eq!(
        AddrMangle::decode(&reply.socket_addr),
        Some(punch_socket.local_addr().unwrap())
    );
    assert_eq!(reply.result, Some(PunchResult::NatType(1)));
    let key =
        sign::PublicKey::from_slice(&STANDARD.decode(&state.info().public_key).unwrap()).unwrap();
    let payload = sign::verify(&reply.pk, &key).unwrap();
    assert_eq!(
        IdPk::decode(payload.as_slice()).unwrap(),
        IdPk {
            id: "peer123".into(),
            pk
        }
    );

    let mut relay_requester = tcp(id_addr).await;
    relay_requester
        .send(
            Packet::RequestRelay(RequestRelay {
                id: "peer123".into(),
                uuid: "test-relay".into(),
                secure: true,
                ..Default::default()
            })
            .to_wire(),
        )
        .await
        .unwrap();
    let Packet::RequestRelay(relay) = udp_reply(&peer).await else {
        panic!("relay request missing")
    };
    assert_eq!(relay.uuid, "test-relay");
    assert_eq!(relay.relay_server, state.info().relay_server);
    let mut answer = tcp(id_addr).await;
    answer
        .send(
            Packet::RelayResponse(RelayResponse {
                socket_addr: relay.socket_addr,
                ..Default::default()
            })
            .to_wire(),
        )
        .await
        .unwrap();
    let Packet::RelayResponse(reply) = response(&mut relay_requester).await else {
        panic!("relay reply missing")
    };
    assert_eq!(reply.uuid, "test-relay");
    assert!(reply.refuse_reason.is_empty());

    let mut lan = tcp(id_addr).await;
    lan.send(
        Packet::PunchHoleRequest(PunchHoleRequest {
            id: "peer123".into(),
            ..Default::default()
        })
        .to_wire(),
    )
    .await
    .unwrap();
    let Packet::FetchLocalAddr(fetch) = udp_reply(&peer).await else {
        panic!("LAN request missing")
    };
    let local = AddrMangle::encode("192.0.2.5:21118".parse().unwrap());
    peer.send(
        &Packet::LocalAddr(kfr_server::wire::LocalAddr {
            socket_addr: AddrMangle::encode(AddrMangle::decode(&fetch.socket_addr).unwrap()),
            local_addr: local.clone(),
            id: "peer123".into(),
            ..Default::default()
        })
        .to_wire(),
    )
    .await
    .unwrap();
    let Packet::PunchHoleResponse(lan) = response(&mut lan).await else {
        panic!("LAN response missing")
    };
    assert_eq!(lan.result, Some(PunchResult::IsLocal(true)));
    assert_eq!(lan.socket_addr, local);

    let mut check = tcp(id_addr).await;
    let p = Packet::HealthCheck(HealthCheck {
        token: "TEST_TOKEN".into(),
    });
    check.send(p.clone().to_wire()).await.unwrap();
    assert_eq!(response(&mut check).await, p);
    let devices = json_request(
        &state.router(None),
        "GET",
        "/api/v1/admin/devices",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(devices[0]["peer_id"], "peer123");
    assert_eq!(devices[0]["online"], true);

    let mut rename = tcp(id_addr).await;
    rename
        .send(
            Packet::RegisterPk(RegisterPk {
                id: "new-peer".into(),
                old_id: "peer123".into(),
                uuid: b"TEST_UUID".to_vec(),
                ..Default::default()
            })
            .to_wire(),
        )
        .await
        .unwrap();
    let Packet::RegisterPkResponse(reply) = response(&mut rename).await else {
        panic!("rename response missing")
    };
    assert_eq!(reply.result, 0);
    let devices = json_request(
        &state.router(None),
        "GET",
        "/api/v1/admin/devices",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(devices[0]["peer_id"], "new-peer");
    assert_eq!(devices[0]["online"], false);
    servers.shutdown().await;
}

#[tokio::test]
async fn relay_preserves_prefetched_bytes_forwards_both_ways_and_disconnects() {
    let dir = directory();
    let listener = TcpListener::bind(LOOPBACK).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = State::open(
        dir.path(),
        "127.0.0.1",
        Ports {
            http: 21114,
            id: 21116,
            nat: 21115,
            relay: addr.port(),
            udp_relay: 21118,
        },
        false,
        200,
        ADMIN_TOKEN,
    )
    .await
    .unwrap();
    let mut tasks = JoinSet::new();
    tasks.spawn(state.relay.clone().serve(listener));
    let mut a = TcpStream::connect(addr).await.unwrap();
    let mut b = TcpStream::connect(addr).await.unwrap();
    let hello = Packet::RequestRelay(RequestRelay {
        uuid: "TEST_RELAY".into(),
        id: "peer-1".into(),
        ..Default::default()
    })
    .to_wire();
    let mut header = BytesMut::new();
    BytesCodec(MAX_CONTROL_FRAME)
        .encode(hello, &mut header)
        .unwrap();
    let mut first = header.clone();
    first.extend_from_slice(b"prefetched");
    a.write_all(&first).await.unwrap();
    b.write_all(&header).await.unwrap();
    let mut prefix = [0; 10];
    timeout(DEADLINE, async {
        tokio::select! {
            bytes = b.read_exact(&mut prefix) => { bytes.unwrap(); }
            unexpected = a.read_u8() => panic!("bytes looped to sender: {unexpected:?}"),
        }
    })
    .await
    .unwrap();
    assert_eq!(&prefix, b"prefetched");
    let payload = Bytes::from(vec![0xc7; 64 * 1024]);
    let mirror = Bytes::from(vec![0xe5; 64 * 1024]);
    timeout(DEADLINE, async {
        let (mut ar, mut aw) = a.split();
        let (mut br, mut bw) = b.split();
        let mut received_a = vec![0; mirror.len()];
        let mut received_b = vec![0; payload.len()];
        tokio::try_join!(
            aw.write_all(&payload),
            bw.write_all(&mirror),
            ar.read_exact(&mut received_a),
            br.read_exact(&mut received_b),
        )
        .unwrap();
        assert_eq!(received_a, mirror);
        assert_eq!(received_b, payload);
    })
    .await
    .unwrap();
    let router = state.router(None);
    let summaries = json_request(
        &router,
        "GET",
        "/api/v1/admin/sessions",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    let session = &summaries[0];
    assert_eq!(session["id"], "TEST_RELAY");
    let total = session["tx_bytes"].as_u64().unwrap() + session["rx_bytes"].as_u64().unwrap();
    assert_eq!(total, 131_082);
    assert_eq!(session["forwarded_bytes"], total);
    assert_eq!(session["peer_a"], "peer-1");
    assert_eq!(session["peer_b"], "peer-1");
    assert_eq!(session["rate_limit_mbps"], 200);
    timeout(DEADLINE, async {
        loop {
            if state
                .relay
                .snapshot()
                .iter()
                .any(|session| session.rx_bps > 0 && session.tx_bps > 0)
            {
                break;
            }
            a.write_all(b"a").await.unwrap();
            b.write_all(b"b").await.unwrap();
            assert_eq!(a.read_u8().await.unwrap(), b'b');
            assert_eq!(b.read_u8().await.unwrap(), b'a');
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    json_request(
        &router,
        "DELETE",
        "/api/v1/admin/sessions/TEST_RELAY",
        Some(ADMIN_TOKEN),
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(state.relay.snapshot().is_empty());
    assert_eq!(
        timeout(DEADLINE, a.read(&mut prefix))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert_eq!(
        timeout(DEADLINE, b.read(&mut prefix))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    tasks.shutdown().await;
}
