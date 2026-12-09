use std::{
    ffi::{CStr, CString, c_char, c_void},
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use kfr_protocol::{
    auth::{DevicePlatform, DeviceRecord, User, UserRole},
    extensions::{
        media::{HostMediaCapabilities, SessionPermissions},
        sidecar::PortForwardRule,
    },
    signal::{PACKET_RELAY_ALPN, PathCandidates, RelayTicket, SignalEvent, SignalMessage},
};
use kfr_server::{
    api, relay,
    signal::{PresenceToken, RelayTickets, SignalService, challenge_envelope},
    storage::{ServerStorage, SqliteStorage},
};
use tokio::{
    runtime::Runtime,
    task::JoinSet,
    time::{sleep, timeout},
};

use crate::{
    c_api::kfr_core_string_free,
    extensions::{
        magicsock::LocalPath,
        websocket::{SignalSession, SignalSocket, SignalState},
    },
    store::{KfrStateStore, PersistentIdentity, encode_hex, spki_sha256},
};

use super::{
    c_api::KfrCoreStoreHandle,
    host::KfrCoreHostHandle,
    media::{
        KfrMediaClientHandle, SendCtx, kfr_core_host_attach_relay,
        kfr_core_media_client_connect_relay, kfr_core_media_client_disconnect,
        kfr_core_media_client_punch_json, kfr_core_media_client_route_tag,
        kfr_core_prepare_relay_identity, relay::RelayTrust,
    },
    sidecar::{
        RemotePortForwardClient, RemotePtyClient, sidecar_download_file, sidecar_list_dir,
        sidecar_list_roots, sidecar_upload_file,
    },
};

const WAIT: Duration = Duration::from_secs(10);
const SESSION: &str = "wan-media-e2e";
const UNREACHABLE: &str = "0.0.0.0:1";

#[test]
fn kfrs_signaling_packet_relays_and_sidecar_share_the_live_media_session() {
    let root = TestDirectory::new();
    let host_store = Arc::new(KfrStateStore::open(Some(&root.0.join("host"))).unwrap());
    let mut client_store = KfrCoreStoreHandle {
        inner: Arc::new(KfrStateStore::open(Some(&root.0.join("client"))).unwrap()),
    };
    let rt = Runtime::new().unwrap();
    let fixture = rt.block_on(Server::start(
        &host_store.identity(),
        &client_store.inner.identity(),
    ));
    let (host_ticket, client_ticket) = rt.block_on(fixture.exchange_paths_and_tickets());

    let host = KfrCoreHostHandle::start(
        host_store.clone(),
        "127.0.0.1:0".parse().unwrap(),
        "wan-host".into(),
        DevicePlatform::Macos,
        "123456",
        1280,
        720,
        60,
        HostMediaCapabilities::from_mask(1, 60, 5),
        SessionPermissions::ALL,
        None,
        None,
        SendCtx(null_mut()),
    )
    .unwrap();
    assert_eq!(
        host.authorize_relay_session(
            SESSION,
            "client",
            &client_store.inner.info().ed25519_pub_hex
        ),
        0
    );
    let session = CString::new(SESSION).unwrap();
    let host_public = CString::new(host_store.info().ed25519_pub_hex).unwrap();
    assert_eq!(
        unsafe {
            kfr_core_prepare_relay_identity(
                &mut client_store,
                session.as_ptr(),
                host_public.as_ptr(),
            )
        },
        0
    );
    let server_pin = CString::new(encode_hex(&fixture.pin)).unwrap();
    let relay = CString::new(fixture.stun.to_string()).unwrap();
    // UDP 收不到 QUIC 回包，客户端必须在 :8443 和另一端的 QUIC Packet Relay 配对。
    let blackhole = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let blocked = CString::new(blackhole.local_addr().unwrap().to_string()).unwrap();
    let host_ticket = CString::new(host_ticket.ticket_id).unwrap();
    let client_ticket = CString::new(client_ticket.ticket_id).unwrap();
    let (state_tx, states) = mpsc::channel();
    let (frame_tx, frames) = mpsc::channel();
    let mut events = ClientEvents {
        states: state_tx,
        frames: frame_tx,
    };
    let connect_started = Instant::now();
    let client = std::thread::scope(|scope| {
        let attach = scope.spawn(|| unsafe {
            kfr_core_host_attach_relay(
                (&host as *const KfrCoreHostHandle).cast_mut(),
                relay.as_ptr(),
                host_ticket.as_ptr(),
                server_pin.as_ptr(),
            )
        });
        let client = MediaClient(unsafe {
            kfr_core_media_client_connect_relay(
                blocked.as_ptr(),
                client_ticket.as_ptr(),
                server_pin.as_ptr(),
                session.as_ptr(),
                1280,
                720,
                60,
                4000,
                1,
                1,
                Some(on_frame),
                Some(on_state),
                (&mut events as *mut ClientEvents).cast(),
            )
        });
        assert!(!client.0.is_null());
        assert_eq!(attach.join().unwrap(), 0);
        assert_eq!(states.recv_timeout(WAIT).unwrap().0, 1);
        assert_eq!(
            states.recv_timeout(WAIT).unwrap(),
            (2, "media_session_ready".into())
        );
        client
    });
    assert_eq!(client.route(), "DERP-Relay-PQ");
    let host_pin = host_store.info().spki_sha256_hex;
    deliver_frame(&host, &frames, 1);
    eprintln!(
        "mixed QUIC/DERP first frame in {} ms",
        connect_started.elapsed().as_millis()
    );
    assert!(
        !sidecar_list_roots(UNREACHABLE, &host_pin, SESSION)
            .unwrap()
            .is_empty()
    );
    let (forward, mut tcp, mut remote) = open_forwarded_connection(&host_pin);
    forward_round_trip(&mut tcp, &mut remote, b"via relay");

    let deadline = Instant::now() + WAIT;
    while client.route().ends_with("Relay-PQ") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let punch = read_string(unsafe { kfr_core_media_client_punch_json(client.0) });
    let diagnostics: serde_json::Value = serde_json::from_str(&punch).unwrap();
    assert_eq!(client.route(), "LAN", "{diagnostics}");
    assert_eq!(diagnostics["punch"]["status"], "connected");
    assert!(
        diagnostics["punch"]["local_candidate_count"]
            .as_u64()
            .unwrap()
            > 0
    );
    deliver_frame(&host, &frames, 2);
    forward_round_trip(&mut tcp, &mut remote, b"via tunnel");
    forward.stop();
    assert!(states.try_recv().is_err());
    verify_sidecars(&root.0, &host_pin);
    host.set_permissions(SessionPermissions::VIEW);
    let denied = sidecar_list_roots(UNREACHABLE, &host_pin, SESSION).unwrap_err();
    assert!(denied.to_string().contains("permission_denied"));
    drop(client);
    host.stop();
}

fn verify_sidecars(root: &Path, pin: &str) {
    let source = root.join("source.bin");
    let target = root.join("target.bin");
    let downloaded = root.join("downloaded.bin");
    let bytes = [0, 10, 255, 0, 128].repeat(64_000);
    std::fs::write(&source, &bytes).unwrap();
    let path = target.to_str().unwrap();
    assert_eq!(
        sidecar_upload_file(UNREACHABLE, pin, SESSION, &source, path).unwrap(),
        bytes.len() as u64
    );
    let entries =
        sidecar_list_dir(UNREACHABLE, pin, SESSION, root.to_str().unwrap(), false).unwrap();
    assert!(entries.iter().any(|entry| entry.name == "target.bin"));
    assert_eq!(
        sidecar_download_file(UNREACHABLE, pin, SESSION, path, &downloaded).unwrap(),
        bytes.len() as u64
    );
    assert_eq!(std::fs::read(downloaded).unwrap(), bytes);

    let pty = RemotePtyClient::open(UNREACHABLE, pin, SESSION, 80, 24).unwrap();
    #[cfg(unix)]
    pty.write(b"printf '%s%s\\n' KFR_WAN_ PTY_OK\r\nexit\r\n")
        .unwrap();
    #[cfg(windows)]
    pty.write(b"set KFR_PTY=PTY_OK\r\necho KFR_WAN_%KFR_PTY%\r\nexit\r\n")
        .unwrap();
    let mut output = Vec::new();
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        let (chunk, exited, _) = pty.poll_output(50);
        output.extend(chunk);
        if exited {
            break;
        }
    }
    pty.close();
    assert!(
        String::from_utf8_lossy(&output).contains("KFR_WAN_PTY_OK"),
        "{output:?}"
    );
}

