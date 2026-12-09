use std::{
    ffi::{CString, c_char},
    panic::catch_unwind,
    ptr::null_mut,
    sync::Mutex,
};

use kfr_protocol::signal::{SIGNAL_MAX_MESSAGE, SignalMessage};
use tokio::sync::mpsc::error::TryRecvError;

use crate::{
    extensions::websocket::SignalSession, store::decode_hex_fixed, unified::c_api::cstr_to_str,
};

use super::{media_runtime, relay::RelayTrust};

pub struct KfrSignalSessionHandle(Mutex<SignalSession>);

/// # Safety
/// String pointers must be valid NUL-terminated UTF-8. `spki_pin_hex` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_signal_ws_start(
    origin: *const c_char,
    device_id: *const c_char,
    token: *const c_char,
    spki_pin_hex: *const c_char,
) -> *mut KfrSignalSessionHandle {
    catch_unwind(|| {
        let origin = unsafe { cstr_to_str(origin) }?;
        let device_id = unsafe { cstr_to_str(device_id) }?;
        let token = unsafe { cstr_to_str(token) }?;
        let trust = if spki_pin_hex.is_null() {
            None
        } else {
            let pin = unsafe { cstr_to_str(spki_pin_hex) }?;
            Some(RelayTrust::PinnedSpki(decode_hex_fixed(pin).ok()?))
        };
        let _runtime = media_runtime().ok()?.enter();
        let session =
            SignalSession::start(origin.into(), trust, device_id.into(), token.into()).ok()?;
        Some(Box::into_raw(Box::new(KfrSignalSessionHandle(Mutex::new(
            session,
        )))))
    })
    .ok()
    .flatten()
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be live. `json` must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_signal_ws_send(
    handle: *mut KfrSignalSessionHandle,
    json: *const c_char,
) -> i32 {
    catch_unwind(|| {
        let Some(handle) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(json) = (unsafe { cstr_to_str(json) }) else {
            return -6;
        };
        if json.len() > SIGNAL_MAX_MESSAGE {
            return -6;
        }
        let Ok(message) = serde_json::from_str::<SignalMessage>(json) else {
            return -6;
        };
        match handle.0.lock() {
            Ok(session) if session.try_send(&message).is_ok() => 0,
            _ => -4,
        }
    })
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `event_json` must be writable. Free a returned event with
/// `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_signal_ws_poll(
    handle: *mut KfrSignalSessionHandle,
    event_json: *mut *mut c_char,
) -> i32 {
    catch_unwind(|| {
        let (Some(handle), Some(out)) =
            (unsafe { handle.as_ref() }, unsafe { event_json.as_mut() })
        else {
            return -1;
        };
        *out = null_mut();
        let Ok(mut session) = handle.0.lock() else {
            return -4;
        };
        match session.try_recv() {
            Ok(event) => match serde_json::to_string(&event)
                .ok()
                .and_then(|json| CString::new(json).ok())
            {
                Some(json) => {
                    *out = json.into_raw();
                    1
                }
                None => -4,
            },
            Err(TryRecvError::Empty) => 0,
            Err(TryRecvError::Disconnected) => -4,
        }
    })
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_signal_ws_state(handle: *mut KfrSignalSessionHandle) -> u8 {
    catch_unwind(|| {
        unsafe { handle.as_ref() }
            .and_then(|h| h.0.lock().ok())
            .map_or(0, |s| s.state() as u8)
    })
    .unwrap_or(0)
}

/// # Safety
/// `handle` must be null or a live handle returned by `kfr_core_signal_ws_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_signal_ws_stop(handle: *mut KfrSignalSessionHandle) {
    if !handle.is_null() {
        let _ = catch_unwind(|| drop(unsafe { Box::from_raw(handle) }));
    }
}
