//! C ABI exports for `:52888` Sidecar (`kfr-sidecar-v1`) and PortForward (`kfr-portfwd-v1`)
//! used by macOS SwiftUI and Windows WinUI 3 collaborative panels.

use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use kfr_protocol::extensions::sidecar::PortForwardRule;
use serde_json::json;

use super::sidecar::{
    RemotePortForwardClient, RemotePtyClient, sidecar_clipboard_stage_files, sidecar_download_file,
    sidecar_list_dir, sidecar_list_roots, sidecar_upload_file,
};

fn cstr_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

fn to_owned_c_json(value: serde_json::Value) -> *mut c_char {
    let text = value.to_string();
    CString::new(text)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

fn err_json(msg: &str) -> *mut c_char {
    to_owned_c_json(json!({ "ok": false, "error": msg }))
}

/// Lists remote root volumes / drives over `kfr-sidecar-v1`. Caller frees with `kfr_core_string_free`.
///
/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_list_roots(
    endpoint_utf8: *const c_char,
    spki_hex_utf8: *const c_char,
    session_id_utf8: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep), Some(spki), Some(sid)) = (
            cstr_to_str(endpoint_utf8),
            cstr_to_str(spki_hex_utf8),
            cstr_to_str(session_id_utf8),
        ) else {
            return err_json("invalid arguments");
        };
        match sidecar_list_roots(ep, spki, sid) {
            Ok(volumes) => to_owned_c_json(json!({ "ok": true, "volumes": volumes })),
            Err(err) => err_json(&err.to_string()),
        }
    }))
    .unwrap_or_else(|_| err_json("panic in kfr_core_sidecar_list_roots"))
}

/// Lists a remote directory over `kfr-sidecar-v1`. Caller frees with `kfr_core_string_free`.
///
/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_list_dir(
    endpoint_utf8: *const c_char,
    spki_hex_utf8: *const c_char,
    session_id_utf8: *const c_char,
    path_utf8: *const c_char,
    include_hidden: u8,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep), Some(spki), Some(sid), Some(path)) = (
            cstr_to_str(endpoint_utf8),
            cstr_to_str(spki_hex_utf8),
            cstr_to_str(session_id_utf8),
            cstr_to_str(path_utf8),
        ) else {
            return err_json("invalid arguments");
        };
        match sidecar_list_dir(ep, spki, sid, path, include_hidden != 0) {
            Ok(entries) => to_owned_c_json(json!({ "ok": true, "path": path, "entries": entries })),
            Err(err) => err_json(&err.to_string()),
        }
    }))
    .unwrap_or_else(|_| err_json("panic in kfr_core_sidecar_list_dir"))
}

/// Downloads a remote file to a local path over `kfr-sidecar-v1`.
///
/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_download_file(
    endpoint_utf8: *const c_char,
    spki_hex_utf8: *const c_char,
    session_id_utf8: *const c_char,
    remote_path_utf8: *const c_char,
    local_path_utf8: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep), Some(spki), Some(sid), Some(remote), Some(local)) = (
            cstr_to_str(endpoint_utf8),
            cstr_to_str(spki_hex_utf8),
            cstr_to_str(session_id_utf8),
            cstr_to_str(remote_path_utf8),
            cstr_to_str(local_path_utf8),
        ) else {
            return err_json("invalid arguments");
        };
        match sidecar_download_file(ep, spki, sid, remote, Path::new(local)) {
            Ok(bytes) => to_owned_c_json(json!({ "ok": true, "bytes": bytes })),
            Err(err) => err_json(&err.to_string()),
        }
    }))
    .unwrap_or_else(|_| err_json("panic in kfr_core_sidecar_download_file"))
}

/// Uploads a local file to a remote path over `kfr-sidecar-v1`.
///
/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_upload_file(
    endpoint_utf8: *const c_char,
    spki_hex_utf8: *const c_char,
    session_id_utf8: *const c_char,
    local_path_utf8: *const c_char,
    remote_path_utf8: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep), Some(spki), Some(sid), Some(local), Some(remote)) = (
            cstr_to_str(endpoint_utf8),
            cstr_to_str(spki_hex_utf8),
            cstr_to_str(session_id_utf8),
            cstr_to_str(local_path_utf8),
            cstr_to_str(remote_path_utf8),
        ) else {
            return err_json("invalid arguments");
        };
        match sidecar_upload_file(ep, spki, sid, Path::new(local), remote) {
            Ok(bytes) => to_owned_c_json(json!({ "ok": true, "bytes": bytes })),
            Err(err) => err_json(&err.to_string()),
        }
    }))
    .unwrap_or_else(|_| err_json("panic in kfr_core_sidecar_upload_file"))
}

/// Reads local file bytes and pushes them into the remote host's staging directory via
/// `ClipboardStage` + `ClipboardMaterialize`, returning the host's materialized paths.
/// `paths_json_utf8` accepts a JSON array of local path strings (`["/a/b.txt"]`) or `{"paths":[...]}`.
///
/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 C strings. Free result with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_clipboard_stage(
    endpoint_utf8: *const c_char,
    spki_hex_utf8: *const c_char,
    session_id_utf8: *const c_char,
    paths_json_utf8: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep), Some(spki), Some(sid), Some(raw)) = (
            cstr_to_str(endpoint_utf8),
            cstr_to_str(spki_hex_utf8),
            cstr_to_str(session_id_utf8),
            cstr_to_str(paths_json_utf8),
        ) else {
            return err_json("invalid arguments");
        };
        let paths: Vec<PathBuf> = if let Ok(list) = serde_json::from_str::<Vec<String>>(raw) {
            list.into_iter().map(PathBuf::from).collect()
        } else if let Ok(obj) = serde_json::from_str::<serde_json::Value>(raw)
            && let Some(arr) = obj.get("paths").and_then(|v| v.as_array())
        {
            arr.iter()
                .filter_map(|v| v.as_str().map(PathBuf::from))
                .collect()
        } else {
            return err_json("invalid paths json: expected string array or {\"paths\":[...]}");
        };
        match sidecar_clipboard_stage_files(ep, spki, sid, &paths) {
            Ok((revision, files)) => to_owned_c_json(json!({
                "ok": true,
                "revision": revision,
                "files": files,
            })),
            Err(err) => err_json(&err.to_string()),
        }
    }))
    .unwrap_or_else(|_| err_json("panic in kfr_core_sidecar_clipboard_stage"))
}

