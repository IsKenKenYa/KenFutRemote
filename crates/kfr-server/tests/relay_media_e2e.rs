use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::PathBuf,
    ptr::null_mut,
    sync::{Arc, mpsc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use kfr_core::{
    c_api::kfr_core_string_free,
    store::{encode_hex, spki_sha256},
    unified::{
        c_api::{
            KfrCoreStoreHandle, kfr_core_direct_connect_json, kfr_core_host_send_frame,
            kfr_core_host_set_assist_config, kfr_core_host_start, kfr_core_host_status_json,
            kfr_core_host_stop, kfr_core_store_close, kfr_core_store_open,
        },
        client::DirectConnectResultDto,
        host::{KfrCoreHostHandle, UnifiedHostStatusDto},
        media::{
            KfrMediaClientHandle, kfr_core_host_attach_relay, kfr_core_media_client_connect_relay,
            kfr_core_media_client_disconnect, kfr_core_media_client_send_input,
        },
    },
};
use kfr_protocol::{
    extensions::media::{FRAME_FLAG_ENCRYPTED, MEDIA_ALPN, SessionPermissions},
    signal::{RelayPeerRole, RelayTicket},
};
use kfr_server::{relay, signal::RelayTickets};
use quinn::{Endpoint, ServerConfig, crypto::rustls::QuicServerConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

const WAIT: Duration = Duration::from_secs(10);

struct TestRelay {
    endpoint: Endpoint,
    tickets: RelayTickets,
    pin: CString,
    worker: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
    runtime: tokio::runtime::Runtime,
}

impl TestRelay {
    fn start() -> Self {
        let cert =
            CertificateDer::from_pem_slice(include_bytes!("fixtures/localhost-test-cert.pem"))
                .unwrap();
        let key = PrivateKeyDer::from_pem_slice(include_bytes!("fixtures/localhost-test-key.pem"))
            .unwrap();
        let pin = CString::new(encode_hex(&spki_sha256(&cert).unwrap())).unwrap();
        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
        tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
        let config = ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).unwrap()));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let endpoint = {
            let _guard = runtime.enter();
            relay::bind("127.0.0.1:0".parse().unwrap(), config).unwrap()
        };
        let tickets = RelayTickets::new(true);
        let worker = runtime.spawn(relay::serve_endpoint(endpoint.clone(), tickets.clone(), None));
        Self {
            endpoint,
            tickets,
            pin,
            worker: Some(worker),
            runtime,
        }
    }

    fn issue_pair(&self, session_id: &str, host_id: &str, client_id: &str) -> (CString, CString) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        let host = RelayTicket {
            ticket_id: host_id.into(),
            session_id: session_id.into(),
            tenant_id: "default".into(),
            host_device_id: "example-host".into(),
            client_device_id: "example-client".into(),
            requesting_user_id: "example-user".into(),
            role: RelayPeerRole::Host,
            allow_datagrams: true,
            allow_reliable_streams: true,
            max_bitrate_kbps: 20_000,
            expires_at_unix: now + 30,
        };
        let client = RelayTicket {
            ticket_id: client_id.into(),
            role: RelayPeerRole::Client,
            ..host.clone()
        };
        self.tickets.insert_pair(&host, &client, false, now).unwrap();
        (CString::new(host_id).unwrap(), CString::new(client_id).unwrap())
    }

    fn addr(&self) -> CString {
        CString::new(self.endpoint.local_addr().unwrap().to_string()).unwrap()
    }
}

impl Drop for TestRelay {
    fn drop(&mut self) {
        self.endpoint.close(0u8.into(), b"test finished");
        self.runtime.block_on(self.endpoint.wait_idle());
        if let Some(worker) = self.worker.take() {
            self.runtime.block_on(worker).unwrap().unwrap();
        }
    }
}

struct Store {
    handle: *mut KfrCoreStoreHandle,
    dir: PathBuf,
}

impl Store {
    fn open(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "kfr-relay-media-{label}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let path = CString::new(dir.to_str().unwrap()).unwrap();
        let handle = unsafe { kfr_core_store_open(path.as_ptr()) };
        assert!(!handle.is_null());
        Self { handle, dir }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        unsafe { kfr_core_store_close(self.handle) };
        std::fs::remove_dir_all(&self.dir).unwrap();
    }
}

