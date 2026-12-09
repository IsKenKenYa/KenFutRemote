use std::{net::SocketAddr, sync::Arc, time::Duration};

use bytes::Bytes;
use hyper::{Request, StatusCode, client::conn::http1};
use hyper_util::rt::TokioIo;
use kfr_core::{
    extensions::{
        magicsock::{LocalPath, MagicSock, PacketRelay, Route},
        p2p::NatType,
        websocket::{DerpSocket, SignalSocket},
    },
    store::{encode_hex, spki_sha256},
    unified::media::relay::RelayTrust,
};
use kfr_protocol::{
    auth::{DevicePlatform, DeviceRecord, User, UserRole},
    signal::{
        PACKET_RELAY_ALPN, PathCandidates, RelayPeerRole, RelayReady, RelayTicket, SignalMessage,
    },
};
use kfr_server::{
    api, relay,
    signal::{
        PresenceToken, RelayEndpointInfo, RelayTickets, SignalError, SignalService,
        challenge_envelope,
    },
    storage::{ServerStorage, SqliteStorage},
    tls::serve_https,
};
use quinn::{
    Connection, Endpoint,
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use rustls::{
    NamedGroup, RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::{
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinSet,
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(10);
const SESSION: &str = "packet-session";

struct Fixture {
    signal: SignalService,
    storage: Arc<SqliteStorage>,
    host: PresenceToken,
    client: PresenceToken,
    origin: String,
    quic: SocketAddr,
    pin: [u8; 32],
    _servers: JoinSet<()>,
}

impl Fixture {
    async fn start() -> Self {
        Self::start_with_tls(relay::derp::serve_tls).await
    }

    async fn start_with_tls<F>(
        serve: impl FnOnce(TcpListener, Arc<rustls::ServerConfig>, axum::Router) -> F,
    ) -> Self
    where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let cert = cert();
        let pin = spki_sha256(&cert).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("wss://{}", listener.local_addr().unwrap());
        let endpoint = relay::bind(
            "127.0.0.1:0".parse().unwrap(),
            quinn::ServerConfig::with_crypto(Arc::new(
                QuicServerConfig::try_from(tls(PACKET_RELAY_ALPN)).unwrap(),
            )),
        )
        .unwrap();
        let quic = endpoint.local_addr().unwrap();
        let storage = Arc::new(SqliteStorage::connect("sqlite::memory:").await.unwrap());
        storage.ensure_default_tenant().await.unwrap();
        storage
            .create_user(
                &User {
                    id: "owner".into(),
                    tenant_id: "default".into(),
                    username: "owner".into(),
                    role: UserRole::Member,
                    created_at_unix: 1,
                },
                "unused",
            )
            .await
            .unwrap();
        let tickets = RelayTickets::new(true);
        let signal = SignalService::new(storage.clone(), tickets.clone());
        let host = presence(&storage, &signal, "host").await;
        let client = presence(&storage, &signal, "client").await;
        let router = api::router(storage.clone(), signal.clone(), Some("TEST_TOKEN".into()));
        let mut servers = JoinSet::new();
        let https = serve(listener, Arc::new(tls(b"http/1.1")), router);
        servers.spawn(async move { https.await.unwrap() });
        let relay_db = storage.clone();
        servers.spawn(async move {
            relay::serve_endpoint(endpoint, tickets, Some(relay_db))
                .await
                .unwrap()
        });
        Self {
            signal,
            storage,
            host,
            client,
            origin,
            quic,
            pin,
            _servers: servers,
        }
    }

    async fn tickets(&self) -> (RelayTicket, RelayTicket) {
        let pair = self
            .signal
            .request_relay_tickets(
                "owner",
                SESSION,
                "host",
                "client",
                &RelayEndpointInfo {
                    relay_addr: self.origin.clone(),
                    relay_spki_pin_hex: encode_hex(&self.pin),
                },
            )
            .await
            .unwrap();
        let events = self.signal.poll("host", &self.host.token).unwrap();
        let SignalMessage::RelayTicketIssued(host) = &events[0].message else {
            panic!("missing host ticket")
        };
        (host.clone(), pair.client_ticket)
    }

    fn trust(&self) -> RelayTrust {
        RelayTrust::PinnedSpki(self.pin)
    }
}

fn cert() -> CertificateDer<'static> {
    CertificateDer::from_pem_slice(include_bytes!("fixtures/localhost-test-cert.pem")).unwrap()
}

fn tls(alpn: &[u8]) -> rustls::ServerConfig {
    let key =
        PrivateKeyDer::from_pem_slice(include_bytes!("fixtures/localhost-test-key.pem")).unwrap();
    let mut config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert()], key)
        .unwrap();
    config.alpn_protocols = vec![alpn.to_vec()];
    config
}

