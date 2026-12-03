//! Exported C ABI for unified state store, single-port (`:52888`) host, and direct connect.

use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::Arc;

use crate::store::{KfrPreferences, KfrStateStore, SavedDirectHost};

pub use super::client_c_api::{kfr_core_direct_connect_json, kfr_core_probe_host_json};
pub use super::host_c_api::{
    kfr_core_host_capabilities_json, kfr_core_host_granted_permissions,
    kfr_core_host_send_audio_pcm16, kfr_core_host_send_control_json, kfr_core_host_send_frame,
    kfr_core_host_send_frame_timed, kfr_core_host_set_assist_config, kfr_core_host_set_audio_bitrate,
    kfr_core_host_set_control_callback, kfr_core_host_set_permissions, kfr_core_host_start,
    kfr_core_host_status_json, kfr_core_host_stop, kfr_core_host_timing_json,
    kfr_core_policy_capabilities_json,
};

pub struct KfrCoreStoreHandle {
    pub(crate) inner: Arc<KfrStateStore>,
}

pub(crate) unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

pub(crate) fn to_owned_c_string(s: String) -> *mut c_char {
    CString::new(s).map(CString::into_raw).unwrap_or(null_mut())
}

pub(crate) fn write_err_out(err_out: *mut *mut c_char, msg: String) {
    if !err_out.is_null() {
        unsafe {
            *err_out = to_owned_c_string(msg);
        }
    }
}

/// # Safety
/// `data_dir_or_null` may be NULL or a valid NUL-terminated UTF-8 path.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_open(
    data_dir_or_null: *const c_char,
) -> *mut KfrCoreStoreHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let dir = unsafe { cstr_to_str(data_dir_or_null) }
            .filter(|s| !s.trim().is_empty())
            .map(Path::new);
        match KfrStateStore::open(dir) {
            Ok(store) => Box::into_raw(Box::new(KfrCoreStoreHandle {
                inner: Arc::new(store),
            })),
            Err(_) => null_mut(),
        }
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must come from `kfr_core_store_open` and be closed once after all hosts stop.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_close(handle: *mut KfrCoreStoreHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        drop(Box::from_raw(handle));
    }));
}

/// # Safety
/// `handle` must be live. Free returned string with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_info_json(handle: *mut KfrCoreStoreHandle) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return null_mut();
        };
        serde_json::to_string(&store.inner.info())
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be live. Free returned string with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_get_state_json(
    handle: *mut KfrCoreStoreHandle,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return null_mut();
        };
        store
            .inner
            .snapshot()
            .ok()
            .and_then(|s| serde_json::to_string(&s).ok())
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be live and `prefs_json` must be valid NUL-terminated UTF-8 JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_update_preferences_json(
    handle: *mut KfrCoreStoreHandle,
    prefs_json: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(raw) = (unsafe { cstr_to_str(prefs_json) }) else {
            return -2;
        };
        let Ok(prefs) = serde_json::from_str::<KfrPreferences>(raw) else {
            return -3;
        };
        match store.inner.update_preferences(prefs) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `host_json` must be valid NUL-terminated UTF-8 JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_upsert_host_json(
    handle: *mut KfrCoreStoreHandle,
    host_json: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(raw) = (unsafe { cstr_to_str(host_json) }) else {
            return -2;
        };
        let Ok(host) = serde_json::from_str::<SavedDirectHost>(raw) else {
            return -3;
        };
        match store.inner.upsert_host(host) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `endpoint_or_id` must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_remove_host(
    handle: *mut KfrCoreStoreHandle,
    endpoint_or_id: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(ep) = (unsafe { cstr_to_str(endpoint_or_id) }) else {
            return -2;
        };
        match store.inner.remove_host(ep) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `ed25519_pub_hex` must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_revoke_paired_client(
    handle: *mut KfrCoreStoreHandle,
    ed25519_pub_hex: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(pub_hex) = (unsafe { cstr_to_str(ed25519_pub_hex) }) else {
            return -2;
        };
        match store.inner.revoke_paired_client(pub_hex) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}