fn owned_string(ptr: *mut c_char) -> String {
    assert!(!ptr.is_null());
    let value = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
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

// SAFETY: attach 只借用 host；测试在线程退出后才调用 stop，回调 context 始终有效。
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
                c"example-host".as_ptr(),
                1,
                c"246810".as_ptr(),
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
        let host = Self { handle, _ctx: ctx };
        assert_eq!(
            unsafe { kfr_core_host_set_assist_config(host.handle, 1, 1, 0, c"246810".as_ptr(), null_mut()) },
            0
        );
        (host, rx)
    }

    fn attach(&self, addr: &CStr, ticket: &CStr, pin: &CStr) -> i32 {
        unsafe { kfr_core_host_attach_relay(self.handle, addr.as_ptr(), ticket.as_ptr(), pin.as_ptr()) }
    }

    fn authorize(&self, client: &Store) -> DirectConnectResultDto {
        let status = owned_string(unsafe { kfr_core_host_status_json(self.handle) });
        let status: UnifiedHostStatusDto = serde_json::from_str(&status).unwrap();
        let addr = CString::new(status.bind_addr).unwrap();
        let result = owned_string(unsafe {
            kfr_core_direct_connect_json(
                client.handle, addr.as_ptr(), c"246810".as_ptr(), 0,
                c"example-client".as_ptr(), 1, 5_000,
            )
        });
        let auth: DirectConnectResultDto = serde_json::from_str(&result).unwrap();
        assert!(auth.ok && auth.accepted, "auth failed: {:?}", auth.reason);
        assert_eq!(auth.media_endpoint, addr.to_str().unwrap());
        auth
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
    ctx: *mut c_void, id: u64, _: u64, _: u8, flags: u8, _: u16, _: u16,
    payload: *const u8, len: u32,
) {
    let tx = unsafe { &*ctx.cast::<mpsc::Sender<ClientEvent>>() };
    let bytes = unsafe { std::slice::from_raw_parts(payload, len as usize) };
    let _ = tx.send(ClientEvent::Frame(id, flags, bytes.to_vec()));
}

extern "C" fn on_state(ctx: *mut c_void, state: u8, detail: *const c_char) {
    let tx = unsafe { &*ctx.cast::<mpsc::Sender<ClientEvent>>() };
    let code = unsafe { CStr::from_ptr(detail) }.to_string_lossy().into_owned();
    let _ = tx.send(ClientEvent::State(state, code));
}

struct Client {
    handle: *mut KfrMediaClientHandle,
    _ctx: Box<mpsc::Sender<ClientEvent>>,
}

// SAFETY: 客户端句柄只有一个所有者，回调 context 随句柄移动并持续有效。
unsafe impl Send for Client {}

impl Client {
    fn connect(
        addr: &CStr, ticket: &CStr, pin: &CStr, sid: &CStr,
    ) -> (Self, mpsc::Receiver<ClientEvent>) {
        let (tx, rx) = mpsc::channel();
        let ctx = Box::new(tx);
        let handle = unsafe {
            kfr_core_media_client_connect_relay(
                addr.as_ptr(), ticket.as_ptr(), pin.as_ptr(), sid.as_ptr(),
                1280, 720, 60, 8_000, 1, 0, Some(on_frame), Some(on_state),
                (&*ctx as *const mpsc::Sender<ClientEvent>).cast_mut().cast(),
            )
        };
        assert!(!handle.is_null());
        (Self { handle, _ctx: ctx }, rx)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe { kfr_core_media_client_disconnect(self.handle) };
    }
}

