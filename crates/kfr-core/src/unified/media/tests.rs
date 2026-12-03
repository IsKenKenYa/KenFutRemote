use std::{
    ffi::{CString, c_char, c_void},
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use rustls::pki_types::{CertificateDer, pem::PemObject};

use super::{
    kfr_core_media_client_connect, kfr_core_media_client_disconnect, kfr_core_media_client_send_input,
    kfr_core_media_host_authorize_session, kfr_core_media_host_send_frame, kfr_core_media_host_start,
    kfr_core_media_host_stop, spki_sha256,
};

fn test_cert_paths() -> (PathBuf, PathBuf, String) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cert = manifest.join("../kfr-server/tests/fixtures/localhost-test-cert.pem");
    let key = manifest.join("../kfr-server/tests/fixtures/localhost-test-key.pem");
    let chain = CertificateDer::pem_file_iter(&cert)
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    let fp = spki_sha256(&chain[0]).unwrap();
    let hex: String = fp.iter().map(|b| format!("{b:02x}")).collect();
    (cert, key, hex)
}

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
    extern "C" fn on_client_state(ctx: *mut c_void, state: u8, _detail: *const c_char) {
        let cc = unsafe { &*(ctx as *const ClientCtx) };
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
    unsafe { kfr_core_media_client_disconnect(c_unauth) };

    // 2. Wrong SPKI pin must fail TLS handshake before sending MediaHello.
    let badpin_ctx = Box::new(ClientCtx {
        streaming: AtomicBool::new(false),
        errored: AtomicBool::new(false),
        frames: AtomicUsize::new(0),
        last_payload: Mutex::new(Vec::new()),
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
}
