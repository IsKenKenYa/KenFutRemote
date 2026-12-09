use std::{
    ffi::{CStr, CString, c_char, c_void},
    net::SocketAddr,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    ptr::null_mut,
    time::Instant,
};

use bytes::Bytes;
use kfr_protocol::extensions::media::{DatagramPacket, HostMediaCapabilities, SessionPermissions};

use crate::{
    e2ee::E2eeChannel,
    store::decode_hex_fixed,
    unified::{auth::AuthorizedSession, c_api::KfrCoreStoreHandle, host::KfrCoreHostHandle},
};

use super::{
    ClientMediaPreferences, E2EE_DATAGRAM_AAD, KfrMediaClientHandle, KfrMediaClientStateCb,
    KfrMediaFrameCb, KfrMediaHostHandle, KfrMediaHostSessionCb, KfrMediaInputCb,
    MAX_AUTHORIZED_SESSIONS, MediaIdentity, SESSION_TOKEN_TTL, SendCtx,
    ffi_timing::kfr_core_media_host_send_frame_timed, media_runtime, parse_spki_hex,
    record_media_identity,
    relay::{INPUT_CHANNEL, RelayAddress, RelayParams, RelayTrust, wrap_relay_datagram},
};

unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

/// # Safety
/// String pointers must be valid NUL-terminated UTF-8 strings for the duration of this call.
/// `user_ctx` must remain valid until `kfr_core_media_host_stop` returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_host_start(
    bind_addr: *const c_char,
    cert_pem_path: *const c_char,
    key_pem_path: *const c_char,
    native_w: u32,
    native_h: u32,
    max_fps: u16,
    codecs_mask: u8,
    on_input: Option<KfrMediaInputCb>,
    on_session: Option<KfrMediaHostSessionCb>,
    user_ctx: *mut c_void,
) -> *mut KfrMediaHostHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(bind_s), Some(cert_s), Some(key_s)) = (
            unsafe { cstr_to_str(bind_addr) },
            unsafe { cstr_to_str(cert_pem_path) },
            unsafe { cstr_to_str(key_pem_path) },
        ) else {
            return null_mut();
        };
        let Ok(addr) = bind_s.parse::<SocketAddr>() else {
            return null_mut();
        };
        match KfrMediaHostHandle::start(
            addr,
            (Path::new(cert_s), Path::new(key_s)),
            (native_w, native_h, max_fps),
            HostMediaCapabilities::from_mask(codecs_mask, max_fps, 5),
            on_input,
            on_session,
            SendCtx(user_ctx),
        ) {
            Ok(host) => Box::into_raw(Box::new(host)),
            Err(_) => null_mut(),
        }
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be a live handle returned by `kfr_core_media_host_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_host_authorize_session(
    handle: *mut KfrMediaHostHandle,
    session_id: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(host) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(sid) = (unsafe { cstr_to_str(session_id) }) else {
            return -2;
        };
        if sid.is_empty() || sid.len() > 128 {
            return -2;
        }
        let Ok(mut map) = host.authorized.lock() else {
            return -3;
        };
        let now = Instant::now();
        map.retain(|_, session| session.expires > now);
        if map.len() >= MAX_AUTHORIZED_SESSIONS
            && let Some(oldest_key) = map.iter().min_by_key(|(_, session)| session.expires).map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
        map.insert(
            sid.to_owned(),
            AuthorizedSession {
                client_device_id: "unknown".into(),
                client_ed25519_pub_hex: None,
                paired: false,
                max_permissions: SessionPermissions::ALL,
                expires: now + SESSION_TOKEN_TTL,
            },
        );
        0
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `payload_ptr` must point to `payload_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_host_send_frame(
    handle: *mut KfrMediaHostHandle,
    frame_id: u64,
    pts_us: u64,
    codec: u8,
    flags: u8,
    width: u16,
    height: u16,
    payload_ptr: *const u8,
    payload_len: u32,
) -> i32 {
    unsafe {
        kfr_core_media_host_send_frame_timed(
            handle,
            frame_id,
            pts_us,
            codec,
            flags,
            width,
            height,
            payload_ptr,
            payload_len,
            0,
            0,
            0,
            0,
        )
    }
}

/// # Safety
/// `handle` must come from `kfr_core_media_host_start` and be stopped once with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_host_stop(handle: *mut KfrMediaHostHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let host = unsafe { Box::from_raw(handle) };
        host.shutdown.notify_one();
        if let Ok(mut guard) = host.worker.lock()
            && let Some(join) = guard.take()
            && let Ok(rt) = media_runtime()
        {
            let _ = rt.block_on(join);
        }
    }));
}