#[test]
fn relay_media_e2ee_frames_and_input_through_server() {
    let relay = TestRelay::start();
    let host_store = Store::open("host");
    let client_store = Store::open("client");
    let (host, host_events) = Host::start(&host_store);
    let auth = host.authorize(&client_store);
    let sid = CString::new(auth.session_id.unwrap()).unwrap();
    let (host_ticket, client_ticket) = relay.issue_pair(sid.to_str().unwrap(), &"a1".repeat(32), &"b2".repeat(32));
    let addr = relay.addr();
    let (client, client_events) = std::thread::scope(|scope| {
        let host_attach = scope.spawn(|| host.attach(&addr, &host_ticket, &relay.pin));
        let client_attach = scope.spawn(|| Client::connect(&addr, &client_ticket, &relay.pin, &sid));
        let client = client_attach.join().unwrap();
        assert_eq!(host_attach.join().unwrap(), 0);
        client
    });
    assert_eq!(client_events.recv_timeout(WAIT).unwrap(), ClientEvent::State(1, "media_session_connecting".into()));
    assert_eq!(client_events.recv_timeout(WAIT).unwrap(), ClientEvent::State(2, "media_session_ready".into()));
    assert_eq!(host_events.recv_timeout(WAIT).unwrap(), HostEvent::Session(1));

    let payload = [0, 0, 0, 1, 0x65, 0x12, 0x34, 0x56];
    assert_eq!(
        unsafe {
            kfr_core_host_send_frame(
                host.handle, 42, 1_000, 1, 1, 1280, 720, payload.as_ptr(), payload.len() as u32,
            )
        },
        0
    );
    let event = client_events.recv_timeout(WAIT).unwrap();
    let ClientEvent::Frame(id, flags, received) = event else {
        panic!("expected frame, got {event:?}");
    };
    assert_eq!(id, 42);
    assert_ne!(flags & FRAME_FLAG_ENCRYPTED, 0);
    assert_eq!(received, payload);

    assert_eq!(unsafe { kfr_core_media_client_send_input(client.handle, 1, 32768, 16384, 0, 0) }, 0);
    assert_eq!(host_events.recv_timeout(WAIT).unwrap(), HostEvent::Input(1, 32768, 16384));
    drop(host);
    assert_eq!(host_events.recv_timeout(WAIT).unwrap(), HostEvent::Session(2));
    assert_eq!(client_events.recv_timeout(WAIT).unwrap(), ClientEvent::State(3, "media_session_closed".into()));
    drop(client);
}

#[test]
fn relay_host_attach_rejects_invalid_ticket_and_times_out_without_peer() {
    let relay = TestRelay::start();
    let store = Store::open("reject");
    let (host, _) = Host::start(&store);
    let addr = relay.addr();
    assert_eq!(
        unsafe { kfr_core_host_attach_relay(null_mut(), addr.as_ptr(), c"invalid".as_ptr(), relay.pin.as_ptr()) },
        -1
    );
    assert_eq!(host.attach(&addr, c"invalid", &relay.pin), -6);
    let invalid_client = unsafe {
        kfr_core_media_client_connect_relay(
            addr.as_ptr(), c"invalid".as_ptr(), relay.pin.as_ptr(), c"session".as_ptr(),
            1280, 720, 60, 8_000, 1, 1, None, None, null_mut(),
        )
    };
    assert!(invalid_client.is_null());
    let unknown = CString::new("ff".repeat(32)).unwrap();
    let (client, events) = Client::connect(&addr, &unknown, &relay.pin, c"session");
    assert_eq!(events.recv_timeout(WAIT).unwrap(), ClientEvent::State(1, "media_session_connecting".into()));
    assert_eq!(events.recv_timeout(WAIT).unwrap(), ClientEvent::State(4, "relay_identity_untrusted".into()));
    drop(client);
    let client_store = Store::open("tls-client");
    let auth = host.authorize(&client_store);
    let sid = CString::new(auth.session_id.unwrap()).unwrap();
    let wrong_pin = CString::new("00".repeat(32)).unwrap();
    let (client, events) = Client::connect(&addr, &unknown, &wrong_pin, &sid);
    assert_eq!(events.recv_timeout(WAIT).unwrap(), ClientEvent::State(1, "media_session_connecting".into()));
    assert_eq!(events.recv_timeout(WAIT).unwrap(), ClientEvent::State(4, "relay_tls_failed".into()));
    drop(client);
    let started = Instant::now();
    assert_eq!(host.attach(&addr, &unknown, &relay.pin), -8);
    assert!(started.elapsed() < WAIT);
    let (host_ticket, _) = relay.issue_pair("unpaired", &"c3".repeat(32), &"d4".repeat(32));
    let started = Instant::now();
    assert_eq!(host.attach(&addr, &host_ticket, &relay.pin), -10);
    assert!(started.elapsed() < WAIT + Duration::from_secs(2));
}
