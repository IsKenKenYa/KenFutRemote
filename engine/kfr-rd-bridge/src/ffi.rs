use std::{
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
};

use serde_json::{Value, json};

use crate::{config, rpc, session};

pub type EventCallback = unsafe extern "C" fn(*const c_char, *mut c_void);
pub type VideoCallback =
    unsafe extern "C" fn(u64, i32, *const u8, usize, u32, u32, u64, u64, *mut c_void);

pub(crate) const INVALID: i32 = -1;
pub(crate) const UNAVAILABLE: i32 = -2;
const PANIC: i32 = -3;

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_abi_version() -> u32 {
    boundary(0, || 1)
}

/// # Safety
/// `directory` must be null or point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_init(directory: *const c_char) -> i32 {
    status(|| config::init(text(directory)?))
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_shutdown() {
    boundary((), config::shutdown);
}

/// # Safety
/// A non-null pointer must be a live string returned by this bridge.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_free_string(pointer: *mut c_char) {
    boundary((), || {
        if !pointer.is_null() {
            drop(unsafe { CString::from_raw(pointer) });
        }
    });
}

/// # Safety
/// Each non-null pointer must point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_rpc_call(
    method: *const c_char,
    parameters: *const c_char,
) -> *mut c_char {
    json_result(|| {
        let method = text(method).map_err(|_| "Invalid RPC method")?;
        let parameters = text(parameters).map_err(|_| "Invalid RPC parameters")?;
        rpc::call(method, parameters)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_set_event_callback(callback: Option<EventCallback>, context: *mut c_void) {
    boundary((), || {
        config::set_event_callback(callback, context as usize)
    });
}

/// # Safety
/// Each non-null pointer must point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_session_connect(
    peer: *const c_char,
    password: *const c_char,
    mode: i32,
) -> u64 {
    boundary(0, || {
        let result = || session::connect(text(peer)?, text(password)?, mode);
        result().unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_session_disconnect(handle: u64) {
    boundary((), || session::disconnect(handle));
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_session_stats_json(handle: u64) -> *mut c_char {
    json_result(|| {
        let session = session::get(handle).map_err(|_| "Unknown session")?;
        Ok(session.stats())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_session_set_video_callback(
    handle: u64,
    callback: Option<VideoCallback>,
    context: *mut c_void,
) {
    boundary((), || {
        if let Ok(session) = session::get(handle) {
            session.set_video_callback(callback, context as usize);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_session_set_fps(handle: u64, fps: u32) -> i32 {
    status(|| session::get(handle)?.set_fps(fps))
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_session_switch_display(handle: u64, display: u32) -> i32 {
    status(|| session::get(handle)?.switch_display(display))
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_session_set_privacy_mode(handle: u64, enabled: i32) -> i32 {
    status(|| session::get(handle)?.set_privacy_mode(boolean(enabled)?))
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_session_set_audio_mute(handle: u64, muted: i32) -> i32 {
    status(|| session::get(handle)?.set_audio_mute(boolean(muted)?))
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_session_send_sas(handle: u64) -> i32 {
    status(|| session::get(handle)?.send_sas())
}

/// # Safety
/// `input` must be null or point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_session_send_input_json(handle: u64, input: *const c_char) -> i32 {
    status(|| session::get(handle)?.send_input(text(input)?))
}

/// # Safety
/// `paths` must be null or point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_session_send_files_json(handle: u64, paths: *const c_char) -> i32 {
    status(|| session::get(handle)?.send_files(text(paths)?))
}

pub(crate) fn boundary<T>(fallback: T, work: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(fallback)
}

fn status(work: impl FnOnce() -> Result<(), i32>) -> i32 {
    boundary(PANIC, || work().map_or_else(|code| code, |()| 0))
}

fn json_result(work: impl FnOnce() -> Result<Value, &'static str>) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let json = work().unwrap_or_else(|error| json!({"ok": false, "error": error}));
        CString::new(json.to_string()).map_or_else(|_| std::ptr::null_mut(), CString::into_raw)
    }));
    result.unwrap_or_else(|_| {
        c"{\"ok\":false,\"error\":\"Bridge operation failed\"}"
            .to_owned()
            .into_raw()
    })
}

fn boolean(value: i32) -> Result<bool, i32> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(INVALID),
    }
}

fn text<'a>(pointer: *const c_char) -> Result<&'a str, i32> {
    if pointer.is_null() {
        return Err(INVALID);
    }
    unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .map_err(|_| INVALID)
}
