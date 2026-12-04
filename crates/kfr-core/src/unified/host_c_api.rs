//! Exported C ABI for the single-port (`:52888`) unified host.

use std::ffi::{c_char, c_void};
use std::net::SocketAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::Arc;

use kfr_protocol::extensions::media::{HostMediaCapabilities, SessionPermissions};

use crate::media_control::KfrMediaControlCb;

use super::auth::{AssistCodePolicy, decode_platform};
use super::c_api::{KfrCoreStoreHandle, cstr_to_str, to_owned_c_string, write_err_out};
use super::host::KfrCoreHostHandle;
use super::media::{KfrMediaHostSessionCb, KfrMediaInputCb, SendCtx};

/// Starts the single-port (`:52888`), single-cert unified host (auth/pairing + E2EE media).
///
/// # Safety
/// Non-null string pointers must be valid UTF-8. `user_ctx` must outlive `kfr_core_host_stop`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn kfr_core_host_start(
    store: *mut KfrCoreStoreHandle,
    bind_addr: *const c_char,
    display_name: *const c_char,
    platform_code: u8,
    temp_passcode: *const c_char,
    native_w: u32,
    native_h: u32,
    max_fps: u16,
    codecs_mask: u8,
    permissions: u16,
    static_fps: u16,
    on_input: Option<KfrMediaInputCb>,
    on_session: Option<KfrMediaHostSessionCb>,
    user_ctx: *mut c_void,
    err_out: *mut *mut c_char,
) -> *mut KfrCoreHostHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store_ref) = (unsafe { store.as_ref() }) else {
            write_err_out(err_out, "null store handle".into());
            return null_mut();
        };
        let bind_s = unsafe { cstr_to_str(bind_addr) }.unwrap_or("0.0.0.0:52888");
        let name_s = unsafe { cstr_to_str(display_name) }.unwrap_or("");
        let pass_s = unsafe { cstr_to_str(temp_passcode) }.unwrap_or("");

        let Ok(addr) = bind_s.parse::<SocketAddr>() else {
            write_err_out(err_out, format!("invalid bind_addr '{bind_s}'"));
            return null_mut();
        };

        let capabilities = HostMediaCapabilities::from_mask(
            codecs_mask,
            max_fps,
            if static_fps == 0 { 5 } else { static_fps },
        );
        // A zero argument means "use whatever the user last saved", so the native shell can pass
        // the sentinel instead of duplicating defaults in C#/Swift.
        let prefs = store_ref
            .inner
            .snapshot()
            .map(|snap| snap.preferences)
            .unwrap_or_default();
        let effective_static_fps = if static_fps == 0 {
            prefs.static_fps
        } else {
            static_fps
        };
        let effective_permissions = if permissions == 0 {
            prefs.host_permissions
        } else {
            permissions
        };
        let capabilities = HostMediaCapabilities {
            default_static_fps: capabilities.default_static_fps.min(
                effective_static_fps.clamp(1, 15),
            ),
            ..capabilities
        };
        let granted = SessionPermissions(effective_permissions);

        match KfrCoreHostHandle::start(
            Arc::clone(&store_ref.inner),
            addr,
            name_s.to_owned(),
            decode_platform(platform_code),
            pass_s,
            native_w,
            native_h,
            max_fps,
            capabilities,
            granted,
            on_input,
            on_session,
            SendCtx(user_ctx),
        ) {
            Ok(host) => Box::into_raw(Box::new(host)),
            Err(err) => {
                write_err_out(err_out, err.to_string());
                null_mut()
            }
        }
    }))
    .unwrap_or(null_mut())
}

/// Replaces the capability bitmap granted to remote sessions; revocations apply immediately.
///
/// # Safety
/// `host` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_set_permissions(
    host: *mut KfrCoreHostHandle,
    permissions: u16,
) -> u16 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return 0;
        };
        h.set_permissions(SessionPermissions(permissions)).0
    }))
    .unwrap_or(0)
}

/// Returns the capability bitmap currently granted to remote sessions, or 0 on a NULL handle.
///
/// # Safety
/// `host` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_granted_permissions(
    host: *mut KfrCoreHostHandle,
) -> u16 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return 0;
        };
        h.permissions().0
    }))
    .unwrap_or(0)
}

/// Returns the negotiated-capable media profile as JSON, or NULL on a NULL handle.
///
/// # Safety
/// `host` must be live. Free the result with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_capabilities_json(
    host: *mut KfrCoreHostHandle,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return null_mut();
        };
        serde_json::to_string(h.capabilities())
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// Applies `config/kfr-policy.default.json` to the platform-probed capability mask and returns
/// the resulting `HostMediaCapabilities` JSON, so the policy table really drives codec selection.
///
/// # Safety
/// Non-null string pointers must be valid UTF-8. Free the result with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_policy_capabilities_json(
    role_code: u8,
    platform: *const c_char,
    gpu_name: *const c_char,
    os_version: *const c_char,
    codecs_mask: u8,
    max_fps: u16,
    static_fps: u16,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let role = match role_code {
            1 => "client",
            2 => "any",
            _ => "host",
        };
        let platform_s = unsafe { cstr_to_str(platform) }.unwrap_or("");
        let gpu_s = unsafe { cstr_to_str(gpu_name) }.unwrap_or("");
        let os_s = unsafe { cstr_to_str(os_version) }.unwrap_or("");
        let verdict = crate::policy::evaluate_default_policy_for_os(role, platform_s, gpu_s, os_s);
        let caps = HostMediaCapabilities::from_mask(codecs_mask, max_fps, static_fps).apply_policy(
            &verdict.disable_codecs,
            verdict.disable_chroma_444,
            verdict.disable_hdr,
            verdict.max_fps,
        );
        serde_json::to_string(&caps)
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `host` must be live; string pointers must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_authorize_relay_session(
    host: *mut KfrCoreHostHandle,
    session_id: *const c_char,
    client_device_id: *const c_char,
    client_ed25519_pub_hex: *const c_char,
) -> i32 {
    unsafe {
        kfr_core_host_authorize_relay_session_scoped(
            host,
            session_id,
            client_device_id,
            client_ed25519_pub_hex,
            SessionPermissions::ALL.0,
        )
    }
}