/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 strings. `user_ctx` must remain valid
/// until `kfr_core_media_client_disconnect` returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_connect(
    endpoint_addr: *const c_char,
    spki_pin_hex: *const c_char,
    session_id: *const c_char,
    pref_w: u32,
    pref_h: u32,
    pref_fps: u16,
    bitrate_kbps: u32,
    codecs_mask: u8,
    allow_chroma_444: u8,
    allow_hdr10: u8,
    static_fps: u16,
    enable_e2ee: u8,
    on_frame: Option<KfrMediaFrameCb>,
    on_state: Option<KfrMediaClientStateCb>,
    user_ctx: *mut c_void,
) -> *mut KfrMediaClientHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep_s), Some(pin_s), Some(sid_s)) = (
            unsafe { cstr_to_str(endpoint_addr) },
            unsafe { cstr_to_str(spki_pin_hex) },
            unsafe { cstr_to_str(session_id) },
        ) else {
            return null_mut();
        };
        let Ok(addr) = ep_s.parse::<SocketAddr>() else {
            return null_mut();
        };
        let Ok(pin) = parse_spki_hex(pin_s) else {
            return null_mut();
        };
        if sid_s.is_empty() || sid_s.len() > 128 {
            return null_mut();
        }
        let prefs = ClientMediaPreferences {
            preferred_width: pref_w,
            preferred_height: pref_h,
            preferred_fps: pref_fps,
            static_fps: if static_fps == 0 { 5 } else { static_fps },
            bitrate_kbps,
            codecs_mask,
            allow_chroma_444: allow_chroma_444 != 0,
            allow_hdr10: allow_hdr10 != 0,
        };
        match KfrMediaClientHandle::connect(
            addr,
            pin,
            None,
            sid_s.to_owned(),
            prefs,
            enable_e2ee != 0,
            on_frame,
            on_state,
            SendCtx(user_ctx),
        ) {
            Ok(client) => Box::into_raw(Box::new(client)),
            Err(_) => null_mut(),
        }
    }))
    .unwrap_or(null_mut())
}

unsafe fn relay_params(
    addr: *const c_char,
    ticket: *const c_char,
    pin: *const c_char,
) -> Option<RelayParams> {
    let address = unsafe { cstr_to_str(addr) }?;
    let addr = if address.starts_with("wss://") {
        RelayAddress::Derp(address.to_owned())
    } else {
        let addr: SocketAddr = address.parse().ok()?;
        if addr.port() == 0 || addr.ip().is_unspecified() {
            return None;
        }
        RelayAddress::Quic(addr)
    };
    let ticket = unsafe { cstr_to_str(ticket) }?;
    let pin = parse_spki_hex(unsafe { cstr_to_str(pin) }?).ok()?;
    if ticket.len() != 64 || !ticket.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(RelayParams { addr, ticket_id: ticket.to_owned(), trust: RelayTrust::PinnedSpki(pin) })
}

/// 为仅通过中转建立的媒体会话预登记本机身份与目标宿主 Ed25519 公钥。
///
/// # Safety
/// `store` must be live; string pointers must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_prepare_relay_identity(
    store: *mut KfrCoreStoreHandle,
    session_id: *const c_char,
    host_ed25519_pub_hex: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store_ref) = (unsafe { store.as_ref() }) else {
            return -1;
        };
        let (Some(sid), Some(pub_hex)) = (
            unsafe { cstr_to_str(session_id) },
            unsafe { cstr_to_str(host_ed25519_pub_hex) },
        ) else {
            return -6;
        };
        if sid.is_empty() || sid.len() > 128 || decode_hex_fixed::<32>(pub_hex).is_err() {
            return -6;
        }
        match record_media_identity(
            sid.to_owned(),
            MediaIdentity {
                local: store_ref.inner.identity(),
                host_pub_hex: Some(pub_hex.to_ascii_lowercase()),
                host_spki: [0u8; 32],
            },
        ) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// 必须与 client connect 并发调用，否则会等配对超时（-10，relay_timeout）。
///
/// # Safety
/// `host` must be live. String pointers must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_attach_relay(
    host: *mut KfrCoreHostHandle,
    relay_addr: *const c_char,
    ticket_id_hex: *const c_char,
    relay_spki_pin_hex: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(host) = (unsafe { host.as_ref() }) else { return -1 };
        let Some(relay) = (unsafe { relay_params(relay_addr, ticket_id_hex, relay_spki_pin_hex) }) else {
            return -6;
        };
        host.attach_relay(relay)
    }))
    .unwrap_or(-99)
}

