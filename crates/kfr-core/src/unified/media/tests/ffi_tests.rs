use std::{
    ffi::{CStr, CString, c_char, c_void},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Sender},
    },
    time::Duration,
};

use super::{
    super::{
        KfrMediaClientHandle, KfrMediaHostHandle, kfr_core_media_client_connect,
        kfr_core_media_client_disconnect, kfr_core_media_client_report_present,
        kfr_core_media_client_send_input, kfr_core_media_client_timing_json,
        kfr_core_media_host_authorize_session, kfr_core_media_host_send_frame,
        kfr_core_media_host_send_frame_timed, kfr_core_media_host_start, kfr_core_media_host_stop,
        kfr_core_media_host_timing_json, kfr_core_media_timing_now_us,
    },
    support::test_cert_paths,
};

#[test]
fn media_ffi_enforces_spki_and_session_auth_and_transfers_e2ee_frames_and_input() {
    let (cert, key, pin_hex) = test_cert_paths();
    let cert_c = CString::new(cert.to_string_lossy().as_ref()).unwrap();
    let key_c = CString::new(key.to_string_lossy().as_ref()).unwrap();
    let bind_c = CString::new("127.0.0.1:0").unwrap();

    struct HostCtx {
        connected: AtomicBool,
        input_count: AtomicUsize,
        last_x: Mutex<i32>,
    }
    extern "C" fn on_host_input(
        ctx: *mut c_void,
        packet_type: u8,
        a: i32,
        _b: i32,
        _c: i32,
        _d: i32,
    ) {
        let hc = unsafe { &*(ctx as *const HostCtx) };
        if packet_type == 0x01 {
            *hc.last_x.lock().unwrap() = a;
            hc.input_count.fetch_add(1, Ordering::SeqCst);
        }
    }
    extern "C" fn on_host_session(
        ctx: *mut c_void,
        state: u8,
        _codec: u8,
        _w: u32,
        _h: u32,
        _fps: u16,
        _br: u32,
    ) {
        let hc = unsafe { &*(ctx as *const HostCtx) };
        if state == 1 {
            hc.connected.store(true, Ordering::SeqCst);
        }
    }

    let host_ctx = Box::new(HostCtx {
        connected: AtomicBool::new(false),
        input_count: AtomicUsize::new(0),
        last_x: Mutex::new(0),
    });
    let host = unsafe {
        kfr_core_media_host_start(
            bind_c.as_ptr(),
            cert_c.as_ptr(),
            key_c.as_ptr(),
            2560,
            1440,
            144,
            0x03,
            Some(on_host_input),
            Some(on_host_session),
            (&*host_ctx as *const HostCtx) as *mut c_void,
        )
    };
    assert!(!host.is_null());
    let addr_str = unsafe { (*host).local_addr.to_string() };
    let ep_c = CString::new(addr_str).unwrap();
    let pin_c = CString::new(pin_hex).unwrap();
    let bad_pin_c = CString::new("00".repeat(32)).unwrap();

    struct ClientCtx {
        streaming: AtomicBool,
        errored: AtomicBool,
        frames: AtomicUsize,
        last_payload: Mutex<Vec<u8>>,
        states: Mutex<Vec<(u8, String)>>,
    }
    extern "C" fn on_client_frame(
        ctx: *mut c_void,
        _fid: u64,
        _pts: u64,
        _codec: u8,
        _flags: u8,
        _w: u16,
        _h: u16,
        ptr: *const u8,
        len: u32,
    ) {
        let cc = unsafe { &*(ctx as *const ClientCtx) };
        let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        *cc.last_payload.lock().unwrap() = slice.to_vec();
        cc.frames.fetch_add(1, Ordering::SeqCst);
    }
    extern "C" fn on_client_state(ctx: *mut c_void, state: u8, detail: *const c_char) {
        let cc = unsafe { &*(ctx as *const ClientCtx) };
        let code = unsafe { CStr::from_ptr(detail) }.to_string_lossy().into_owned();
        cc.states.lock().unwrap().push((state, code));
        if state == 2 {
            cc.streaming.store(true, Ordering::SeqCst);
        } else if state == 4 {
            cc.errored.store(true, Ordering::SeqCst);
        }
    }

    // 1. Unauthorized session must be rejected fail-closed.
    let unauth_ctx = Box::new(ClientCtx {
        streaming: AtomicBool::new(false),
        errored: AtomicBool::new(false),
        frames: AtomicUsize::new(0),
        last_payload: Mutex::new(Vec::new()),
        states: Mutex::new(Vec::new()),
    });
    let unauth_sid = CString::new("unauth-sess").unwrap();
    let c_unauth = unsafe {
        kfr_core_media_client_connect(
            ep_c.as_ptr(),
            pin_c.as_ptr(),
            unauth_sid.as_ptr(),
            1920,
            1080,
            120,
            20_000,
            0x03,
            0,
            0,
            5,
            1,
            Some(on_client_frame),
            Some(on_client_state),
            (&*unauth_ctx as *const ClientCtx) as *mut c_void,
        )
    };
    for _ in 0..40 {
        if unauth_ctx.errored.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(unauth_ctx.errored.load(Ordering::SeqCst));
    assert!(!unauth_ctx.streaming.load(Ordering::SeqCst));
    assert_eq!(*unauth_ctx.states.lock().unwrap(), vec![(1, "media_session_connecting".into()), (4, "unauthorized_session".into())]);
    unsafe { kfr_core_media_client_disconnect(c_unauth) };

    // 2. Wrong SPKI pin must fail TLS handshake before sending MediaHello.
    let badpin_ctx = Box::new(ClientCtx {
        streaming: AtomicBool::new(false),
        errored: AtomicBool::new(false),
        frames: AtomicUsize::new(0),
        last_payload: Mutex::new(Vec::new()),
        states: Mutex::new(Vec::new()),
    });
    let c_badpin = unsafe {
        kfr_core_media_client_connect(
            ep_c.as_ptr(),
            bad_pin_c.as_ptr(),
            unauth_sid.as_ptr(),
            1920,
            1080,
            120,
            20_000,
            0x03,
            0,
            0,
            5,
            1,
            Some(on_client_frame),
            Some(on_client_state),
            (&*badpin_ctx as *const ClientCtx) as *mut c_void,
        )
    };
    for _ in 0..40 {
        if badpin_ctx.errored.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(badpin_ctx.errored.load(Ordering::SeqCst));
    assert_eq!(*badpin_ctx.states.lock().unwrap(), vec![(1, "media_session_connecting".into()), (4, "tls_spki_mismatch".into())]);
    unsafe { kfr_core_media_client_disconnect(c_badpin) };

    // 3. Authorized session + matching SPKI pin + E2EE transfers real frame + input.
    let ok_sid = CString::new("sess-authorized-e2ee-1").unwrap();
    assert_eq!(
        unsafe { kfr_core_media_host_authorize_session(host, ok_sid.as_ptr()) },
        0
    );
    let ok_ctx = Box::new(ClientCtx {
        streaming: AtomicBool::new(false),
        errored: AtomicBool::new(false),
        frames: AtomicUsize::new(0),
        last_payload: Mutex::new(Vec::new()),
        states: Mutex::new(Vec::new()),
    });
    let c_ok = unsafe {
        kfr_core_media_client_connect(
            ep_c.as_ptr(),
            pin_c.as_ptr(),
            ok_sid.as_ptr(),
            2560,
            1440,
            144,
            50_000,
            0x03,
            0,
            0,
            5,
            1,
            Some(on_client_frame),
            Some(on_client_state),
            (&*ok_ctx as *const ClientCtx) as *mut c_void,
        )
    };
    for _ in 0..60 {
        if ok_ctx.streaming.load(Ordering::SeqCst) && host_ctx.connected.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(ok_ctx.streaming.load(Ordering::SeqCst));
    assert!(host_ctx.connected.load(Ordering::SeqCst));
    assert_eq!(*ok_ctx.states.lock().unwrap(), vec![(1, "media_session_connecting".into()), (2, "media_session_ready".into())]);

    let sample_annexb = vec![0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0xDE, 0xAD, 0xBE, 0xEF];
    assert_eq!(
        unsafe {
            kfr_core_media_host_send_frame(
                host,
                1,
                16_666,
                2,
                0x01,
                2560,
                1440,
                sample_annexb.as_ptr(),
                sample_annexb.len() as u32,
            )
        },
        0
    );
    assert_eq!(
        unsafe { kfr_core_media_client_send_input(c_ok, 0x01, 32768, 16384, 0, 0) },
        0
    );

    for _ in 0..40 {
        if ok_ctx.frames.load(Ordering::SeqCst) >= 1
            && host_ctx.input_count.load(Ordering::SeqCst) >= 1
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(ok_ctx.frames.load(Ordering::SeqCst), 1);
    assert_eq!(*ok_ctx.last_payload.lock().unwrap(), sample_annexb);
    assert_eq!(host_ctx.input_count.load(Ordering::SeqCst), 1);
    assert_eq!(*host_ctx.last_x.lock().unwrap(), 32768);

    unsafe {
        kfr_core_media_client_disconnect(c_ok);
        kfr_core_media_host_stop(host);
    }
    assert_eq!(ok_ctx.states.lock().unwrap().last(), Some(&(3, "media_session_closed".into())));
}

#[test]
fn media_ffi_timed_loopback_reports_local_percentiles_and_resets_on_new_session() {
    use kfr_protocol::extensions::media::FRAME_FLAG_IDR;
    use serde_json::{Value, json};

    const WAIT: Duration = Duration::from_secs(2);
    struct Host(*mut KfrMediaHostHandle);
    impl Drop for Host {
        fn drop(&mut self) {
            unsafe { kfr_core_media_host_stop(self.0) };
        }
    }
    struct Client(*mut KfrMediaClientHandle);
    impl Drop for Client {
        fn drop(&mut self) {
            unsafe { kfr_core_media_client_disconnect(self.0) };
        }
    }
    struct ClientCtx {
        ready: Sender<u8>,
        frames: Sender<u64>,
    }
    extern "C" fn host_session(ctx: *mut c_void, state: u8, _: u8, _: u32, _: u32, _: u16, _: u32) {
        let tx = unsafe { &*ctx.cast::<Sender<u8>>() };
        let _ = tx.send(state);
    }
    extern "C" fn client_state(ctx: *mut c_void, state: u8, _: *const c_char) {
        if state == 2 || state == 4 {
            let ctx = unsafe { &*ctx.cast::<ClientCtx>() };
            let _ = ctx.ready.send(state);
        }
    }
    extern "C" fn client_frame(ctx: *mut c_void, id: u64, _: u64, _: u8, _: u8, _: u16, _: u16, _: *const u8, _: u32) {
        let ctx = unsafe { &*ctx.cast::<ClientCtx>() };
        let _ = ctx.frames.send(id);
    }
    fn read_json(ptr: *mut c_char) -> Value {
        assert!(!ptr.is_null());
        let json = unsafe { CStr::from_ptr(ptr) }.to_bytes().to_vec();
        unsafe { crate::c_api::kfr_core_string_free(ptr) };
        serde_json::from_slice(&json).unwrap()
    }
    fn wait_until_us(deadline: u64) {
        while kfr_core_media_timing_now_us() < deadline {
            std::hint::spin_loop();
        }
    }

    let (cert, key, pin_hex) = test_cert_paths();
    let cert = CString::new(cert.to_string_lossy().as_ref()).unwrap();
    let key = CString::new(key.to_string_lossy().as_ref()).unwrap();
    let pin = CString::new(pin_hex).unwrap();
    let (host_ready, host_connected) = mpsc::channel::<u8>();
    let (ready, connected) = mpsc::channel();
    let (frames, arrived) = mpsc::channel();
    let ctx = ClientCtx { ready, frames };
    let host = Host(unsafe {
        kfr_core_media_host_start(
            c"127.0.0.1:0".as_ptr(), cert.as_ptr(), key.as_ptr(), 1920, 1080, 144, 0x03,
            None, Some(host_session), (&host_ready as *const Sender<u8>).cast_mut().cast(),
        )
    });
    assert!(!host.0.is_null());
    let endpoint = CString::new(unsafe { (*host.0).local_addr }.to_string()).unwrap();
    let connect = |session: &CStr| {
        assert_eq!(unsafe { kfr_core_media_host_authorize_session(host.0, session.as_ptr()) }, 0);
        let client = Client(unsafe {
            kfr_core_media_client_connect(
                endpoint.as_ptr(), pin.as_ptr(), session.as_ptr(), 1920, 1080, 144, 24_000,
                0x03, 0, 0, 5, 1, Some(client_frame), Some(client_state),
                (&ctx as *const ClientCtx).cast_mut().cast(),
            )
        });
        assert!(!client.0.is_null());
        assert_eq!(connected.recv_timeout(WAIT).unwrap(), 2);
        assert_eq!(host_connected.recv_timeout(WAIT).unwrap(), 1);
        client
    };
    let client = connect(c"timing-loopback-1");
    let payload = [0xA5; 4096];
    // 保证时钟已有足够的时间范围来构造 native 采集时间戳。
    wait_until_us(1_601);
    for frame_id in 1..=120 {
        // 模拟 native 提供的采集和编解码时间戳；媒体仍通过真实 QUIC 收发。
        let capture_start = kfr_core_media_timing_now_us() - 1_600;
        let capture_done = capture_start + 500;
        let encode_done = capture_done + 1_000;
        assert_eq!(unsafe {
            kfr_core_media_host_send_frame_timed(
                host.0, frame_id, capture_start, 2, FRAME_FLAG_IDR, 1920, 1080,
                payload.as_ptr(), payload.len() as u32,
                capture_start, capture_done, capture_done, encode_done,
            )
        }, 0);
        assert_eq!(arrived.recv_timeout(WAIT).unwrap(), frame_id);
        let decode_start = kfr_core_media_timing_now_us();
        let decode_done = decode_start + 1_000;
        let present_done = decode_done + 300;
        std::thread::sleep(Duration::from_micros(1_300));
        wait_until_us(present_done);
        assert_eq!(unsafe {
            kfr_core_media_client_report_present(client.0, frame_id, decode_start, decode_done, present_done)
        }, 0);
        assert_eq!(unsafe {
            kfr_core_media_client_report_present(client.0, frame_id, decode_start, decode_done, present_done)
        }, -1);
    }
    let host_json = read_json(unsafe { kfr_core_media_host_timing_json(host.0) });
    let client_json = read_json(unsafe { kfr_core_media_client_timing_json(client.0) });
    println!("host timing: {host_json}\nclient timing: {client_json}");
    for value in [&host_json, &client_json] {
        assert!(value["samples"].as_u64().unwrap() >= 110);
        assert_eq!(value["e2e_available"], false);
        assert_eq!(value["network"], json!({"p50": 0, "p90": 0, "p99": 0}));
        assert!(matches!(value["last_jank"].as_str(), Some("Capture" | "Encode" | "Transport" | "Decode" | "Render")));
    }
    assert!((100..=500).contains(&host_json["packetize"]["p50"].as_u64().unwrap()));
    // 单位为微秒（us）：packetize p99 <= 5 ms，pacer/recv p50 < 5 ms、p99 < 25 ms。
    assert!((100..=5_000).contains(&host_json["packetize"]["p99"].as_u64().unwrap()));
    for percentile in ["p50", "p99"] {
        let pacer_limit_us = if percentile == "p50" { 5_000 } else { 25_000 };
        assert!((300..=700).contains(&host_json["capture"][percentile].as_u64().unwrap()));
        assert!((700..=1_300).contains(&host_json["encode"][percentile].as_u64().unwrap()));
        assert!(host_json["pacer"][percentile].as_u64().unwrap() < pacer_limit_us);
        assert!(client_json["recv_to_assembly"][percentile].as_u64().unwrap() < pacer_limit_us);
        assert!((700..=1_300).contains(&client_json["decode"][percentile].as_u64().unwrap()));
        assert!((150..=450).contains(&client_json["render"][percentile].as_u64().unwrap()));
    }
    drop(client);
    assert_eq!(host_connected.recv_timeout(WAIT).unwrap(), 2);
    let client = connect(c"timing-loopback-2");
    assert_eq!(read_json(unsafe { kfr_core_media_host_timing_json(host.0) })["samples"], 0);
    assert_eq!(read_json(unsafe { kfr_core_media_client_timing_json(client.0) })["samples"], 0);
    assert_eq!(unsafe { kfr_core_media_client_report_present(client.0, 120, 0, 0, 0) }, -1);
}

#[test]
fn media_ffi_direct_without_e2ee_clamps_low_host_capabilities() {
    use kfr_protocol::extensions::media::{FRAME_FLAG_ENCRYPTED, FRAME_FLAG_IDR};

    const WAIT: Duration = Duration::from_secs(2);
    struct Host(*mut KfrMediaHostHandle);
    impl Drop for Host {
        fn drop(&mut self) {
            unsafe { kfr_core_media_host_stop(self.0) };
        }
    }
    struct Client(*mut KfrMediaClientHandle);
    impl Drop for Client {
        fn drop(&mut self) {
            unsafe { kfr_core_media_client_disconnect(self.0) };
        }
    }
    struct ClientCtx {
        ready: Sender<u8>,
        frames: Sender<(u8, Vec<u8>)>,
    }
    extern "C" fn host_session(ctx: *mut c_void, state: u8, _: u8, w: u32, h: u32, fps: u16, _: u32) {
        let tx = unsafe { &*ctx.cast::<Sender<(u8, u32, u32, u16)>>() };
        let _ = tx.send((state, w, h, fps));
    }
    extern "C" fn client_state(ctx: *mut c_void, state: u8, _: *const c_char) {
        let ctx = unsafe { &*ctx.cast::<ClientCtx>() };
        let _ = ctx.ready.send(state);
    }
    extern "C" fn client_frame(ctx: *mut c_void, _: u64, _: u64, _: u8, flags: u8, _: u16, _: u16, ptr: *const u8, len: u32) {
        let ctx = unsafe { &*ctx.cast::<ClientCtx>() };
        let payload = unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec();
        let _ = ctx.frames.send((flags, payload));
    }
    let (cert, key, pin_hex) = test_cert_paths();
    let cert = CString::new(cert.to_string_lossy().as_ref()).unwrap();
    let key = CString::new(key.to_string_lossy().as_ref()).unwrap();
    let pin = CString::new(pin_hex).unwrap();
    let (host_ready, host_connected) = mpsc::channel::<(u8, u32, u32, u16)>();
    let (ready, connected) = mpsc::channel();
    let (frames, arrived) = mpsc::channel();
    let ctx = ClientCtx { ready, frames };
    let host = Host(unsafe {
        kfr_core_media_host_start(
            c"127.0.0.1:0".as_ptr(), cert.as_ptr(), key.as_ptr(), 320, 200, 24, 0x03,
            None, Some(host_session), (&host_ready as *const Sender<(u8, u32, u32, u16)>).cast_mut().cast(),
        )
    });
    assert!(!host.0.is_null());
    let endpoint = CString::new(unsafe { (*host.0).local_addr }.to_string()).unwrap();
    assert_eq!(unsafe { kfr_core_media_host_authorize_session(host.0, c"direct-clamp".as_ptr()) }, 0);
    let client = Client(unsafe {
        kfr_core_media_client_connect(
            endpoint.as_ptr(), pin.as_ptr(), c"direct-clamp".as_ptr(), 1920, 1080, 60, 24_000,
            0x03, 0, 0, 5, 0, Some(client_frame), Some(client_state),
            (&ctx as *const ClientCtx).cast_mut().cast(),
        )
    });
    assert!(!client.0.is_null());
    assert_eq!(connected.recv_timeout(WAIT).unwrap(), 1);
    assert_eq!(connected.recv_timeout(WAIT).unwrap(), 2);
    assert_eq!(host_connected.recv_timeout(WAIT).unwrap(), (1, 320, 200, 24));
    let payload = [0, 0, 0, 1, 0x65];
    assert_eq!(unsafe {
        kfr_core_media_host_send_frame(host.0, 1, 1000, 2, FRAME_FLAG_IDR, 320, 200, payload.as_ptr(), payload.len() as u32)
    }, 0);
    let (flags, received) = arrived.recv_timeout(WAIT).unwrap();
    assert_eq!(flags & FRAME_FLAG_ENCRYPTED, 0);
    assert_eq!(received, payload);
}