fn open_forwarded_connection(pin: &str) -> (RemotePortForwardClient, TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let remote_port = listener.local_addr().unwrap().port();
    let local = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let forward = RemotePortForwardClient::start(
        UNREACHABLE,
        pin,
        SESSION,
        PortForwardRule {
            id: "wan-echo".into(),
            local_bind: local.to_string(),
            remote_host: "127.0.0.1".into(),
            remote_port,
        },
    )
    .unwrap();
    let tcp = TcpStream::connect_timeout(&local, WAIT).unwrap();
    tcp.set_read_timeout(Some(WAIT)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + WAIT;
    let remote = loop {
        match listener.accept() {
            Ok((remote, _)) => break remote,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("port forward failed: {error}"),
        }
    };
    remote.set_nonblocking(false).unwrap();
    remote.set_read_timeout(Some(WAIT)).unwrap();
    (forward, tcp, remote)
}

fn forward_round_trip(tcp: &mut TcpStream, remote: &mut TcpStream, expected: &[u8]) {
    tcp.write_all(expected).unwrap();
    let mut payload = vec![0; expected.len()];
    remote.read_exact(&mut payload).unwrap();
    assert_eq!(payload, expected);
    remote.write_all(&payload).unwrap();
    tcp.read_exact(&mut payload).unwrap();
    assert_eq!(payload, expected);
}

struct Server {
    stun: SocketAddr,
    plain_origin: String,
    tls_origin: String,
    pin: [u8; 32],
    host_presence: PresenceToken,
    client_presence: PresenceToken,
    _tasks: JoinSet<()>,
}

impl Server {
    async fn start(host: &PersistentIdentity, client: &PersistentIdentity) -> Self {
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
        let service = SignalService::new(storage.clone(), tickets.clone());
        let host_presence = presence(&storage, &service, "host", host).await;
        let client_presence = presence(&storage, &service, "client", client).await;
        let router = api::router(storage.clone(), service, Some("TEST_TOKEN".into()));

        let certificate = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let cert = certificate.cert.der().clone();
        let pin = spki_sha256(&cert).unwrap();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(certificate.key_pair.serialize_der())
            .into();
        let mut tls_config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
        let mut quic_tls = tls_config.clone();
        quic_tls.alpn_protocols = vec![PACKET_RELAY_ALPN.to_vec()];
        let endpoint = relay::bind(
            "127.0.0.1:4433".parse().unwrap(),
            quinn::ServerConfig::with_crypto(Arc::new(
                quinn::crypto::rustls::QuicServerConfig::try_from(quic_tls).unwrap(),
            )),
        )
        .unwrap();
        let stun = endpoint.local_addr().unwrap();
        let plain = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let plain_origin = format!("ws://{}", plain.local_addr().unwrap());
        let tls = tokio::net::TcpListener::bind("127.0.0.1:8443")
            .await
            .unwrap();
        let tls_origin = format!("wss://{}", tls.local_addr().unwrap());
        tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            relay::serve_endpoint(endpoint, tickets, Some(storage))
                .await
                .unwrap()
        });
        let plain_router = router.clone();
        tasks.spawn(async move { axum::serve(plain, plain_router).await.unwrap() });
        tasks.spawn(async move {
            relay::derp::serve_tls(tls, Arc::new(tls_config), router)
                .await
                .unwrap()
        });
        Self {
            stun,
            plain_origin,
            tls_origin,
            pin,
            host_presence,
            client_presence,
            _tasks: tasks,
        }
    }

    async fn exchange_paths_and_tickets(&self) -> (RelayTicket, RelayTicket) {
        let mut host = SignalSession::start(
            self.tls_origin.clone(),
            Some(RelayTrust::PinnedSpki(self.pin)),
            "host".into(),
            self.host_presence.token.clone(),
        )
        .unwrap();
        let mut client = SignalSession::start(
            self.plain_origin.clone(),
            None,
            "client".into(),
            self.client_presence.token.clone(),
        )
        .unwrap();
        assert!(
            SignalSocket::connect(
                &self.tls_origin,
                RelayTrust::PinnedSpki([0; 32]),
                "host",
                &self.host_presence.token,
            )
            .await
            .is_err()
        );
        wait_for_signal(&host, SignalState::Connected).await;
        wait_for_signal(&client, SignalState::Connected).await;

        // 真实服务端拒绝未关联的应答并结束连接。客户端应使用同一凭据自动重连。
        client
            .try_send(&SignalMessage::SessionAnswer {
                session_id: "unknown-session".into(),
                accepted: false,
                candidate_addrs: vec![],
                reject_reason: None,
            })
            .unwrap();
        wait_for_signal(&client, SignalState::Reconnecting).await;
        wait_for_signal(&client, SignalState::Connected).await;

        let (host_path, client_path) = tokio::join!(
            LocalPath::discover(std::slice::from_ref(&self.stun)),
            LocalPath::discover(std::slice::from_ref(&self.stun)),
        );
        let host_path = host_path.unwrap().offer();
        let client_path = client_path.unwrap().offer();
        for path in [&host_path, &client_path] {
            let mapped = path
                .mapped
                .first()
                .expect("embedded :4433 STUN did not respond");
            assert!(mapped.ip().to_canonical().is_loopback() && mapped.port() != 0);
            assert!(path.candidate_addrs.contains(mapped));
        }
        let offer = SignalMessage::SessionOffer {
            session_id: SESSION.into(),
            from_user_id: "owner".into(),
            from_device_id: "client".into(),
            target_device_id: "host".into(),
            candidate_addrs: client_path.candidate_addrs.clone(),
        };
        client.try_send(&offer).unwrap();
        assert_eq!(next_signal(&mut host).await.message, offer);
        let answer = SignalMessage::SessionAnswer {
            session_id: SESSION.into(),
            accepted: true,
            candidate_addrs: host_path.candidate_addrs.clone(),
            reject_reason: None,
        };
        host.try_send(&answer).unwrap();
        assert_eq!(next_signal(&mut client).await.message, answer);
        let host_ticket = take_ticket(next_signal(&mut host).await);
        let client_ticket = take_ticket(next_signal(&mut client).await);

        let path_msg = |path: PathCandidates| SignalMessage::SessionPath {
            session_id: SESSION.into(),
            path,
        };
        let host_message = path_msg(host_path);
        let client_message = path_msg(client_path);
        host.try_send(&host_message).unwrap();
        client.try_send(&client_message).unwrap();
        assert_eq!(next_signal(&mut host).await.message, client_message);
        assert_eq!(next_signal(&mut client).await.message, host_message);
        (host_ticket, client_ticket)
    }
}