/// Opens a live remote PTY over `kfr-sidecar-v1`. Returns null on failure.
///
/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_pty_open(
    endpoint_utf8: *const c_char,
    spki_hex_utf8: *const c_char,
    session_id_utf8: *const c_char,
    cols: u16,
    rows: u16,
) -> *mut RemotePtyClient {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep), Some(spki), Some(sid)) = (
            cstr_to_str(endpoint_utf8),
            cstr_to_str(spki_hex_utf8),
            cstr_to_str(session_id_utf8),
        ) else {
            return std::ptr::null_mut();
        };
        match RemotePtyClient::open(ep, spki, sid, cols, rows) {
            Ok(client) => Box::into_raw(Box::new(client)),
            Err(_) => std::ptr::null_mut(),
        }
    }))
    .unwrap_or(std::ptr::null_mut())
}

/// Writes UTF-8 / raw bytes into a remote PTY.
///
/// # Safety
/// `handle` must be a live handle returned by `kfr_core_sidecar_pty_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_pty_write(
    handle: *mut RemotePtyClient,
    data: *const u8,
    len: usize,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        if data.is_null() && len > 0 {
            return -2;
        }
        let slice = if len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(data, len) }
        };
        if client.write(slice).is_ok() { 0 } else { -3 }
    }))
    .unwrap_or(-99)
}

/// Resizes a remote PTY.
///
/// # Safety
/// `handle` must be a live handle returned by `kfr_core_sidecar_pty_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_pty_resize(
    handle: *mut RemotePtyClient,
    cols: u16,
    rows: u16,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        if client.resize(cols, rows).is_ok() { 0 } else { -3 }
    }))
    .unwrap_or(-99)
}

/// Polls output from a remote PTY, returning JSON `{ok, output, exited, exit_code}`.
///
/// # Safety
/// `handle` must be a live handle returned by `kfr_core_sidecar_pty_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_pty_poll(
    handle: *mut RemotePtyClient,
    timeout_ms: u32,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return err_json("null pty handle");
        };
        let (bytes, exited, exit_code) = client.poll_output(u64::from(timeout_ms));
        let text = String::from_utf8_lossy(&bytes).into_owned();
        to_owned_c_json(json!({
            "ok": true,
            "output": text,
            "exited": exited,
            "exit_code": exit_code,
        }))
    }))
    .unwrap_or_else(|_| err_json("panic in kfr_core_sidecar_pty_poll"))
}

/// Closes and frees a remote PTY handle.
///
/// # Safety
/// `handle` must be null or a live handle returned by `kfr_core_sidecar_pty_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_sidecar_pty_close(handle: *mut RemotePtyClient) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !handle.is_null() {
            let client = unsafe { Box::from_raw(handle) };
            client.close();
        }
    }));
}

/// Starts a live TCP port forward listener over `kfr-portfwd-v1`. Returns null on failure.
///
/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_portfwd_start(
    endpoint_utf8: *const c_char,
    spki_hex_utf8: *const c_char,
    session_id_utf8: *const c_char,
    rule_id_utf8: *const c_char,
    local_bind_utf8: *const c_char,
    remote_host_utf8: *const c_char,
    remote_port: u16,
) -> *mut RemotePortForwardClient {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep), Some(spki), Some(sid), Some(id), Some(bind), Some(rhost)) = (
            cstr_to_str(endpoint_utf8),
            cstr_to_str(spki_hex_utf8),
            cstr_to_str(session_id_utf8),
            cstr_to_str(rule_id_utf8),
            cstr_to_str(local_bind_utf8),
            cstr_to_str(remote_host_utf8),
        ) else {
            return std::ptr::null_mut();
        };
        let rule = PortForwardRule {
            id: id.to_owned(),
            local_bind: bind.to_owned(),
            remote_host: rhost.to_owned(),
            remote_port,
        };
        match RemotePortForwardClient::start(ep, spki, sid, rule) {
            Ok(client) => Box::into_raw(Box::new(client)),
            Err(_) => std::ptr::null_mut(),
        }
    }))
    .unwrap_or(std::ptr::null_mut())
}

/// Returns JSON status of an active port forward handle.
///
/// # Safety
/// `handle` must be a live handle returned by `kfr_core_portfwd_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_portfwd_status(
    handle: *mut RemotePortForwardClient,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return err_json("null portfwd handle");
        };
        to_owned_c_json(json!({ "ok": true, "status": client.status() }))
    }))
    .unwrap_or_else(|_| err_json("panic in kfr_core_portfwd_status"))
}

/// Stops and frees a port forward handle.
///
/// # Safety
/// `handle` must be null or a live handle returned by `kfr_core_portfwd_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_portfwd_stop(handle: *mut RemotePortForwardClient) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !handle.is_null() {
            let client = unsafe { Box::from_raw(handle) };
            client.stop();
        }
    }));
}