fn roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.add(cert()).unwrap();
    roots
}

async fn presence(storage: &SqliteStorage, signal: &SignalService, id: &str) -> PresenceToken {
    let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap();
    let public = encode_hex(key.public_key().as_ref());
    storage
        .register_device(&DeviceRecord {
            id: id.into(),
            tenant_id: "default".into(),
            owner_user_id: "owner".into(),
            display_name: id.into(),
            platform: DevicePlatform::Linux,
            public_key_ed25519: public.clone(),
            last_observed_addr: None,
            last_seen_unix: 0,
            created_at_unix: 1,
        })
        .await
        .unwrap();
    let challenge = signal.request_challenge(id, &public).await.unwrap();
    let signature = encode_hex(key.sign(&challenge_envelope(&challenge, &[])).as_ref());
    signal
        .verify_challenge(id, &challenge.nonce_hex, &signature, vec![])
        .await
        .unwrap()
}

#[tokio::test]
async fn https_health_checks_reuse_one_tls_connection() {
    let fixture = Fixture::start_with_tls(serve_https).await;
    timeout(WAIT, async {
        let addr = fixture.origin.strip_prefix("wss://").unwrap();
        let tcp = TcpStream::connect(addr).await.unwrap();
        let mut config =
            rustls::ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
                .with_root_certificates(roots())
                .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect("localhost".try_into().unwrap(), tcp)
            .await
            .unwrap();
        assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
        let (mut requests, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
        let mut connections = JoinSet::new();
        connections.spawn(connection);
        for _ in 0..2 {
            let request = Request::get("/healthz")
                .header("host", addr)
                .body(axum::body::Body::empty())
                .unwrap();
            let response = requests.send_request(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 16)
                .await
                .unwrap();
            assert_eq!(body, "ok");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn websocket_pushes_offer_answer_and_path_frames_without_http_polling() {
    let fixture = Fixture::start_with_tls(serve_https).await;
    let mut host = SignalSocket::connect(
        &fixture.origin,
        fixture.trust(),
        "host",
        &fixture.host.token,
    )
    .await
    .unwrap();
    let mut client = SignalSocket::connect(
        &fixture.origin,
        fixture.trust(),
        "client",
        &fixture.client.token,
    )
    .await
    .unwrap();
    let invalid = SignalSocket::connect(
        &fixture.origin,
        fixture.trust(),
        "host",
        &fixture.client.token,
    )
    .await;
    assert!(invalid.is_err());
    timeout(WAIT, async {
        let offer = SignalMessage::SessionOffer {
            session_id: SESSION.into(),
            from_user_id: "owner".into(),
            from_device_id: "client".into(),
            target_device_id: "host".into(),
            candidate_addrs: vec!["192.0.2.2:52888".parse().unwrap()],
        };
        client.send(&offer).await.unwrap();
        assert_eq!(host.recv().await.unwrap().unwrap().message, offer);
        assert!(matches!(
            fixture
                .signal
                .request_relay_tickets(
                    "owner",
                    SESSION,
                    "host",
                    "client",
                    &RelayEndpointInfo {
                        relay_addr: fixture.origin.clone(),
                        relay_spki_pin_hex: encode_hex(&fixture.pin),
                    }
                )
                .await,
            Err(SignalError::Busy),
        ));
        let answer = SignalMessage::SessionAnswer {
            session_id: SESSION.into(),
            accepted: true,
            reject_reason: None,
            candidate_addrs: vec!["192.0.2.1:52888".parse().unwrap()],
        };
        host.send(&answer).await.unwrap();
        assert_eq!(client.recv().await.unwrap().unwrap().message, answer);
        assert!(matches!(
            host.recv().await.unwrap().unwrap().message,
            SignalMessage::RelayTicketIssued(_)
        ));
        assert!(matches!(
            client.recv().await.unwrap().unwrap().message,
            SignalMessage::RelayTicketIssued(_)
        ));
        let path = SignalMessage::SessionPath {
            session_id: SESSION.into(),
            path: PathCandidates {
                wireguard_public_key: [0x12; 32],
                candidate_addrs: vec!["[2001:db8::1]:52888".parse().unwrap()],
                nat: NatType::OpenInternet,
                mapped: Vec::new(),
            },
        };
        host.send(&path).await.unwrap();
        let client_path = SignalMessage::SessionPath {
            session_id: SESSION.into(),
            path: PathCandidates {
                wireguard_public_key: [0x34; 32],
                candidate_addrs: vec!["[2001:db8::2]:52888".parse().unwrap()],
                nat: NatType::OpenInternet,
                mapped: Vec::new(),
            },
        };
        client.send(&client_path).await.unwrap();
        assert_eq!(client.recv().await.unwrap().unwrap().message, path);
        assert_eq!(host.recv().await.unwrap().unwrap().message, client_path);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn derp_rejects_wrong_spki_and_used_ticket_and_forwards_binary_frames() {
    let fixture = Fixture::start_with_tls(serve_https).await;
    let (host, client) = fixture.tickets().await;
    assert!(
        DerpSocket::connect(
            &fixture.origin,
            RelayTrust::PinnedSpki([0; 32]),
            &host.ticket_id
        )
        .await
        .is_err()
    );
    let (mut host_socket, mut client_socket) = tokio::try_join!(
        DerpSocket::connect(&fixture.origin, fixture.trust(), &host.ticket_id),
        DerpSocket::connect(&fixture.origin, fixture.trust(), &client.ticket_id),
    )
    .unwrap();
    assert!(
        host_socket
            .send(Bytes::from(vec![
                0;
                usize::from(
                    kfr_protocol::signal::PACKET_RELAY_MTU
                ) + 1
            ]))
            .await
            .is_err()
    );
    assert_eq!(
        host_socket.negotiated_key_exchange_group(),
        Some(NamedGroup::X25519MLKEM768)
    );
    assert_eq!(host_socket.session_tag, client_socket.session_tag);
    assert_eq!(host_socket.peer_ip, Some("127.0.0.1".parse().unwrap()));
    assert_eq!(client_socket.peer_ip, host_socket.peer_ip);
    assert!(
        DerpSocket::connect(&fixture.origin, fixture.trust(), &host.ticket_id)
            .await
            .is_err()
    );
    timeout(WAIT, async {
        host_socket
            .send(Bytes::from_static(&[0, 1, 2, 255]))
            .await
            .unwrap();
        assert_eq!(
            client_socket.recv().await.unwrap().unwrap(),
            &[0, 1, 2, 255][..]
        );
        client_socket
            .send(Bytes::from_static(b"return"))
            .await
            .unwrap();
        assert_eq!(host_socket.recv().await.unwrap().unwrap(), &b"return"[..]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn derp_pairing_rejects_tickets_for_a_device_revoked_after_issuance() {
    let fixture = Fixture::start().await;
    let (host, client) = fixture.tickets().await;
    assert!(
        fixture
            .storage
            .revoke_device(Some("owner"), "client")
            .await
            .unwrap()
    );
    let (host_result, client_result) = timeout(WAIT, async {
        tokio::join!(
            DerpSocket::connect(&fixture.origin, fixture.trust(), &host.ticket_id),
            DerpSocket::connect(&fixture.origin, fixture.trust(), &client.ticket_id),
        )
    })
    .await
    .unwrap();
    assert!(host_result.is_err());
    assert!(client_result.is_err());
}

#[tokio::test]
async fn mixed_relay_switches_to_wireguard_and_back_with_one_quic_session() {
    let fixture = Fixture::start().await;
    let (host_ticket, client_ticket) = fixture.tickets().await;
    let (derp, (quic, ready)) = timeout(WAIT, async {
        tokio::join!(
            DerpSocket::connect(&fixture.origin, fixture.trust(), &host_ticket.ticket_id),
            attach_packet_quic(fixture.quic, &client_ticket.ticket_id),
        )
    })
    .await
    .unwrap();
    let derp = derp.unwrap();
    assert_eq!(derp.session_tag, ready.session_tag);
    let host = MagicSock::start(derp, RelayPeerRole::Host);
    let client = MagicSock::start(
        PacketRelay::Quic {
            connection: quic,
            peer_ip: ready.peer_ip,
        },
        RelayPeerRole::Client,
    );
    assert_eq!(host.route(), Route::Derp);
    assert_eq!(client.route(), Route::QuicRelay);
    let server = host
        .endpoint(Some(quinn::ServerConfig::with_crypto(Arc::new(
            QuicServerConfig::try_from(tls(b"example")).unwrap(),
        ))))
        .unwrap();
    let mut endpoint = client.endpoint(None).unwrap();
    endpoint.set_default_client_config(quic_config(b"example"));
    let (server_conn, client_conn) = timeout(WAIT, async {
        tokio::join!(
            async { server.accept().await.unwrap().await.unwrap() },
            async {
                endpoint
                    .connect(client.peer_addr(), "localhost")
                    .unwrap()
                    .await
                    .unwrap()
            },
        )
    })
    .await
    .unwrap();
    let (mut send, mut recv) = timeout(WAIT, async {
        let mut send = client_conn.open_uni().await.unwrap();
        send.write_all(b"via relay").await.unwrap();
        let mut recv = server_conn.accept_uni().await.unwrap();
        let mut first = [0; b"via relay".len()];
        recv.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"via relay");
        (send, recv)
    })
    .await
    .unwrap();

    let a = LocalPath::bind("[::1]:0".parse().unwrap()).unwrap();
    let b = LocalPath::bind("[::1]:0".parse().unwrap()).unwrap();
    let a_address = a.candidates[0];
    let b_address = b.candidates[0];
    let proxy = UdpSocket::bind("[::1]:0").await.unwrap();
    let target = proxy.local_addr().unwrap();
    let mut proxy_worker = JoinSet::new();
    proxy_worker.spawn(async move {
        let mut buffer = [0; 1_600];
        loop {
            let (len, source) = proxy.recv_from(&mut buffer).await.unwrap();
            let dest = if source == a_address {
                b_address
            } else {
                a_address
            };
            proxy.send_to(&buffer[..len], dest).await.unwrap();
        }
    });
    let mut host_path = a.offer();
    host_path.candidate_addrs = vec![target];
    let mut client_path = b.offer();
    client_path.candidate_addrs = vec![target];
    let mut host_signal = SignalSocket::connect(
        &fixture.origin,
        fixture.trust(),
        "host",
        &fixture.host.token,
    )
    .await
    .unwrap();
    let mut client_signal = SignalSocket::connect(
        &fixture.origin,
        fixture.trust(),
        "client",
        &fixture.client.token,
    )
    .await
    .unwrap();
    host_signal
        .send(&SignalMessage::SessionPath {
            session_id: SESSION.into(),
            path: host_path,
        })
        .await
        .unwrap();
    client_signal
        .send(&SignalMessage::SessionPath {
            session_id: SESSION.into(),
            path: client_path,
        })
        .await
        .unwrap();
    let (host_event, client_event) = timeout(WAIT, async {
        tokio::try_join!(host_signal.recv(), client_signal.recv())
    })
    .await
    .unwrap()
    .unwrap();
    let SignalMessage::SessionPath {
        path: remote_host, ..
    } = host_event.unwrap().message
    else {
        panic!("missing peer path")
    };
    let SignalMessage::SessionPath {
        path: remote_client,
        ..
    } = client_event.unwrap().message
    else {
        panic!("missing peer path")
    };
    host.upgrade(a, remote_host, Some([0x44; 32])).unwrap();
    client.upgrade(b, remote_client, Some([0x44; 32])).unwrap();
    wait_for_routes(&host, &client, [Route::Lan, Route::Lan]).await;
    exchange(&mut send, &mut recv, b"wireguard").await;
    proxy_worker.shutdown().await;
    wait_for_routes(&host, &client, [Route::Derp, Route::QuicRelay]).await;
    exchange(&mut send, &mut recv, b"relay restored").await;
    send.finish().unwrap();
    assert!(
        timeout(WAIT, recv.read_to_end(0))
            .await
            .unwrap()
            .unwrap()
            .is_empty()
    );
}

fn quic_config(alpn: &[u8]) -> quinn::ClientConfig {
    let mut tls = rustls::ClientConfig::builder()
        .with_root_certificates(roots())
        .with_no_client_auth();
    tls.alpn_protocols = vec![alpn.to_vec()];
    quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap()))
}

async fn attach_packet_quic(address: SocketAddr, ticket: &str) -> (Connection, RelayReady) {
    let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    endpoint.set_default_client_config(quic_config(PACKET_RELAY_ALPN));
    let connection = endpoint
        .connect(address, "localhost")
        .unwrap()
        .await
        .unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    send.write_all(ticket.as_bytes()).await.unwrap();
    send.finish().unwrap();
    let ready = serde_json::from_slice(&recv.read_to_end(128).await.unwrap()).unwrap();
    (connection, ready)
}

async fn exchange(send: &mut quinn::SendStream, recv: &mut quinn::RecvStream, expected: &[u8]) {
    timeout(WAIT, async {
        send.write_all(expected).await.unwrap();
        let mut data = vec![0; expected.len()];
        recv.read_exact(&mut data).await.unwrap();
        assert_eq!(data, expected);
    })
    .await
    .unwrap();
}

async fn wait_for_routes(host: &MagicSock, client: &MagicSock, expected: [Route; 2]) {
    assert!(
        timeout(WAIT, async {
            while [host.route(), client.route()] != expected {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .is_ok(),
        "expected {expected:?}, got {:?}",
        [host.route(), client.route()]
    );
}
