use std::path::Path;

use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, Message as ControlMessage, VideoFrame as EncodedFrame};
use hbb_common::{
    protobuf::Message as _,
    tokio::{net::{TcpListener, TcpStream}, runtime::Handle},
    Stream,
};
use librustdesk::{InvokeUiSession, kfr_video::{HostVideo, MediaEvent, MediaRequest, MediaRoute, VideoMedia, video_frames_sent}};
use reqwest::Url;
use rustls::{ServerConfig, crypto::ring::default_provider, pki_types::PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use super::*;
use crate::{
    config::Events,
    multiproto::{
        TransportMode,
        video_session::{VideoSession, receive_video},
        ws_signal_client::{CandidateKind, SignalClient, SignalConfig},
    },
    session_ui::SessionUi,
};

const ADMIN_TOKEN: &str = "TEST_ADMIN_TOKEN_FOR_KFRS";

struct TlsListener(TcpListener, TlsAcceptor);

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (tcp, address) = self.0.accept().await.unwrap();
            if let Ok(tls) = self.1.accept(tcp).await {
                return (tls, address);
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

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
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
        )
        .unwrap();
    let info = state.info().clone();
    let router = state.router(None);
    let rendezvous = state.rendezvous(stun);
    let tasks = vec![
        tokio::spawn(async move {
            axum::serve(TlsListener(tcp, Arc::new(config).into()), router)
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
    let MediaEvent::Ready(_) = timeout(Duration::from_secs(4), controller.next()).await.unwrap() else {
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
    let frame = encoded_frame();
    let mut message = ControlMessage::new();
    message.set_video_frame(frame.clone());
    let before = video_frames_sent();

    host_video.send_service_message(&message, &mut host_stream).await.unwrap();
    let MediaEvent::Frame(received, stats, _) = timeout(Duration::from_secs(2), controller.next()).await.unwrap() else {
        panic!("video did not arrive over UDP");
    };
    assert_eq!(received, frame);
    assert_eq!(stats.frames_received, 1);
    assert!(timeout(Duration::from_millis(30), client_stream.next()).await.is_err());
    let after = video_frames_sent();
    assert_eq!(after.tcp_video_frames_sent - before.tcp_video_frames_sent, 0);
    assert_eq!(after.udp_video_frames_sent - before.udp_video_frames_sent, 1);

    let (events, _) = Events::channel();
    let ui = SessionUi::new(1, "host".into(), events);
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
        tx.punch(&host_start, unix_ms(), &key, false, None),
        rx.punch(&controller_start, unix_ms(), &key, true, None),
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
    let profile = ui.kfr_video_route(Some(MediaRoute {
        peer: "169.254.0.2:21118".parse().unwrap(),
        tier: "lan_direct",
    })).unwrap();
    assert!(profile.usb_wired);
    ui.kfr_video_stats(stats, true);
    let json = ui.stats();
    assert_eq!(json["transport_tier"], "usb_wired");
    assert!(json["fec_recovery_rate"].as_f64().unwrap() > 0.0);
    assert!(json["udp_video_packets_received"].as_u64().unwrap() > 0);
    assert_eq!(json["udp_video_frames_dropped"], 1);
    assert_eq!(json["udp_video_frame_sequence_gaps"], 1);
    reader.abort();
    assert!(reader.await.unwrap_err().is_cancelled());
}

fn encoded_frame() -> EncodedFrame {
    let mut frame = EncodedFrame::new();
    frame.set_h264s(EncodedVideoFrames {
        frames: vec![EncodedVideoFrame {
            data: vec![0x55; 3_000].into(),
            key: true,
            ..Default::default()
        }],
        ..Default::default()
    });
    frame
}