/// # Safety
/// `host` must be live; string pointers must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_authorize_relay_session_scoped(
    host: *mut KfrCoreHostHandle,
    session_id: *const c_char,
    client_device_id: *const c_char,
    client_ed25519_pub_hex: *const c_char,
    max_permissions: u16,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        let (Some(sid), Some(cid), Some(pub_hex)) = (
            unsafe { cstr_to_str(session_id) },
            unsafe { cstr_to_str(client_device_id) },
            unsafe { cstr_to_str(client_ed25519_pub_hex) },
        ) else {
            return -6;
        };
        h.authorize_relay_session_with_permissions(
            sid,
            cid,
            pub_hex,
            SessionPermissions(max_permissions),
        )
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live; passcode pointers may be NULL to keep unchanged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_set_assist_config(
    host: *mut KfrCoreHostHandle,
    allow_remote_assist: u8,
    allow_unattended_paired: u8,
    policy_code: u8,
    temp_passcode: *const c_char,
    custom_passcode: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        let temp = unsafe { cstr_to_str(temp_passcode) };
        let custom = unsafe { cstr_to_str(custom_passcode) };
        match h.set_assist_config(
            allow_remote_assist != 0,
            allow_unattended_paired != 0,
            AssistCodePolicy::from_code(policy_code),
            temp,
            custom,
        ) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live and `payload_ptr` must point to `payload_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_send_frame(
    host: *mut KfrCoreHostHandle,
    frame_id: u64,
    pts_us: u64,
    codec: u8,
    flags: u8,
    width: u16,
    height: u16,
    payload_ptr: *const u8,
    payload_len: u32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        if payload_ptr.is_null() || payload_len == 0 {
            return -6;
        }
        let bytes = unsafe { std::slice::from_raw_parts(payload_ptr, payload_len as usize) };
        h.send_frame(frame_id, pts_us, codec, flags, width, height, bytes)
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live; `payload_ptr` must be valid for `payload_len` bytes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn kfr_core_host_send_frame_timed(
    host: *mut KfrCoreHostHandle,
    frame_id: u64,
    pts_us: u64,
    codec: u8,
    flags: u8,
    width: u16,
    height: u16,
    payload_ptr: *const u8,
    payload_len: u32,
    capture_start_us: u64,
    capture_done_us: u64,
    encode_start_us: u64,
    encode_done_us: u64,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        if payload_ptr.is_null() || payload_len == 0 {
            return -6;
        }
        let bytes = unsafe { std::slice::from_raw_parts(payload_ptr, payload_len as usize) };
        h.send_frame_timed(
            frame_id,
            pts_us,
            codec,
            flags,
            width,
            height,
            bytes,
            capture_start_us,
            capture_done_us,
            encode_start_us,
            encode_done_us,
        )
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live; free the returned string with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_timing_json(
    host: *mut KfrCoreHostHandle,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return null_mut();
        };
        to_owned_c_string(h.timing_json())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `host` must be live; `user_ctx` must remain valid until `kfr_core_host_stop` returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_set_control_callback(
    host: *mut KfrCoreHostHandle,
    on_control: Option<KfrMediaControlCb>,
    user_ctx: *mut c_void,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        h.set_control_callback(on_control, SendCtx(user_ctx));
        0
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live and `json_utf8` must be a valid NUL-terminated `SessionControlMsg` JSON string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_send_control_json(
    host: *mut KfrCoreHostHandle,
    json_utf8: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        let Some(json_s) = (unsafe { cstr_to_str(json_utf8) }) else {
            return -2;
        };
        h.send_control_json(json_s)
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live and `pcm16_ptr` must point to `sample_count` readable interleaved stereo i16 samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_send_audio_pcm16(
    host: *mut KfrCoreHostHandle,
    timestamp_us: u64,
    pcm16_ptr: *const i16,
    sample_count: u32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        if pcm16_ptr.is_null() || sample_count < 2 {
            return -6;
        }
        let samples = unsafe { std::slice::from_raw_parts(pcm16_ptr, sample_count as usize) };
        h.send_audio_pcm16(timestamp_us, samples)
    }))
    .unwrap_or(-99)
}

/// Re-installs the host Opus encoder at a new target bitrate. Returns 0 on success.
///
/// # Safety
/// `host` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_set_audio_bitrate(
    host: *mut KfrCoreHostHandle,
    bitrate_bps: u32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        if bitrate_bps < 6_000 || bitrate_bps > 510_000 {
            return -2;
        }
        match h.set_audio_bitrate(bitrate_bps) {
            Ok(()) => 0,
            Err(_) => -3,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live. Free returned string with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_status_json(host: *mut KfrCoreHostHandle) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return null_mut();
        };
        serde_json::to_string(&h.status())
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `host` must come from `kfr_core_host_start` and be stopped once with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_stop(host: *mut KfrCoreHostHandle) {
    if host.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        unsafe { Box::from_raw(host) }.stop();
    }));
}
