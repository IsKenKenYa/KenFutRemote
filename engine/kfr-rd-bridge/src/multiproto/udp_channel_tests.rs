use std::{path::Path, sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed}};

use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, Message as ControlMessage, VideoFrame as EncodedFrame};
use hbb_common::{
    protobuf::Message as _,
    tokio::{net::{TcpListener, TcpStream}, runtime::Handle},
    Stream,
};
use librustdesk::{InvokeUiSession, kfr_video::{HostVideo, MediaEvent, MediaRequest, MediaRoute, VideoMedia, video_frames_sent}};
use reqwest::Url;
use serde_json::{Value, json};

use super::*;
use crate::{
    config::Events,
    multiproto::{
        TransportMode,
        video_session::{VideoSession, receive_video},
        ws_signal_client::{CandidateKind, SignalClient, SignalConfig},
    },
    session_ui::SessionUi,
    tests::TlsListener,
};

const ADMIN_TOKEN: &str = "TEST_ADMIN_TOKEN_FOR_KFRS";

async fn launch(directory: &Path) -> (kfr_server::ServerInfo, Vec<JoinHandle<()>>) {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stun = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let relay = UdpSocket::bind("127.0.0.1:21118").await.unwrap();
    let ports = kfr_server::Ports {
        http: tcp.local_addr().unwrap().port(),
        id: stun.local_addr().unwrap().port(),
        nat: 21115,
        relay: 21117,
        udp_relay: relay.local_addr().unwrap().port(),
    };
    let state = kfr_server::State::open(directory, "127.0.0.1", ports, true, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let info = state.info().clone();
    let router = state.router(None);
    let rendezvous = state.rendezvous(stun);
    let tasks = vec![
        tokio::spawn(async move {
            axum::serve(TlsListener::new(tcp), router)
                .await
                .unwrap()
        }),
        tokio::spawn(async move { rendezvous.serve_udp().await.unwrap() }),
        tokio::spawn(async move { state.udp_relay.clone().serve(relay).await.unwrap() }),
    ];
    (info, tasks)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authenticated_signaling_opens_direct_and_relay_media() {
    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let (info, mut tasks) = launch(directory.path()).await;
    let http = reqwest::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let credentials = json!({"username":"media-user", "password":"TEST_PASSWORD"});
    http.post(format!("{}/api/v1/admin/users", info.api_url))
        .bearer_auth(ADMIN_TOKEN)
        .json(&credentials)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let login: Value = http
        .post(format!("{}/api/v1/auth/login", info.api_url))
        .json(&credentials)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = login["token"].as_str().unwrap();
    let api_url = Url::parse(&info.api_url).unwrap();
    let mut clients = Vec::new();
    for (peer, host) in [("controller", true), ("controller", false), ("host", true)] {
        http.post(format!("{}/api/v1/devices/heartbeat", info.api_url))
            .bearer_auth(token)
            .json(&json!({"peer_id":peer}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let (client, task) = SignalClient::start(&Handle::current());
        client.configure(Some(
            SignalConfig::new(
                &api_url,
                &info.signal_ws_url,
                token.into(),
                peer.into(),
                host,
                info.stun_addr.clone(),
                info.udp_relay_addr.clone(),
            )
            .unwrap(),
        ));
        client.wait_for_candidates().await.unwrap();
        tasks.push(task);
        clients.push(client);
    }
    let sender = &clients[1];
    let host = &clients[2];
    let mut incoming = host.subscribe_incoming();
    let reflected = |candidates: Vec<Candidate>| {
        candidates
            .into_iter()
            .find(|candidate| candidate.kind == CandidateKind::Srflx)
            .unwrap()
            .addr
    };
    let sender_address = reflected(sender.wait_for_candidates().await.unwrap());
    let host_address = reflected(host.wait_for_candidates().await.unwrap());
    let port = sender_address.port();
    let advertised = vec![
        Candidate {
            kind: CandidateKind::Usb,
            addr: sender_address,
        },
        Candidate {
            kind: CandidateKind::Lan,
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
        },
        Candidate {
            kind: CandidateKind::Ipv6,
            addr: SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        },
    ];

    for (session, use_relay) in [("direct-test", false), ("relay-test", true)] {
        let mut result = sender
            .request_punch("host", session, advertised.clone())
            .await
            .unwrap();
        let mut dispatch = timeout(Duration::from_secs(2), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.start.from_peer_id, "host");
        assert_eq!(dispatch.start.from_peer_id, "controller");
        assert_eq!(dispatch.start.candidates, advertised);
        assert_eq!(
            result.start.start_at_unix_ms,
            dispatch.start.start_at_unix_ms
        );
        assert!(
            result
                .start
                .candidates
                .iter()
                .any(|candidate| candidate.addr == host_address
                    && candidate.kind == CandidateKind::Srflx)
        );
        result
            .start
            .candidates
            .retain(|candidate| candidate.addr == host_address);
        if use_relay {
            result.start.candidates.clear();
            dispatch.start.candidates.clear();
        }
        let begin = Instant::now();
        let key = [0x55; 32];
        let (mut tx, mut rx) =
            tokio::try_join!(result.open_media(&key), dispatch.open_media(&key)).unwrap();
        if use_relay {
            assert!(begin.elapsed() >= DIRECT_WINDOW);
            assert_eq!(tx.tier(), TransportTier::Relay);
            assert_eq!(tx.destination(), "127.0.0.1:21118".parse().unwrap());
        } else {
            assert_eq!(tx.tier(), TransportTier::Ipv4Punched);
            assert_eq!(tx.destination(), host_address);
            assert_eq!(rx.destination(), sender_address);
        }

        let forged = packetize(&tx.cipher.token, 1_000, false, b"tamper", 0, 1_200).unwrap();
        let mut packet = if use_relay {
            relay_header(DATA, &tx.cipher.token).to_vec()
        } else {
            Vec::new()
        };
        packet.extend(tx.cipher.seal(VIDEO, &forged[0]));
        *packet.last_mut().unwrap() ^= 1;
        tx.route.send(&packet, tx.destination()).await.unwrap();
        let frame = VideoFrame {
            frame_id: 1,
            keyframe: true,
            payload: (0..180_000).map(|i| (i % 251) as u8).collect(),
        };
        let (sent, received) = tokio::join!(
            tx.send_frame(&frame, 2, 1_200, 100_000_000, Duration::from_millis(16)),
            timeout(Duration::from_secs(2), rx.receive_frame()),
        );
        sent.unwrap();
        assert_eq!(received.unwrap().unwrap(), frame);
        assert_eq!(rx.stats().frames_completed, 1);
    }

    let session_id = "production-video-test";
    let request = |controller, peer_id: &str| MediaRequest {
        peer_id: peer_id.into(),
        session_id: session_id.into(),
        mode: "auto".into(),
        key: [0x55; 32],
        controller,
    };
    let mut host_media = VideoSession::open(host.clone(), request(false, "controller"));
    assert!(matches!(host_media.next().await, MediaEvent::Listening));
    let mut controller = VideoSession::open(sender.clone(), request(true, "host"));
    let MediaEvent::Ready(direct_route) = timeout(Duration::from_secs(4), controller.next()).await.unwrap() else {
        panic!("controller did not open UDP video");
    };
    let MediaEvent::Ready(route) = timeout(Duration::from_secs(4), host_media.next()).await.unwrap() else {
        panic!("host did not open UDP video");
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (client, accepted) = tokio::join!(TcpStream::connect(address), listener.accept());
    let (accepted, client_address) = accepted.unwrap();
    let mut host_stream = Stream::from(accepted, client_address);
    let mut client_stream = Stream::from(client.unwrap(), address);
    let mut host_video = HostVideo::default();
    host_video.install(session_id.into(), Box::new(host_media));
    host_video.ready(route);
    host_video.start();
    assert_ne!(direct_route.tier, "relay");
    let fault = Arc::new(PacketLoss::default());
    let endpoint = sender.media_endpoint().unwrap();
    *endpoint.drop_received.lock().unwrap() = Some(fault.clone().filter());
    let host_endpoint = host.media_endpoint().unwrap();
    *host_endpoint.drop_received.lock().unwrap() = Some(Box::new({
        let fault = fault.clone();
        move |_, packet| {
            if !packet.starts_with(b"KFRF\x02") {
                return false;
            }
            if fault.blocked.load(Relaxed) {
                return true;
            }
            if packet.len() == AUTH_OVERHEAD {
                fault.reverse_heartbeat.store(true, Relaxed);
            }
            false
        }
    }));
    let (events, _) = Events::channel();
    let ui = SessionUi::new(1, "host".into(), events);
    ui.kfr_video_route(Some(direct_route));
    let mut message = ControlMessage::new();
    let before = video_frames_sent();

    for index in 0..20 {
        message.set_video_frame(encoded_frame_at(1_000 + index));
        send_and_check_frame(&mut host_video, &mut host_stream, &mut controller, &message, &ui).await;
    }
    let direct_stats = ui.stats();
    assert_eq!(direct_stats["udp_video_frames_received"], 20);
    let fec_rate = direct_stats["fec_recovery_rate"].as_f64().unwrap();
    assert!(fec_rate > 0.0);

    // 最后一帧交付时可能还有校验包在路上。
    let payload_bytes = message.video_frame().write_to_bytes().unwrap();
    let parity = crate::multiproto::video_session::adaptive_parity_shards(payload_bytes.len(), 1_200, 0);
    let frame_packets = packetize(&[0; 16], 1, true, &payload_bytes, parity, 1_200 - AUTH_OVERHEAD).unwrap().len();
    let expected_packets = frame_packets * 20;
    timeout(Duration::from_secs(1), async {
        while fault.direct.load(Relaxed) < expected_packets || !fault.reverse_heartbeat.load(Relaxed) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }).await.unwrap();
    let dropped = fault.dropped.load(Relaxed);
    assert_eq!(fault.direct.load(Relaxed), expected_packets);
    assert_eq!(dropped * 20, expected_packets);
    fault.blocked.store(true, Relaxed);

    let migration = Instant::now();
    let (host_event, controller_event) = timeout(Duration::from_secs(6), async {
        tokio::join!(host_video.next_media_event(), controller.next())
    }).await.unwrap();
    let migration_ms = migration.elapsed().as_millis();
    let host_route = expect_relay_route(host_event);
    let controller_route = expect_relay_route(controller_event);
    host_video.ready(host_route);
    ui.kfr_video_route(Some(controller_route));
    for index in 0..5 {
        message.set_video_frame(encoded_frame_at(1_020 + index));
        send_and_check_frame(&mut host_video, &mut host_stream, &mut controller, &message, &ui).await;
    }
    let relay_stats = ui.stats();
    assert_eq!(relay_stats["transport_tier"], "relay");
    assert_eq!(relay_stats["effective_ceiling_mbps"], 120);
    assert_eq!(relay_stats["ceiling_reason"], "public_relay_cap");
    assert_eq!(relay_stats["udp_video_frames_received"], 25);
    assert_eq!(relay_stats["udp_video_frame_sequence_gaps"], 0);
    assert!(fault.relayed.load(Relaxed) > 0);
    assert!(timeout(Duration::from_millis(30), client_stream.next()).await.is_err());
    let after = timeout(Duration::from_secs(1), async {
        loop {
            let current = video_frames_sent();
            if current.udp_video_frames_sent - before.udp_video_frames_sent >= 25 {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    let tcp_frames = after.tcp_video_frames_sent - before.tcp_video_frames_sent;
    assert_eq!(tcp_frames, 0);
    assert_eq!(after.udp_video_frames_sent - before.udp_video_frames_sent, 25);
    println!("kfrs: tcp_video_frames_sent={tcp_frames}, direct_loss={dropped}/{expected_packets}, fec_recovery_rate={fec_rate}, reassembled=20 direct + 5 relay, migrated in {migration_ms} ms to {}", controller_route.peer);

    ui.configure_stream(|settings| settings.mode = TransportMode::RustdeskCompat);
    assert_eq!(ui.kfr_video_mode(), Some("rustdesk_compat"));
    host_video.stop();
    drop(controller);
    host_video.send_service_message(&message, &mut host_stream).await.unwrap();
    let bytes = timeout(Duration::from_secs(1), client_stream.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(ControlMessage::parse_from_bytes(&bytes).unwrap(), message);
    let compat = video_frames_sent();
    assert_eq!(compat.tcp_video_frames_sent, before.tcp_video_frames_sent + 1);
    assert_eq!(compat.udp_video_frames_sent, after.udp_video_frames_sent);

    http.post(format!("{}/api/logout", info.api_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    for task in &tasks {
        task.abort();
    }
    for task in tasks {
        assert!(task.await.unwrap_err().is_cancelled());
    }
}

#[derive(Default)]
struct PacketLoss {
    blocked: AtomicBool,
    reverse_heartbeat: AtomicBool,
    direct: AtomicUsize,
    dropped: AtomicUsize,
    relayed: AtomicUsize,
}

impl PacketLoss {
    fn filter(self: Arc<Self>) -> Box<dyn FnMut(SocketAddr, &[u8]) -> bool + Send> {
        let mut seed = 0x0786_c2d3_u32;
        let mut loss_index = 0;
        Box::new(move |from, packet| {
            if packet.starts_with(b"KFRU\x02") && from == SocketAddr::from(([127, 0, 0, 1], 21118)) {
                self.relayed.fetch_add(1, Relaxed);
            }
            if !packet.starts_with(b"KFRF\x02") {
                return false;
            }
            if self.blocked.load(Relaxed) {
                return true;
            }
            if packet.len() <= AUTH_OVERHEAD + HEADER_LEN {
                return false;
            }
            // 每 20 个真实视频包随机丢弃 1 个，固定种子使测试可重复。
            let index = self.direct.fetch_add(1, Relaxed) % 20;
            if index == 0 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                loss_index = (seed >> 16) as usize % 20;
            }
            if index != loss_index {
                return false;
            }
            self.dropped.fetch_add(1, Relaxed);
            true
        })
    }
}

fn expect_relay_route(event: MediaEvent) -> MediaRoute {
    let MediaEvent::Ready(route) = event else {
        panic!("UDP session closed before relay migration");
    };
    assert_eq!(route.tier, "relay");
    assert_eq!(route.peer, "127.0.0.1:21118".parse().unwrap());
    route
}

async fn send_and_check_frame(
    host: &mut HostVideo, stream: &mut Stream, controller: &mut VideoSession,
    message: &ControlMessage, ui: &SessionUi,
) {
    host.send_service_message(message, stream).await.unwrap();
    let MediaEvent::Frame(received, stats, _) = timeout(Duration::from_secs(2), controller.next()).await.unwrap() else {
        panic!("video did not arrive over UDP");
    };
    assert_eq!(&received, message.video_frame());
    ui.kfr_video_stats(stats, true);
}

#[tokio::test]
async fn udp_loss_requests_refresh_without_waiting_for_the_missing_frame_and_reports_fec() {
    let tx = MediaEndpoint::open().unwrap();
    let rx = MediaEndpoint::open().unwrap();
    let candidate = |endpoint: &MediaEndpoint| Candidate {
        kind: CandidateKind::Lan,
        addr: SocketAddr::from(([127, 0, 0, 1], endpoint.local_port().unwrap())),
    };
    let start = |other| PunchStart {
        from_peer_id: "example.test".into(),
        session_id: "loss-test".into(),
        candidates: vec![other],
        start_at_unix_ms: unix_ms(),
    };
    let host_start = start(candidate(&rx));
    let controller_start = start(candidate(&tx));
    let key = [0x55; 32];
    let (tx, mut rx) = tokio::try_join!(
        tx.punch(&host_start, unix_ms(), &key, false, None, None),
        rx.punch(&controller_start, unix_ms(), &key, true, None, None),
    ).unwrap();
    let payload = encoded_frame().write_to_bytes().unwrap();
    let (events, mut received) = mpsc::channel(3);
    let reader = tokio::spawn(async move { receive_video(&mut rx, &events).await });

    for (id, take, skip) in [(1, 1, 0), (2, usize::MAX, 2)] {
        let shards = packetize(&tx.cipher.token, id, true, &payload, 2, 1_000).unwrap();
        for packet in shards.into_iter().skip(skip).take(take) {
            tx.route.send(&tx.cipher.seal(VIDEO, &packet), tx.destination()).await.unwrap();
        }
    }

    let MediaEvent::Refresh(stats) = timeout(Duration::from_secs(1), received.recv()).await.unwrap().unwrap() else {
        panic!("an incomplete frame must request a keyframe");
    };
    assert_eq!(stats.frames_dropped, 1);
    let MediaEvent::Frame(frame, stats, _) = timeout(Duration::from_secs(1), received.recv()).await.unwrap().unwrap() else {
        panic!("the newer frame must be delivered after the refresh request");
    };
    assert_eq!(frame, encoded_frame());
    assert_eq!(stats.frames_recovered, 1);
    let (events, _) = Events::channel();
    let ui = SessionUi::new(2, "example.test".into(), events);
    ui.kfr_video_route(Some(MediaRoute { peer: tx.destination(), tier: "lan_direct" }));
    ui.kfr_video_stats(stats, true);
    let json = ui.stats();
    assert_eq!(json["transport_tier"], "lan_direct");
    assert!(json["fec_recovery_rate"].as_f64().unwrap() > 0.0);
    assert!(json["udp_video_packets_received"].as_u64().unwrap() > 0);
    assert_eq!(json["udp_video_frames_dropped"], 1);
    assert_eq!(json["udp_video_frame_sequence_gaps"], 1);
    reader.abort();
    assert!(reader.await.unwrap_err().is_cancelled());
}

#[test]
fn link_local_media_route_activates_usb_bitrate_ceiling() {
    let (events, mut receiver) = Events::channel();
    let ui = SessionUi::new(3, "example.test".into(), events);
    let profile = ui.kfr_video_route(Some(MediaRoute {
        peer: "169.254.0.2:21118".parse().unwrap(),
        tier: "lan_direct",
    })).unwrap();
    assert!(ui.available_routes().usb_wired);
    assert!(profile.usb_wired);
    assert_eq!(profile.effective_ceiling_mbps, 500);
    assert_eq!(profile.ceiling_reason, "usb_wired");
    let stats = ui.stats();
    assert_eq!(stats["effective_ceiling_mbps"], 500);
    assert_eq!(stats["transport_tier"], "usb_wired");
    assert_eq!(stats["ceiling_reason"], "usb_wired");
    let quality = receiver.try_recv().unwrap();
    assert_eq!(quality["type"], "quality");
    assert_eq!(quality["effective_ceiling_mbps"], 500);
    assert_eq!(quality["ceiling_reason"], "usb_wired");
    println!("USB: transport_tier={}, effective_ceiling_mbps={}, ceiling_reason={}", stats["transport_tier"], stats["effective_ceiling_mbps"], stats["ceiling_reason"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ws_relay_fallback_carries_encrypted_fec_frames_when_udp_is_blocked() {
    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stun = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ports = kfr_server::Ports {
        http: tcp.local_addr().unwrap().port(),
        id: stun.local_addr().unwrap().port(),
        nat: 21115,
        relay: 21117,
        udp_relay: 21118,
    };
    let state = kfr_server::State::open(directory.path(), "127.0.0.1", ports, true, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let info = state.info().clone();
    let router = state.router(None);
    let server = tokio::spawn(async move {
        axum::serve(TlsListener::new(tcp), router).await.unwrap();
    });
    let http = reqwest::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let credentials = json!({"username":"ws-relay-user", "password":"TEST_PASSWORD"});
    http.post(format!("{}/api/v1/admin/users", info.api_url))
        .bearer_auth(ADMIN_TOKEN)
        .json(&credentials)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let login: Value = http
        .post(format!("{}/api/v1/auth/login", info.api_url))
        .json(&credentials)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = login["token"].as_str().unwrap().to_owned();
    let ws_url = Url::parse(&info.derp_ws_url).unwrap();
    let tx_ep = MediaEndpoint::open().unwrap();
    let rx_ep = MediaEndpoint::open().unwrap();
    let start_a = PunchStart {
        from_peer_id: "host".into(),
        session_id: "ws-fallback-session".into(),
        candidates: Vec::new(),
        start_at_unix_ms: unix_ms(),
    };
    let start_b = PunchStart {
        from_peer_id: "controller".into(),
        session_id: "ws-fallback-session".into(),
        candidates: Vec::new(),
        start_at_unix_ms: unix_ms(),
    };
    let key = [0x42; 32];
    let ws_a = WsRelayEndpoint {
        url: ws_url.clone(),
        token: token.clone(),
        peer_id: "host".into(),
    };
    let ws_b = WsRelayEndpoint {
        url: ws_url,
        token,
        peer_id: "controller".into(),
    };
    let (mut tx, mut rx) = tokio::try_join!(
        tx_ep.punch(&start_a, unix_ms(), &key, false, None, Some(ws_a)),
        rx_ep.punch(&start_b, unix_ms(), &key, true, None, Some(ws_b)),
    )
    .unwrap();
    assert_eq!(tx.tier(), TransportTier::WsRelay);
    assert_eq!(rx.tier(), TransportTier::WsRelay);

    let payload = encoded_frame().write_to_bytes().unwrap();
    let frame = VideoFrame {
        frame_id: 1,
        keyframe: true,
        payload: payload.clone(),
    };
    let send = tx.send_frame(&frame, 2, 1_200, 10_000_000, Duration::from_millis(16));
    let recv = timeout(Duration::from_secs(3), rx.receive_frame());
    let (sent, received) = tokio::join!(send, recv);
    sent.unwrap();
    let received = received.unwrap().unwrap();
    assert_eq!(received.frame_id, 1);
    assert!(received.keyframe);
    assert_eq!(received.payload, payload);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn network_doctor_probes_distinguish_live_handshakes_from_dead_ports() {
    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stun = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp_relay_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dead_udp_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dead_udp_port = dead_udp_sock.local_addr().unwrap().port();
    drop(dead_udp_sock);
    let ports = kfr_server::Ports {
        http: tcp.local_addr().unwrap().port(),
        id: stun.local_addr().unwrap().port(),
        nat: 21115,
        relay: 21117,
        udp_relay: udp_relay_sock.local_addr().unwrap().port(),
    };
    let state = kfr_server::State::open(directory.path(), "127.0.0.1", ports, true, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let info = state.info().clone();
    let router = state.router(None);
    let udp_relay = state.udp_relay.clone();
    let server = tokio::spawn(async move {
        axum::serve(TlsListener::new(tcp), router).await.unwrap();
    });
    let udp_task = tokio::spawn(async move { udp_relay.serve(udp_relay_sock).await.unwrap() });

    let live_udp = crate::multiproto::doctor::probe_udp_relay(info.udp_relay_addr.clone()).await;
    assert_eq!(live_udp["reachable"], true);
    assert_eq!(live_udp["probe_depth"], "handshake");
    assert!(live_udp["rtt_ms"].is_u64());

    let dead_udp = crate::multiproto::doctor::probe_udp_relay(format!("127.0.0.1:{dead_udp_port}")).await;
    assert_eq!(dead_udp["reachable"], false);
    assert_eq!(dead_udp["probe_depth"], "handshake");

    // 1. 未登录（无 Bearer token）收到 401：仅标注 http_auth_required，不冒充 WebSocket 握手成功。
    let unauth_ws = crate::multiproto::doctor::probe_ws_relay(info.derp_ws_url.clone(), None).await;
    assert_eq!(unauth_ws["reachable"], true);
    assert_eq!(unauth_ws["probe_depth"], "http_auth_required");
    assert!(unauth_ws["rtt_ms"].is_u64());

    // 2. 无效凭据收到 401：必须判定为不可达（http_rejected）。
    let bad_token_ws = crate::multiproto::doctor::probe_ws_relay(
        info.derp_ws_url.clone(),
        Some("INVALID_TEST_TOKEN".into()),
    )
    .await;
    assert_eq!(bad_token_ws["reachable"], false);
    assert_eq!(bad_token_ws["probe_depth"], "http_rejected");

    // 3. 携带有效登录 token 完成真实 101 WebSocket 升级：才判定 tls_websocket 握手正常。
    let http = reqwest::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let creds = json!({"username": "doctor-user", "password": "TEST_PASSWORD"});
    http.post(format!("{}/api/v1/admin/users", info.api_url))
        .bearer_auth(ADMIN_TOKEN)
        .json(&creds)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let login: Value = http
        .post(format!("{}/api/v1/auth/login", info.api_url))
        .json(&creds)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = login["token"].as_str().unwrap().to_owned();
    let auth_ws = crate::multiproto::doctor::probe_ws_relay(info.derp_ws_url.clone(), Some(token)).await;
    assert_eq!(auth_ws["reachable"], true);
    assert_eq!(auth_ws["probe_depth"], "tls_websocket");
    assert!(auth_ws["rtt_ms"].is_u64());

    // 4. 错误路径 / 404 / 403 均判定不可达。
    let bad_path_ws = crate::multiproto::doctor::probe_ws_relay(
        info.derp_ws_url.replace("/api/v1/relay/ws", "/api/v1/does-not-exist"),
        None,
    )
    .await;
    assert_eq!(bad_path_ws["reachable"], false);
    assert_eq!(bad_path_ws["probe_depth"], "http_rejected");

    server.abort();
    udp_task.abort();
}

fn encoded_frame() -> EncodedFrame {
    encoded_frame_at(1_000)
}

fn encoded_frame_at(pts: i64) -> EncodedFrame {
    // FFmpeg: testsrc2=s=160x90:r=30, libx264 ultrafast, QP 14, 单个 Annex-B IDR。
    let mut frame = EncodedFrame::new();
    frame.set_h264s(EncodedVideoFrames {
        frames: vec![EncodedVideoFrame {
            data: hbb_common::bytes::Bytes::from_static(include_bytes!("test_pattern.h264")),
            pts,
            key: true,
            ..Default::default()
        }],
        ..Default::default()
    });
    frame
}