async fn presence(
    storage: &SqliteStorage,
    signal: &SignalService,
    id: &str,
    identity: &PersistentIdentity,
) -> PresenceToken {
    let public = &identity.ed25519_pub_hex;
    storage
        .register_device(&DeviceRecord {
            id: id.into(),
            tenant_id: "default".into(),
            owner_user_id: "owner".into(),
            display_name: id.into(),
            platform: DevicePlatform::Macos,
            public_key_ed25519: public.clone(),
            last_observed_addr: None,
            last_seen_unix: 0,
            created_at_unix: 1,
        })
        .await
        .unwrap();
    let challenge = signal.request_challenge(id, public).await.unwrap();
    let signature = identity
        .ed25519_keypair
        .sign(&challenge_envelope(&challenge, &[]));
    signal
        .verify_challenge(
            id,
            &challenge.nonce_hex,
            &encode_hex(signature.as_ref()),
            vec![],
        )
        .await
        .unwrap()
}

async fn wait_for_signal(session: &SignalSession, expected: SignalState) {
    timeout(WAIT, async {
        while session.state() != expected {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected {expected:?}, got {:?}", session.state()));
}

async fn next_signal(session: &mut SignalSession) -> SignalEvent {
    timeout(WAIT, session.recv()).await.unwrap().unwrap()
}

fn take_ticket(event: SignalEvent) -> RelayTicket {
    let SignalMessage::RelayTicketIssued(ticket) = event.message else {
        panic!("missing relay ticket")
    };
    ticket
}

struct ClientEvents {
    states: mpsc::Sender<(u8, String)>,
    frames: mpsc::Sender<(u64, Vec<u8>)>,
}

extern "C" fn on_state(context: *mut c_void, state: u8, detail: *const c_char) {
    let events = unsafe { &*context.cast::<ClientEvents>() };
    let detail = unsafe { CStr::from_ptr(detail) }
        .to_string_lossy()
        .into_owned();
    let _ = events.states.send((state, detail));
}

extern "C" fn on_frame(
    context: *mut c_void,
    id: u64,
    _: u64,
    _: u8,
    _: u8,
    _: u16,
    _: u16,
    data: *const u8,
    len: u32,
) {
    let events = unsafe { &*context.cast::<ClientEvents>() };
    let bytes = unsafe { std::slice::from_raw_parts(data, len as usize) };
    let _ = events.frames.send((id, bytes.to_vec()));
}

fn deliver_frame(host: &KfrCoreHostHandle, frames: &mpsc::Receiver<(u64, Vec<u8>)>, id: u64) {
    let sample = [0, 0, 0, 1, 0x67, 0x42];
    let deadline = Instant::now() + WAIT;
    while host.send_frame(id, id * 1000, 1, 1, 1280, 720, &sample) != 0 {
        assert!(
            Instant::now() < deadline,
            "host never became ready to send frames"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(frames.recv_timeout(WAIT).unwrap(), (id, sample.to_vec()));
}

struct MediaClient(*mut KfrMediaClientHandle);

impl MediaClient {
    fn route(&self) -> String {
        read_string(unsafe { kfr_core_media_client_route_tag(self.0) })
    }
}

impl Drop for MediaClient {
    fn drop(&mut self) {
        unsafe { kfr_core_media_client_disconnect(self.0) }
    }
}

fn read_string(ptr: *mut c_char) -> String {
    assert!(!ptr.is_null());
    let value = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
    unsafe { kfr_core_string_free(ptr) };
    value
}

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Self(std::env::temp_dir().join(format!("kfr-wan-test-{}-{nonce}", std::process::id())))
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("WAN test directory cleanup failed: {error}");
        }
    }
}
