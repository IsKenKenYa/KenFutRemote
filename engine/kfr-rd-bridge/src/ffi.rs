use std::{
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
};

use librustdesk::embedded_cm::{self, IncomingControl, IncomingControlError};
use serde_json::{Value, json};

use crate::{config, rpc, session};

pub use crate::input::{KfrRdInputEvent, KfrRdInputEventKind};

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
        Ok::<_, &'static str>(session.stats())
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
/// When count is nonzero, events must point to count initialized, readable events
/// that remain valid until this function returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_session_send_input_events(
    handle: u64,
    events: *const KfrRdInputEvent,
    count: usize,
) -> i32 {
    status(|| {
        if count == 0 {
            return Ok(());
        }
        if events.is_null()
            || !events.is_aligned()
            || count > isize::MAX as usize / size_of::<KfrRdInputEvent>()
        {
            return Err(INVALID);
        }
        let events = unsafe { std::slice::from_raw_parts(events, count) };
        crate::input::validate_batch(events)?;
        session::get(handle)?.send_input_events(events)
    })
}

/// # Safety
/// `paths` must be null or point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_session_send_files_json(handle: u64, paths: *const c_char) -> i32 {
    status(|| session::get(handle)?.send_files(text(paths)?))
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_incoming_accept(conn_id: u32) -> i32 {
    status(|| incoming_control(conn_id, IncomingControl::Accept))
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_incoming_reject(conn_id: u32) -> i32 {
    status(|| incoming_control(conn_id, IncomingControl::Reject))
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_rd_incoming_disconnect(conn_id: u32) -> i32 {
    status(|| incoming_control(conn_id, IncomingControl::Disconnect))
}

/// # Safety
/// `code_utf8` must be null or point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_session_submit_2fa(
    handle: u64,
    code_utf8: *const c_char,
    trust_device: i32,
) -> i32 {
    status(|| session::get(handle)?.submit_2fa(text(code_utf8)?, boolean(trust_device)?))
}

/// # Safety
/// Each non-null pointer must point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_session_fs_call(
    handle: u64,
    op_utf8: *const c_char,
    params_json_utf8: *const c_char,
) -> *mut c_char {
    json_result(|| {
        let op = text(op_utf8).map_err(|_| "Invalid file operation")?;
        let parameters = text(params_json_utf8).map_err(|_| "Invalid file parameters")?;
        session::get(handle)
            .map_err(|_| "Unknown session")?
            .fs_call(op, parameters)
            .map_err(|code| match code {
                INVALID => "Invalid file operation or parameters",
                _ => "File operations are unavailable for this session",
            })
    })
}

/// # Safety
/// Each non-null pointer must point to a valid, NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_rd_session_terminal_call(
    handle: u64,
    op_utf8: *const c_char,
    params_json_utf8: *const c_char,
) -> i32 {
    status(|| session::get(handle)?.terminal_call(text(op_utf8)?, text(params_json_utf8)?))
}

pub(crate) fn boundary<T>(fallback: T, work: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(fallback)
}

fn incoming_control(conn_id: u32, command: IncomingControl) -> Result<(), i32> {
    embedded_cm::control(conn_id, command).map_err(|error| match error {
        IncomingControlError::InvalidConnection => INVALID,
        IncomingControlError::Unavailable => UNAVAILABLE,
    })
}

fn status(work: impl FnOnce() -> Result<(), i32>) -> i32 {
    boundary(PANIC, || work().map_or_else(|code| code, |()| 0))
}

fn json_result<E: ToString>(work: impl FnOnce() -> Result<Value, E>) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let json = work().unwrap_or_else(|error| json!({"ok": false, "error": error.to_string()}));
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
