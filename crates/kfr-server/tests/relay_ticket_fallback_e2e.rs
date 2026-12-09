use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::PathBuf,
    ptr::null_mut,
    sync::{Arc, mpsc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header::AUTHORIZATION},
};
use kfr_core::{
    c_api::kfr_core_string_free,
    store::{StoreInfoDto, encode_hex, spki_sha256},
    unified::{
        c_api::{
            KfrCoreStoreHandle, kfr_core_host_authorize_relay_session,
            kfr_core_host_send_frame_timed, kfr_core_host_start, kfr_core_host_stop,
            kfr_core_host_timing_json, kfr_core_store_close, kfr_core_store_info_json,
            kfr_core_store_open, kfr_core_store_sign_signal_challenge_hex,
        },
        host::KfrCoreHostHandle,
        media::{
            KfrMediaClientHandle, kfr_core_host_attach_relay,
            kfr_core_media_client_connect_relay, kfr_core_media_client_disconnect,
            kfr_core_media_client_report_present, kfr_core_media_client_send_input,
            kfr_core_media_client_route_tag, kfr_core_media_client_timing_json, kfr_core_media_timing_now_us,
            kfr_core_prepare_relay_identity,
        },
    },
};
use kfr_protocol::{
    extensions::media::{FRAME_FLAG_ENCRYPTED, MEDIA_ALPN, SessionPermissions},
    extensions::stun,
    signal::SignalMessage,
};
use kfr_server::{
    api::{self, AuthPolicy},
    relay,
    signal::{
        PresenceToken, RelayEndpointInfo, RelayTicketPairResponse, RelayTickets, SignalEvent,
        SignalService,
    },
    storage::{ServerStorage, SqliteStorage},
};
use quinn::{ServerConfig, crypto::rustls::QuicServerConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::{Value, json};
use tower::ServiceExt;

const WAIT: Duration = Duration::from_secs(10);

struct Store {
    handle: *mut KfrCoreStoreHandle,
    info: StoreInfoDto,
    dir: PathBuf,
}

impl Store {
    fn open(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kfr-relay-fallback-{label}-{}-{seq}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let path = CString::new(dir.to_str().unwrap()).unwrap();
        let handle = unsafe { kfr_core_store_open(path.as_ptr()) };
        assert!(!handle.is_null(), "kfr_core_store_open failed for {}", dir.display());
        let info_str = owned_string(unsafe { kfr_core_store_info_json(handle) });
        let info: StoreInfoDto = serde_json::from_str(&info_str).unwrap();
        Self { handle, info, dir }
    }

    fn sign_challenge(&self, device_id: &str, nonce: &str, expires: i64) -> String {
        let d = CString::new(device_id).unwrap();
        let n = CString::new(nonce).unwrap();
        let cands = CString::new("[]").unwrap();
        owned_string(unsafe {
            kfr_core_store_sign_signal_challenge_hex(
                self.handle,
                d.as_ptr(),
                n.as_ptr(),
                expires,
                cands.as_ptr(),
            )
        })
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        unsafe { kfr_core_store_close(self.handle) };
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn owned_string(ptr: *mut c_char) -> String {
    assert!(!ptr.is_null());
    let value = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    unsafe { kfr_core_string_free(ptr) };
    value
}

#[derive(Debug, PartialEq, Eq)]
enum HostEvent {
    Session(u8),
    Input(u8, i32, i32),
}

extern "C" fn on_input(ctx: *mut c_void, kind: u8, a: i32, b: i32, _: i32, _: i32) {
    let tx = unsafe { &*ctx.cast::<mpsc::Sender<HostEvent>>() };
    let _ = tx.send(HostEvent::Input(kind, a, b));
}

extern "C" fn on_session(ctx: *mut c_void, state: u8, _: u8, _: u32, _: u32, _: u16, _: u32) {
    let tx = unsafe { &*ctx.cast::<mpsc::Sender<HostEvent>>() };
    let _ = tx.send(HostEvent::Session(state));
}

struct Host {
    handle: *mut KfrCoreHostHandle,
    _ctx: Box<mpsc::Sender<HostEvent>>,
}

// SAFETY: 测试在工作线程结束后释放 Host，回调上下文在生命周期内有效。
unsafe impl Sync for Host {}

impl Host {
    fn start(store: &Store) -> (Self, mpsc::Receiver<HostEvent>) {
        let (tx, rx) = mpsc::channel();
        let ctx = Box::new(tx);
        let mut err = null_mut();
        let handle = unsafe {
            kfr_core_host_start(
                store.handle,
                c"127.0.0.1:0".as_ptr(),
                c"relay-only-host".as_ptr(),
                1,
                c"135790".as_ptr(),
                1280,
                720,
                60,
                1,
                SessionPermissions::ALL.0,
                5,
                Some(on_input),
                Some(on_session),
                (&*ctx as *const mpsc::Sender<HostEvent>).cast_mut().cast(),
                &mut err,
            )
        };
        if !err.is_null() {
            panic!("host start: {}", owned_string(err));
        }
        assert!(!handle.is_null());
        (Self { handle, _ctx: ctx }, rx)
    }

    fn attach(&self, addr: &CStr, ticket: &CStr, pin: &CStr) -> i32 {
        unsafe { kfr_core_host_attach_relay(self.handle, addr.as_ptr(), ticket.as_ptr(), pin.as_ptr()) }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe { kfr_core_host_stop(self.handle) };
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ClientEvent {
    State(u8, String),
    Frame(u64, u8, Vec<u8>),
}

extern "C" fn on_frame(
    ctx: *mut c_void,
    id: u64,
    _: u64,
    _: u8,
    flags: u8,
    _: u16,
    _: u16,
    payload: *const u8,
    len: u32,
) {
    let tx = unsafe { &*ctx.cast::<mpsc::Sender<ClientEvent>>() };
    let bytes = unsafe { std::slice::from_raw_parts(payload, len as usize) };
    let _ = tx.send(ClientEvent::Frame(id, flags, bytes.to_vec()));
}

extern "C" fn on_state(ctx: *mut c_void, state: u8, detail: *const c_char) {
    let tx = unsafe { &*ctx.cast::<mpsc::Sender<ClientEvent>>() };
    let code = unsafe { CStr::from_ptr(detail) }
        .to_string_lossy()
        .into_owned();
    let _ = tx.send(ClientEvent::State(state, code));
}

struct Client {
    handle: *mut KfrMediaClientHandle,
    _ctx: Box<mpsc::Sender<ClientEvent>>,
}

// SAFETY: 客户端句柄独占所有权，回调上下文随结构体存活。
unsafe impl Send for Client {}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe { kfr_core_media_client_disconnect(self.handle) };
    }
}

async fn post_json(router: &Router, path: &str, body: Value, bearer: Option<&str>) -> (StatusCode, Value) {
    let mut req = Request::post(path).header("content-type", "application/json");
    if let Some(tok) = bearer {
        req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
    }
    let resp = router
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[test]
fn relay_ticket_endpoint_notifies_host_and_streams_without_direct_connection() {
    stream_relay_media(false);
}

#[test]
fn relay_ticket_streams_media_over_pinned_websocket_without_udp() {
    stream_relay_media(true);
}

fn stream_relay_media(websocket: bool) {
    let cert = CertificateDer::from_pem_slice(include_bytes!("fixtures/localhost-test-cert.pem"))
        .unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("fixtures/localhost-test-key.pem"))
        .unwrap();
    let relay_pin_hex = encode_hex(&spki_sha256(&cert).unwrap());
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)
    .unwrap();
    let mut websocket_tls = tls.clone();
    websocket_tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
    let server_cfg =
        ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).unwrap()));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let endpoint = {
        let _guard = rt.enter();
        relay::bind("127.0.0.1:0".parse().unwrap(), server_cfg).unwrap()
    };
    let tickets = RelayTickets::new(true);

    let (router, relay_worker, websocket_worker) = rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = endpoint.local_addr().unwrap();
        let relay_addr_str = if websocket {
            format!("wss://{}", listener.local_addr().unwrap())
        } else {
            relay_addr.to_string()
        };
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let id = [0x19; 12];
        udp.send_to(&stun::binding_request(id).unwrap(), relay_addr).await.unwrap();
        let mut data = [0; stun::MAX_BINDING_BYTES];
        let (len, source) = tokio::time::timeout(WAIT, udp.recv_from(&mut data)).await.unwrap().unwrap();
        assert_eq!(source, relay_addr);
        assert_eq!(stun::mapped_address(&data[..len], id), Some(udp.local_addr().unwrap()));
        let storage = Arc::new(SqliteStorage::connect("sqlite::memory:").await.unwrap());
        storage.ensure_default_tenant().await.unwrap();
        let storage_dyn: Arc<dyn ServerStorage> = storage;
        let signal = SignalService::new(storage_dyn.clone(), tickets.clone());
        let router = api::router_with_relay(
            storage_dyn.clone(),
            signal,
            Some("operator-token".into()),
            AuthPolicy {
                allow_public_register: true,
                invite_code: None,
            },
            RelayEndpointInfo {
                relay_addr: relay_addr_str.clone(),
                relay_spki_pin_hex: relay_pin_hex.clone(),
            },
        );
        let worker = tokio::spawn(relay::serve_endpoint(
            endpoint.clone(),
            tickets.clone(),
            Some(storage_dyn),
        ));
        let websocket_worker = tokio::spawn(relay::derp::serve_tls(listener, Arc::new(websocket_tls), router.clone()));
        (router, worker, websocket_worker)
    });

    let host_store = Store::open("host");
    let client_store = Store::open("client");
    let (host, host_events) = Host::start(&host_store);

    let (access_token, granted, host_signal_event) = rt.block_on(async {
        let (st, reg) = post_json(
            &router,
            "/api/v1/auth/register",
            json!({"username": "relay_user", "password": "strongpassword123"}),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let access_token = reg["access_token"].as_str().unwrap().to_owned();

        // 注册宿主与主控两台设备
        for (dev_id, name, pub_hex) in [
            ("dev-host", "Host", host_store.info.ed25519_pub_hex.as_str()),
            (
                "dev-client",
                "Client",
                client_store.info.ed25519_pub_hex.as_str(),
            ),
        ] {
            let (st, _) = post_json(
                &router,
                "/api/v1/me/devices/register",
                json!({
                    "id": dev_id,
                    "display_name": name,
                    "platform": "macos",
                    "public_key_ed25519": pub_hex
                }),
                Some(&access_token),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED);
        }

        // 宿主离线时取票必须立刻报 404，不能签发悬空票据
        let (st, _) = post_json(
            &router,
            "/api/v1/relay/tickets",
            json!({
                "session_id": "sess-offline",
                "host_device_id": "dev-host",
                "client_device_id": "dev-client"
            }),
            Some(&access_token),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // 宿主完成信令挑战上线
        let (st, ch_val) = post_json(
            &router,
            "/api/v1/signal/challenge",
            json!({
                "type": "request_challenge",
                "device_id": "dev-host",
                "public_key_ed25519": host_store.info.ed25519_pub_hex
            }),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let SignalMessage::ChallengeIssued(challenge) = serde_json::from_value(ch_val).unwrap()
        else {
            panic!("expected ChallengeIssued");
        };
        let sig_hex =
            host_store.sign_challenge("dev-host", &challenge.nonce_hex, challenge.expires_at_unix);
        let (st, pres_val) = post_json(
            &router,
            "/api/v1/signal/verify",
            json!({
                "type": "verify_challenge",
                "device_id": "dev-host",
                "nonce_hex": challenge.nonce_hex,
                "signature_ed25519_hex": sig_hex,
                "lan_candidates": []
            }),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let host_presence: PresenceToken = serde_json::from_value(pres_val).unwrap();

        // 主控端不走直连，直接向服务端取票
        let (st, ticket_val) = post_json(
            &router,
            "/api/v1/relay/tickets",
            json!({
                "session_id": if websocket { "sess-derp-only" } else { "sess-quic-only" },
                "host_device_id": "dev-host",
                "client_device_id": "dev-client"
            }),
            Some(&access_token),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let granted: RelayTicketPairResponse = serde_json::from_value(ticket_val).unwrap();

        // 宿主轮询信令队列，收到配对的中转票据与主控端 Ed25519 公钥
        let (st, ev_val) = post_json(
            &router,
            "/api/v1/signal/events",
            json!({"device_id": "dev-host"}),
            Some(&host_presence.token),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let events: Vec<SignalEvent> = serde_json::from_value(ev_val).unwrap();
        assert_eq!(events.len(), 1);
        (access_token, granted, events.into_iter().next().unwrap())
    });
    assert!(!access_token.is_empty());

    let SignalMessage::RelayTicketIssued(host_ticket) = host_signal_event.message else {
        panic!("expected RelayTicketIssued for host");
    };
    let client_pub = host_signal_event.peer_public_key_ed25519.unwrap();
    let host_relay_addr = CString::new(host_signal_event.relay_addr.unwrap()).unwrap();
    let host_relay_pin = CString::new(host_signal_event.relay_spki_pin_hex.unwrap()).unwrap();
    let host_ticket_c = CString::new(host_ticket.ticket_id).unwrap();
    let sid_c = CString::new(granted.session_id.clone()).unwrap();
    let cid_c = CString::new("dev-client").unwrap();
    let client_pub_c = CString::new(client_pub).unwrap();

    // 宿主授权该中转会话，主控端预登记目标宿主公钥（全程无直连握手）
    assert_eq!(
        unsafe {
            kfr_core_host_authorize_relay_session(
                host.handle,
                sid_c.as_ptr(),
                cid_c.as_ptr(),
                client_pub_c.as_ptr(),
            )
        },
        0
    );
    let host_pub_c = CString::new(granted.host_public_key_ed25519).unwrap();
    assert_eq!(
        unsafe {
            kfr_core_prepare_relay_identity(client_store.handle, sid_c.as_ptr(), host_pub_c.as_ptr())
        },
        0
    );

    let client_relay_addr = CString::new(granted.relay_addr).unwrap();
    let client_relay_pin = CString::new(granted.relay_spki_pin_hex).unwrap();
    let client_ticket_c = CString::new(granted.client_ticket.ticket_id).unwrap();

    // 双端并发接入 Relay
    let (client, client_events) = std::thread::scope(|scope| {
        let host_ref = &host;
        let host_attach =
            scope.spawn(|| host_ref.attach(&host_relay_addr, &host_ticket_c, &host_relay_pin));
        let client_connect = scope.spawn(|| {
            let (tx, rx) = mpsc::channel();
            let ctx = Box::new(tx);
            let handle = unsafe {
                kfr_core_media_client_connect_relay(
                    client_relay_addr.as_ptr(),
                    client_ticket_c.as_ptr(),
                    client_relay_pin.as_ptr(),
                    sid_c.as_ptr(),
                    1280,
                    720,
                    60,
                    8_000,
                    1,
                    0,
                    Some(on_frame),
                    Some(on_state),
                    (&*ctx as *const mpsc::Sender<ClientEvent>).cast_mut().cast(),
                )
            };
            assert!(!handle.is_null());
            (Client { handle, _ctx: ctx }, rx)
        });
        let client = client_connect.join().unwrap();
        assert_eq!(host_attach.join().unwrap(), 0);
        client
    });

    assert_eq!(
        client_events.recv_timeout(WAIT).unwrap(),
        ClientEvent::State(1, "media_session_connecting".into())
    );
    assert_eq!(
        client_events.recv_timeout(WAIT).unwrap(),
        ClientEvent::State(2, "media_session_ready".into())
    );
    assert_eq!(
        host_events.recv_timeout(WAIT).unwrap(),
        HostEvent::Session(1)
    );
    if websocket {
        assert_eq!(owned_string(unsafe { kfr_core_media_client_route_tag(client.handle) }), "DERP-Relay-PQ");
    }

    // 验证带时间戳视频帧通过 Relay + 内层 E2EE 完整送达，并回报客户端呈现时间戳
    let cap_start = kfr_core_media_timing_now_us();
    let cap_done = kfr_core_media_timing_now_us();
    let enc_start = kfr_core_media_timing_now_us();
    let enc_done = kfr_core_media_timing_now_us();
    let payload = [0, 0, 0, 1, 0x65, 0xAA, 0xBB, 0xCC];
    assert_eq!(
        unsafe {
            kfr_core_host_send_frame_timed(
                host.handle,
                77,
                2_000,
                1,
                1,
                1280,
                720,
                payload.as_ptr(),
                payload.len() as u32,
                cap_start,
                cap_done,
                enc_start,
                enc_done,
            )
        },
        0
    );

    let event = client_events.recv_timeout(WAIT).unwrap();
    let ClientEvent::Frame(id, flags, received) = event else {
        panic!("expected video frame, got {event:?}");
    };
    assert_eq!(id, 77);
    assert_ne!(flags & FRAME_FLAG_ENCRYPTED, 0);
    assert_eq!(received, payload);

    let dec_start = kfr_core_media_timing_now_us();
    let dec_done = kfr_core_media_timing_now_us();
    let pres_done = kfr_core_media_timing_now_us();
    assert_eq!(
        unsafe {
            kfr_core_media_client_report_present(client.handle, 77, dec_start, dec_done, pres_done)
        },
        0
    );

    let host_timing: Value =
        serde_json::from_str(&owned_string(unsafe { kfr_core_host_timing_json(host.handle) }))
            .unwrap();
    assert!(host_timing["samples"].as_u64().unwrap() >= 1);
    let client_timing: Value = serde_json::from_str(&owned_string(unsafe {
        kfr_core_media_client_timing_json(client.handle)
    }))
    .unwrap();
    assert_eq!(client_timing["samples"].as_u64().unwrap(), 1);
    assert!(client_timing["last_jank"].as_str().is_some());

    assert_eq!(
        unsafe { kfr_core_media_client_send_input(client.handle, 1, 10_000, 20_000, 0, 0) },
        0
    );
    assert_eq!(
        host_events.recv_timeout(WAIT).unwrap(),
        HostEvent::Input(1, 10_000, 20_000)
    );

    drop(host);
    drop(client);
    endpoint.close(0u8.into(), b"test finished");
    websocket_worker.abort();
    rt.block_on(endpoint.wait_idle());
    rt.block_on(relay_worker).unwrap().unwrap();
}
