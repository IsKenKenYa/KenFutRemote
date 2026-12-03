//! Exported C ABI for direct connect and host probing.

use std::ffi::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;

use super::auth::decode_platform;
use super::c_api::{KfrCoreStoreHandle, cstr_to_str, to_owned_c_string};
use super::client::{HostProbeResultDto, direct_connect, err_result, probe_host};

/// # Safety
/// `store` must be live; non-null strings must be valid UTF-8. Free result with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_direct_connect_json(
    store: *mut KfrCoreStoreHandle,
    endpoint_addr: *const c_char,
    passcode_or_null: *const c_char,
    pair_permanently: u8,
    client_display_name: *const c_char,
    client_platform_code: u8,
    timeout_ms: u32,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store_ref) = (unsafe { store.as_ref() }) else {
            return to_owned_c_string(
                serde_json::to_string(&err_result("", "null store handle".into()))
                    .unwrap_or_default(),
            );
        };
        let ep = unsafe { cstr_to_str(endpoint_addr) }.unwrap_or("");
        let pass = unsafe { cstr_to_str(passcode_or_null) };
        let name = unsafe { cstr_to_str(client_display_name) }.unwrap_or("");
        let res = direct_connect(
            &store_ref.inner,
            ep,
            pass,
            pair_permanently != 0,
            name,
            decode_platform(client_platform_code),
            timeout_ms,
        );
        serde_json::to_string(&res)
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `store` must be live; `endpoint_addr` must be valid UTF-8. Free result with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_probe_host_json(
    store: *mut KfrCoreStoreHandle,
    endpoint_addr: *const c_char,
    timeout_ms: u32,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let ep = unsafe { cstr_to_str(endpoint_addr) }.unwrap_or("");
        let Some(store_ref) = (unsafe { store.as_ref() }) else {
            let err_dto = HostProbeResultDto {
                endpoint: ep.to_owned(),
                online: false,
                rtt_ms: None,
                spki_match: false,
                error: Some("null store handle".into()),
            };
            return serde_json::to_string(&err_dto)
                .map(to_owned_c_string)
                .unwrap_or(null_mut());
        };
        let res = probe_host(&store_ref.inner, ep, timeout_ms);
        serde_json::to_string(&res)
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}
