use std::ffi::{CString, c_char, c_void};
use std::fs;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kfr_protocol::auth::DevicePlatform;

use crate::media_c_api::{SendCtx, kfr_media_client_connect, kfr_media_client_disconnect};
use crate::store::KfrStateStore;

use super::auth::AssistCodePolicy;
use super::client::direct_connect;
use super::host::KfrCoreHostHandle;

fn tmp_store(label: &str) -> (PathBuf, Arc<KfrStateStore>) {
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
        0x03,
        None,
        None,
        SendCtx(null_mut()),
    )
    .unwrap();
    let single_ep = host.local_addr().to_string();

    // 1. Before pairing, zero-code attempt is rejected
    let pre = direct_connect(&client_store, &single_ep, None, false, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(pre.ok && !pre.accepted && pre.needs_passcode);
    assert_eq!(pre.reason.as_deref(), Some("unpaired_client"));

    // 2. First-time 6-digit pairing on single port
    let paired = direct_connect(&client_store, &single_ep, Some("246810"), true, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(paired.ok && paired.accepted && paired.paired);
    assert_eq!(paired.media_endpoint, single_ep); // EXACT same port!

    // 3. Turn OFF temporary assist -> paired unattended reconnect MUST STILL succeed with ZERO code!
    host.set_assist_config(false, true, AssistCodePolicy::TempOnly, None, None).unwrap();
    let unatt = direct_connect(&client_store, &single_ep, None, false, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(unatt.ok && unatt.accepted && unatt.paired);
    assert_eq!(unatt.media_endpoint, single_ep);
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
        kfr_media_client_connect(
            ep_c.as_ptr(), pin_c.as_ptr(), sid_c.as_ptr(),
            1920, 1080, 60, 12_000, 0x03, 1,
            Some(on_frame), Some(on_state), (&*cctx as *const ClientCtx) as *mut c_void,
        )
    };
    assert!(!ch.is_null());
    for _ in 0..50 {
        if cctx.connected.load(Ordering::SeqCst) { break; }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cctx.connected.load(Ordering::SeqCst));
    assert_eq!(host.send_frame(1, 1000, 2, 1, 1920, 1080, &[0, 0, 0, 1, 0x67, 0x42]), 0);
    for _ in 0..50 {
        if cctx.frames.load(Ordering::SeqCst) > 0 { break; }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cctx.frames.load(Ordering::SeqCst) >= 1);
    unsafe { kfr_media_client_disconnect(ch) };

    // 5. Revoke -> immediately rejected
    assert!(host_store.revoke_paired_client(&client_store.info().ed25519_pub_hex).unwrap());
    let revoked = direct_connect(&client_store, &single_ep, None, false, "Mac-mini", DevicePlatform::Macos, 4000);
    assert!(revoked.ok && !revoked.accepted && revoked.reason.as_deref() == Some("unpaired_client"));

    host.stop();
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
        0x03,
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
    assert!(client_store.snapshot().unwrap().saved_hosts.is_empty());
    assert!(client_store.resolve_stored_pin(&ep).unwrap().is_some());

    let retry = direct_connect(&client_store, &ep, None, false, "Helper", DevicePlatform::Macos, 4000);
    assert!(retry.ok && !retry.accepted && retry.reason.as_deref() == Some("unpaired_client"));

    host.stop();
    let _ = fs::remove_dir_all(&host_dir);
    let _ = fs::remove_dir_all(&client_dir);
}