/// # Safety
/// String pointers must be valid NUL-terminated UTF-8. `user_ctx` must remain valid
/// until `kfr_core_media_client_disconnect` returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_connect_relay(
    relay_addr: *const c_char,
    ticket_id_hex: *const c_char,
    relay_spki_pin_hex: *const c_char,
    session_id: *const c_char,
    pref_w: u32,
    pref_h: u32,
    pref_fps: u16,
    bitrate_kbps: u32,
    codecs_mask: u8,
    _enable_e2ee: u8,
    on_frame: Option<KfrMediaFrameCb>,
    on_state: Option<KfrMediaClientStateCb>,
    user_ctx: *mut c_void,
) -> *mut KfrMediaClientHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(relay) = (unsafe { relay_params(relay_addr, ticket_id_hex, relay_spki_pin_hex) }) else {
            return null_mut();
        };
        let Some(sid) = (unsafe { cstr_to_str(session_id) }) else { return null_mut() };
        if sid.is_empty() || sid.len() > 128 {
            return null_mut();
        }
        let prefs = ClientMediaPreferences {
            preferred_width: pref_w,
            preferred_height: pref_h,
            preferred_fps: pref_fps,
            bitrate_kbps,
            codecs_mask,
            static_fps: 5,
            allow_chroma_444: (codecs_mask & 0x08) != 0,
            allow_hdr10: (codecs_mask & 0x10) != 0,
        };
        let RelayTrust::PinnedSpki(pin) = relay.trust else { return null_mut() };
        let endpoint = match &relay.addr {
            RelayAddress::Quic(addr) => *addr,
            RelayAddress::Derp(_) => SocketAddr::from(([0, 0, 0, 0], 0)),
        };
        match KfrMediaClientHandle::connect(
            endpoint,
            pin,
            Some(relay),
            sid.to_owned(),
            prefs,
            true,
            on_frame,
            on_state,
            SendCtx(user_ctx),
        ) {
            Ok(client) => Box::into_raw(Box::new(client)),
            Err(_) => null_mut(),
        }
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must remain live during the call. Free the result with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_route_tag(handle: *mut KfrMediaClientHandle) -> *mut c_char {
    catch_unwind(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else { return null_mut() };
        let Some(route) = client.route_tag() else { return null_mut() };
        CString::new(route).map_or(null_mut(), CString::into_raw)
    }).unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be live. Free the result with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_punch_json(
    handle: *mut KfrMediaClientHandle,
) -> *mut c_char {
    catch_unwind(|| {
        let client = unsafe { handle.as_ref() }?;
        let diagnostics = serde_json::json!({
            "route": client.route_tag(),
            "punch": client.punch_diagnostics(),
        });
        CString::new(diagnostics.to_string()).ok().map(CString::into_raw)
    }).ok().flatten().unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be a live media client handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_granted_permissions(
    handle: *mut KfrMediaClientHandle,
) -> u16 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return 0;
        };
        client.granted_permissions().0
    }))
    .unwrap_or(0)
}

/// # Safety
/// `handle` must be a live media client handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_send_input(
    handle: *mut KfrMediaClientHandle,
    packet_type: u8,
    a: i32,
    b: i32,
    c: i32,
    _d: i32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let pkt = match packet_type {
            0x01 => DatagramPacket::MouseAbs {
                x_norm: a.clamp(0, 65535) as u16,
                y_norm: b.clamp(0, 65535) as u16,
            },
            0x02 => DatagramPacket::MouseRel {
                dx: a.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                dy: b.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            },
            0x03 => DatagramPacket::MouseButton {
                button: (a & 0xFF) as u8,
                pressed: b != 0,
            },
            0x04 => DatagramPacket::MouseWheel {
                dx: a.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                dy: b.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            },
            0x05 => DatagramPacket::KeyEvent {
                scancode: (a & 0xFFFF) as u16,
                pressed: b != 0,
                modifiers: (c & 0xFF) as u8,
            },
            _ => return -5,
        };
        let active = client.conn.lock().ok().and_then(|g| g.clone());
        let Some((conn, e2ee, relay_tag)) = active else {
            return -4;
        };
        let encoded = pkt.encode();
        let wire = if let Some(cipher) = e2ee.as_deref() {
            match cipher.seal_channel(E2eeChannel::Input, E2EE_DATAGRAM_AAD, &encoded) {
                Ok(ct) => ct,
                Err(_) => return -7,
            }
        } else {
            encoded
        };
        let wire = match relay_tag {
            Some(tag) => wrap_relay_datagram(tag, INPUT_CHANNEL, &wire),
            None => Bytes::from(wire),
        };
        match conn.send_datagram(wire) {
            Ok(()) => 0,
            Err(_) => -8,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be a live media client handle and be disconnected once with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_disconnect(handle: *mut KfrMediaClientHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let client = unsafe { Box::from_raw(handle) };
        client.shutdown.notify_one();
        if let Some((conn, _, _)) = client.conn.lock().ok().and_then(|g| g.clone()) {
            conn.close(0u8.into(), b"client disconnect");
        }
        if let Ok(mut guard) = client.worker.lock()
            && let Some(join) = guard.take()
            && let Ok(rt) = media_runtime()
        {
            let _ = rt.block_on(join);
        }
    }));
}
