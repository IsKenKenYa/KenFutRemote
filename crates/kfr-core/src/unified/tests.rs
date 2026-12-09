use std::ffi::{CString, c_char, c_void};
use std::fs;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::media::{HostMediaCapabilities, SessionPermissions};

use crate::store::{KfrStateStore, device_id_from_spki_hex};

use super::auth::AssistCodePolicy;
use super::client::direct_connect;
use super::host::KfrCoreHostHandle;
use super::media::{SendCtx, kfr_core_media_client_connect, kfr_core_media_client_disconnect};

pub(super) fn tmp_store(label: &str) -> (PathBuf, Arc<KfrStateStore>) {
    let dir = std::env::temp_dir().join(format!(
        "kfr-unified-singleport-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = Arc::new(KfrStateStore::open(Some(&dir)).unwrap());
    (dir, store)
}

#[test]
fn single_port_pair_once_then_unattended_zero_code_stream_and_revoke() {
    let (host_dir, host_store) = tmp_store("host");
    let (client_dir, client_store) = tmp_store("client");

    let mut prefs = host_store.snapshot().unwrap().preferences;
    prefs.allow_remote_assist = true;
    prefs.allow_unattended_paired = true;
    host_store.update_preferences(prefs).unwrap();

    // ONE single UDP port for BOTH auth/pairing AND E2EE media!
    let host = KfrCoreHostHandle::start(
        Arc::clone(&host_store),
        "127.0.0.1:0".parse().unwrap(),
        "Win-Arc-Host".into(),
        DevicePlatform::Windows,
        "246810",
        1920,
        1080,
        120,
        HostMediaCapabilities::from_mask(0x03, 120, 5),
        SessionPermissions::ALL,
        None,
        None,
        SendCtx(null_mut()),
    )
    .unwrap();
    let single_ep = host.local_addr().to_string();

    // 1. Before pairing, zero-code attempt is rejected
    let pre = direct_connect(&client_store, &single_ep, None, false, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(pre.ok && !pre.accepted && pre.needs_passcode);
    assert_eq!(pre.reason.as_deref(), Some("device_id_pubkey_mismatch"));
    let device_id = device_id_from_spki_hex(&host_store.info().spki_sha256_hex).unwrap();
    assert_eq!(pre.device_id, device_id);
    let invalid = direct_connect(&client_store, "invalid", None, false, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(!invalid.ok && invalid.device_id.is_empty());

    // 2. First-time 6-digit pairing on single port
    let paired = direct_connect(&client_store, &single_ep, Some("246810"), true, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(paired.ok && paired.accepted && paired.paired);
    assert_eq!(paired.media_endpoint, single_ep); // EXACT same port!
    assert_eq!(paired.device_id, device_id);
    let saved = client_store.find_host_by_device_id(&device_id).unwrap();
    assert_eq!(saved.host_ed25519_pub_hex.as_deref(), Some(host_store.info().ed25519_pub_hex.as_str()));
    assert_eq!(saved.id, device_id);
    assert_eq!(saved.endpoint, single_ep);

    // 3. Turn OFF temporary assist -> paired unattended reconnect MUST STILL succeed with ZERO code!
    host.set_assist_config(false, true, AssistCodePolicy::TempOnly, None, None).unwrap();
    let unatt = direct_connect(&client_store, &single_ep, None, false, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(unatt.ok && unatt.accepted && unatt.paired);
    assert_eq!(unatt.media_endpoint, single_ep);
    assert_eq!(unatt.device_id, device_id);
    let sid = unatt.session_id.clone().unwrap();

    // 4. Dial E2EE media on the EXACT SAME port (:52888) and receive encrypted frame!
    struct ClientCtx {
        connected: AtomicBool,
        frames: AtomicUsize,
    }
    extern "C" fn on_frame(ctx: *mut c_void, _: u64, _: u64, _: u8, _: u8, _: u16, _: u16, _: *const u8, len: u32) {
        if len > 0 {
            unsafe { &*(ctx as *const ClientCtx) }.frames.fetch_add(1, Ordering::SeqCst);
        }
    }
    extern "C" fn on_state(ctx: *mut c_void, state: u8, _: *const c_char) {
        if state == 2 {
            unsafe { &*(ctx as *const ClientCtx) }.connected.store(true, Ordering::SeqCst);
        }
    }
    let cctx = Box::new(ClientCtx { connected: AtomicBool::new(false), frames: AtomicUsize::new(0) });
    let ep_c = CString::new(unatt.media_endpoint.as_str()).unwrap();
    let pin_c = CString::new(unatt.spki_sha256_hex.as_str()).unwrap();
    let sid_c = CString::new(sid.as_str()).unwrap();
    let ch = unsafe {
        kfr_core_media_client_connect(
            ep_c.as_ptr(), pin_c.as_ptr(), sid_c.as_ptr(),
            1920, 1080, 60, 12_000, 0x03, 0, 0, 5, 1,
            Some(on_frame), Some(on_state), (&*cctx as *const ClientCtx) as *mut c_void,
        )
    };
    assert!(!ch.is_null());
    for _ in 0..50 {
        if cctx.connected.load(Ordering::SeqCst) { break; }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cctx.connected.load(Ordering::SeqCst));
    assert!(!super::sidecar::sidecar_list_roots("0.0.0.0:1", &unatt.spki_sha256_hex, &sid)
        .unwrap()
        .is_empty());
    assert_eq!(host.send_frame(1, 1000, 2, 1, 1920, 1080, &[0, 0, 0, 1, 0x67, 0x42]), 0);
    for _ in 0..50 {
        if cctx.frames.load(Ordering::SeqCst) > 0 { break; }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cctx.frames.load(Ordering::SeqCst) >= 1);

    // 4a-2. Timed send must populate the host timing aggregate (capture/encode stages).
    // Send three timed frames so the percentile window contains at least one timed sample
    // independent of the earlier untimed frame (capture/encode = 0).
    let now_us = super::media::telemetry::timing_now_us();
    for frame_id in 2..=4 {
        assert_eq!(
            host.send_frame_timed(
                frame_id,
                frame_id * 1_000,
                2,
                1,
                1920,
                1080,
                &[0, 0, 0, 1, 0x67, 0x42],
                now_us.saturating_sub(1_500),
                now_us.saturating_sub(1_000),
                now_us.saturating_sub(1_000),
                now_us.saturating_sub(100),
            ),
            0
        );
    }
    let mut timing = serde_json::json!({});
    for _ in 0..50 {
        timing = serde_json::from_str(&host.timing_json()).unwrap();
        if timing["samples"].as_u64().unwrap_or(0) >= 3 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        timing["samples"].as_u64().unwrap_or(0) >= 3,
        "host timing must record the timed samples: {timing}"
    );
    let capture_p50 = timing["capture"]["p50"].as_u64().unwrap_or(0);
    let encode_p50 = timing["encode"]["p50"].as_u64().unwrap_or(0);
    assert!((400..=600).contains(&capture_p50), "capture p50 {capture_p50} out of range");
    assert!((800..=1_000).contains(&encode_p50), "encode p50 {encode_p50} out of range");

    // 4b. Verify bidirectional E2EE SessionControlMsg (clipboard + display/cursor + PLI) & stereo ADPCM audio!
    let ctrl_received_client = Arc::new(AtomicUsize::new(0));
    let audio_samples_client = Arc::new(AtomicUsize::new(0));
    let ctrl_received_host = Arc::new(AtomicUsize::new(0));
    extern "C" fn on_ctrl_count(ctx: *mut c_void, json: *const c_char) {
        if !json.is_null() {
            unsafe { &*(ctx as *const AtomicUsize) }.fetch_add(1, Ordering::SeqCst);
        }
    }
    extern "C" fn on_audio_count(ctx: *mut c_void, _: u32, _: u64, _: *const i16, count: u32) {
        unsafe { &*(ctx as *const AtomicUsize) }.fetch_add(count as usize, Ordering::SeqCst);
    }
    host.set_control_callback(
        Some(on_ctrl_count),
        SendCtx(Arc::as_ptr(&ctrl_received_host) as *mut c_void),
    );
    unsafe {
        assert_eq!(
            crate::media_control::kfr_core_media_client_set_control_callback(
                ch,
                Some(on_ctrl_count),
                Arc::as_ptr(&ctrl_received_client) as *mut c_void,
            ),
            0
        );
        assert_eq!(
            crate::media_control::kfr_core_media_client_set_audio_callback(
                ch,
                Some(on_audio_count),
                Arc::as_ptr(&audio_samples_client) as *mut c_void,
            ),
            0
        );
    }
    let host_ctrl = r#"{"type":"cursor_shape","shape":"i_beam"}"#;
    assert_eq!(host.send_control_json(host_ctrl), 0);
    let client_ctrl = CString::new(r#"{"type":"clipboard_text","seq":1,"text":"hello"}"#).unwrap();
    assert_eq!(
        unsafe { crate::media_control::kfr_core_media_client_send_control_json(ch, client_ctrl.as_ptr()) },
        0
    );
    let stereo_pcm = vec![1000i16; 960]; // 10 ms @ 48 kHz stereo
    assert_eq!(host.send_audio_pcm16(10_000, &stereo_pcm), 1);
    for _ in 0..50 {
        if ctrl_received_client.load(Ordering::SeqCst) >= 1
            && ctrl_received_host.load(Ordering::SeqCst) >= 1
            && audio_samples_client.load(Ordering::SeqCst) >= 960
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ctrl_received_client.load(Ordering::SeqCst) >= 1);
    assert!(ctrl_received_host.load(Ordering::SeqCst) >= 1);
    assert_eq!(audio_samples_client.load(Ordering::SeqCst), 960);
    unsafe { kfr_core_media_client_disconnect(ch) };

    // 5. Revoke -> immediately rejected
    assert!(host_store.revoke_paired_client(&client_store.info().ed25519_pub_hex).unwrap());
    let revoked = direct_connect(&client_store, &single_ep, None, false, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(revoked.ok && !revoked.accepted && revoked.reason.as_deref() == Some("device_id_pubkey_mismatch"));

    // 6. Lightweight probe_host reports online while host runs, and offline after host stops
    let probe_up = super::client::probe_host(&client_store, &single_ep, 1000);
    assert!(probe_up.online && probe_up.spki_match && probe_up.rtt_ms.is_some());

    host.stop();

    let probe_down = super::client::probe_host(&client_store, &single_ep, 350);
    assert!(!probe_down.online && probe_down.rtt_ms.is_none());
    let _ = fs::remove_dir_all(&host_dir);
    let _ = fs::remove_dir_all(&client_dir);
}

#[test]
fn temporary_assist_keeps_tofu_pin_without_granting_unattended() {
    let (host_dir, host_store) = tmp_store("assist-host");
    let (client_dir, client_store) = tmp_store("assist-client");
    let mut prefs = host_store.snapshot().unwrap().preferences;
    prefs.allow_remote_assist = true;
    host_store.update_preferences(prefs).unwrap();

    let host = KfrCoreHostHandle::start(
        Arc::clone(&host_store),
        "127.0.0.1:0".parse().unwrap(),
        "Host".into(),
        DevicePlatform::Windows,
        "135790",
        1280,
        720,
        60,
        HostMediaCapabilities::from_mask(0x03, 60, 5),
        SessionPermissions::ALL,
        None,
        None,
        SendCtx(null_mut()),
    )
    .unwrap();
    let ep = host.local_addr().to_string();

    let assist = direct_connect(&client_store, &ep, Some("135790"), false, "Helper", DevicePlatform::Macos, 4000);
    assert!(assist.ok && assist.accepted && !assist.paired);
    assert!(host_store.snapshot().unwrap().paired_clients.is_empty());
    // TOFU pin retained in unified store without adding to saved_hosts!
    let snapshot = client_store.snapshot().unwrap();
    assert!(snapshot.saved_hosts.is_empty());
    let device_id = device_id_from_spki_hex(&host_store.info().spki_sha256_hex).unwrap();
    assert_eq!(assist.device_id, device_id);
    assert_eq!(snapshot.endpoint_index.get(&ep), Some(&device_id));
    assert_eq!(snapshot.tofu_pins.get(&device_id), Some(&assist.spki_sha256_hex));
    assert!(!snapshot.tofu_pins.contains_key(&ep));
    assert!(client_store.resolve_stored_pin(&ep).unwrap().is_some());
    assert_eq!(client_store.resolve_stored_pin(&ep).unwrap(), client_store.resolve_stored_pin(&device_id).unwrap());

    let retry = direct_connect(&client_store, &ep, None, false, "Helper", DevicePlatform::Macos, 4000);
    assert!(retry.ok && !retry.accepted && retry.reason.as_deref() == Some("device_id_pubkey_mismatch"));

    host.stop();
    let _ = fs::remove_dir_all(&host_dir);
    let _ = fs::remove_dir_all(&client_dir);
}

/// Regression test for the host-side permission bypass: a view-only session must never reach
/// the native input injector, audio must be refused, and a live grant must take effect on the
/// very next packet without reconnecting.
#[test]
fn view_only_session_cannot_inject_input_until_permission_is_granted_live() {
    let (host_dir, host_store) = tmp_store("perm-host");
    let (client_dir, client_store) = tmp_store("perm-client");

    let mut prefs = host_store.snapshot().unwrap().preferences;
    prefs.allow_remote_assist = true;
    prefs.allow_unattended_paired = true;
    host_store.update_preferences(prefs).unwrap();

    struct HostInputCtx {
        inputs: AtomicUsize,
    }
    extern "C" fn on_host_input(ctx: *mut c_void, _t: u8, _a: i32, _b: i32, _c: i32, _d: i32) {
        if ctx.is_null() {
            return;
        }
        unsafe { &*(ctx as *const HostInputCtx) }
            .inputs
            .fetch_add(1, Ordering::SeqCst);
    }
    struct ClientStateCtx {
        connected: AtomicBool,
    }
    extern "C" fn on_client_state(ctx: *mut c_void, state: u8, _detail: *const c_char) {
        if state != 2 || ctx.is_null() {
            return;
        }
        unsafe { &*(ctx as *const ClientStateCtx) }
            .connected
            .store(true, Ordering::SeqCst);
    }

    let host_ctx = Box::new(HostInputCtx {
        inputs: AtomicUsize::new(0),
    });
    let host = KfrCoreHostHandle::start(
        Arc::clone(&host_store),
        "127.0.0.1:0".parse().unwrap(),
        "ViewOnlyHost".into(),
        DevicePlatform::Macos,
        "112233",
        1280,
        720,
        60,
        HostMediaCapabilities::from_mask(0x03, 60, 5),
        SessionPermissions::VIEW,
        Some(on_host_input),
        None,
        SendCtx((&*host_ctx as *const HostInputCtx) as *mut c_void),
    )
    .unwrap();
    let endpoint = host.local_addr().to_string();
    assert_eq!(host.permissions(), SessionPermissions::VIEW);

    let paired = direct_connect(
        &client_store,
        &endpoint,
        Some("112233"),
        true,
        "Viewer",
        DevicePlatform::Windows,
        4000,
    );
    assert!(paired.ok && paired.accepted);
    let sid = paired.session_id.clone().unwrap();

    let client_ctx = Box::new(ClientStateCtx {
        connected: AtomicBool::new(false),
    });
    let ep_c = CString::new(paired.media_endpoint.as_str()).unwrap();
    let pin_c = CString::new(paired.spki_sha256_hex.as_str()).unwrap();
    let sid_c = CString::new(sid.as_str()).unwrap();
    let client = unsafe {
        kfr_core_media_client_connect(
            ep_c.as_ptr(),
            pin_c.as_ptr(),
            sid_c.as_ptr(),
            1280,
            720,
            60,
            8_000,
            0x03,
            1,
            1,
            5,
            1,
            None,
            Some(on_client_state),
            (&*client_ctx as *const ClientStateCtx) as *mut c_void,
        )
    };
    assert!(!client.is_null());
    for _ in 0..100 {
        if client_ctx.connected.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        client_ctx.connected.load(Ordering::SeqCst),
        "media handshake must succeed even for a view-only session"
    );
    // The host must report the restricted bitmap to the controller.
    assert_eq!(
        unsafe { super::media::kfr_core_media_client_granted_permissions(client) },
        SessionPermissions::VIEW.0
    );

    // 1. A malicious or modified client injects keystrokes anyway: the host must drop them.
    for _ in 0..5 {
        let rc = unsafe { super::media::kfr_core_media_client_send_input(client, 0x05, 0x1E, 1, 0, 0) };
        assert_eq!(rc, 0, "the datagram still leaves the client; the host is the gate");
    }
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        host_ctx.inputs.load(Ordering::SeqCst),
        0,
        "view-only session must never reach the native input injector"
    );
    let (denied_input, _, _) = host.permission_denials();
    assert!(
        denied_input >= 5,
        "each dropped input packet must be counted, got {denied_input}"
    );

    // 2. Audio is refused with a distinct error while the AUDIO capability is missing.
    let pcm = vec![0i16; 960];
    assert_eq!(
        host.send_audio_pcm16(1_000, &pcm),
        -9,
        "audio must be denied without the AUDIO capability"
    );

    let clipboard = r#"{"type":"clipboard_text","seq":1,"text":"example"}"#;
    let image = r#"{"type":"clipboard_image","seq":2,"mime":"image/png","width":1,"height":1,"data_base64":""}"#;
    assert_eq!(host.send_control_json(clipboard), -11);
    assert_eq!(host.send_control_json(image), -11);
    struct PermissionCtx { client: *mut super::media::KfrMediaClientHandle, observed: AtomicUsize }
    extern "C" fn on_permission(ctx: *mut c_void, json: *const c_char) {
        let ctx = unsafe { &*ctx.cast::<PermissionCtx>() };
        let json = unsafe { std::ffi::CStr::from_ptr(json) }.to_bytes();
        if let Ok(kfr_protocol::extensions::media::SessionControlMsg::SessionPermissions { permissions }) = serde_json::from_slice(json) {
            let current = unsafe { super::media::kfr_core_media_client_granted_permissions(ctx.client) };
            ctx.observed.store(if current == permissions.0 { usize::from(current) } else { usize::MAX }, Ordering::SeqCst);
        }
    }
    let permission_ctx = Box::new(PermissionCtx { client, observed: AtomicUsize::new(0) });
    assert_eq!(unsafe { crate::media_control::kfr_core_media_client_set_control_callback(client, Some(on_permission), (&*permission_ctx as *const PermissionCtx).cast_mut().cast()) }, 0);
    let wait_permissions = |expected: SessionPermissions| {
        for _ in 0..100 {
            if permission_ctx.observed.load(Ordering::SeqCst) == usize::from(expected.0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(permission_ctx.observed.load(Ordering::SeqCst), usize::from(expected.0));
        assert_eq!(unsafe { super::media::kfr_core_media_client_granted_permissions(client) }, expected.0);
    };
    // 3. Granting control live must take effect on the next packet, no reconnect.
    let revoked = host.set_permissions(SessionPermissions::ALL);
    wait_permissions(SessionPermissions::ALL);
    assert_eq!(host.send_control_json(clipboard), 0);
    assert_eq!(host.send_control_json(image), 0);
    assert_eq!(revoked, SessionPermissions::NONE, "a grant revokes nothing");
    for _ in 0..5 {
        unsafe { super::media::kfr_core_media_client_send_input(client, 0x05, 0x1E, 1, 0, 0) };
    }
    for _ in 0..100 {
        if host_ctx.inputs.load(Ordering::SeqCst) >= 5 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        host_ctx.inputs.load(Ordering::SeqCst) >= 5,
        "live grant must let input through immediately"
    );
    assert_eq!(host.send_audio_pcm16(2_000, &pcm), 1, "audio is one 10 ms packet");

    // 4. Revoking again stops the next packet and reports what was lost.
    let revoked = host.set_permissions(SessionPermissions::VIEW);
    wait_permissions(SessionPermissions::VIEW);
    assert_eq!(host.send_control_json(clipboard), -11);
    assert_eq!(host.send_control_json(image), -11);
    assert!(revoked.grants(SessionPermissions::INPUT));
    let before = host_ctx.inputs.load(Ordering::SeqCst);
    for _ in 0..5 {
        unsafe { super::media::kfr_core_media_client_send_input(client, 0x05, 0x1E, 1, 0, 0) };
    }
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        host_ctx.inputs.load(Ordering::SeqCst),
        before,
        "revocation must apply to the next packet"
    );

    unsafe { super::media::kfr_core_media_client_disconnect(client) };
    host.stop();
    let _ = fs::remove_dir_all(&host_dir);
    let _ = fs::remove_dir_all(&client_dir);
}
