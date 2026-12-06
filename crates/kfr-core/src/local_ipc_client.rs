//! Cross-platform OS-native local IPC client for `kfrd` + C ABI export.
//! - Windows: Named Pipe (`\\.\pipe\kfr-daemon`)
//! - macOS: Shared Unix Domain Socket (`/Users/Shared/KenFutRemote/kfrd.sock`)
//! - Linux: `$XDG_RUNTIME_DIR/kfr-daemon.sock` or `/run/kfr-daemon.sock`

use std::ffi::{CStr, CString, c_char};
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
#[cfg(unix)]
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::json;

pub const MAX_IPC_FRAME_BYTES: usize = 64 * 1024;
#[cfg(unix)]
const IPC_IO_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(windows)]
pub const DEFAULT_IPC_ENDPOINT: &str = r"\\.\pipe\kfr-daemon";

#[cfg(target_os = "macos")]
pub const DEFAULT_IPC_ENDPOINT: &str = "/Users/Shared/KenFutRemote/kfrd.sock";

/// Returns the deterministic OS-native local IPC endpoint shared by `kfrd`, desktop shells, and `kfr-cli`.
pub fn default_ipc_endpoint() -> String {
    #[cfg(windows)]
    {
        DEFAULT_IPC_ENDPOINT.to_owned()
    }
    #[cfg(target_os = "macos")]
    {
        DEFAULT_IPC_ENDPOINT.to_owned()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
            && !dir.trim().is_empty()
        {
            return format!("{}/kfr-daemon.sock", dir.trim_end_matches('/'));
        }
        "/run/kfr-daemon.sock".to_owned()
    }
}

/// Sends one 4-byte big-endian length-prefixed UTF-8 JSON-RPC request to `kfrd` and returns the JSON response.
pub fn call_local_ipc_json(endpoint: Option<&str>, request_json: &str) -> Result<String> {
    let ep = endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(default_ipc_endpoint);
    let payload = request_json.as_bytes();
    ensure!(
        !payload.is_empty() && payload.len() <= MAX_IPC_FRAME_BYTES,
        "IPC request length out of bounds"
    );

    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(&ep)
            .with_context(|| format!("connecting to local IPC socket {ep}"))?;
        let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));
        let len_buf = (payload.len() as u32).to_be_bytes();
        stream.write_all(&len_buf)?;
        stream.write_all(payload)?;
        stream.flush()?;

        let mut resp_len_buf = [0u8; 4];
        stream.read_exact(&mut resp_len_buf)?;
        let resp_len = u32::from_be_bytes(resp_len_buf) as usize;
        ensure!(
            resp_len > 0 && resp_len <= MAX_IPC_FRAME_BYTES,
            "IPC response length {resp_len} out of bounds"
        );
        let mut resp = vec![0u8; resp_len];
        stream.read_exact(&mut resp)?;
        Ok(String::from_utf8(resp)?)
    }

    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        let mut pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&ep)
            .with_context(|| format!("connecting to Windows Named Pipe {ep}"))?;
        let len_buf = (payload.len() as u32).to_be_bytes();
        pipe.write_all(&len_buf)?;
        pipe.write_all(payload)?;
        pipe.flush()?;

        let mut resp_len_buf = [0u8; 4];
        pipe.read_exact(&mut resp_len_buf)?;
        let resp_len = u32::from_be_bytes(resp_len_buf) as usize;
        ensure!(
            resp_len > 0 && resp_len <= MAX_IPC_FRAME_BYTES,
            "IPC response length {resp_len} out of bounds"
        );
        let mut resp = vec![0u8; resp_len];
        pipe.read_exact(&mut resp)?;
        Ok(String::from_utf8(resp)?)
    }
}

/// Probes whether the local `kfrd` IPC endpoint responds to `{"op":"status"}`.
pub fn probe_local_ipc_available(endpoint: Option<&str>) -> bool {
    call_local_ipc_json(endpoint, r#"{"op":"status"}"#)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("ok").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/// C ABI: sends a JSON-RPC request to the local `kfrd` IPC endpoint.
/// Pass NULL or empty `endpoint_utf8` to use `default_ipc_endpoint()`.
/// Caller must free the returned C string with `kfr_core_string_free`.
///
/// # Safety
/// Non-null string pointers must be valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_local_ipc_call(
    endpoint_utf8: *const c_char,
    request_json_utf8: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let ep = if endpoint_utf8.is_null() {
            None
        } else {
            unsafe { CStr::from_ptr(endpoint_utf8) }.to_str().ok()
        };
        let req = if request_json_utf8.is_null() {
            return CString::new(json!({"ok": false, "error": "null request_json"}).to_string())
                .map(CString::into_raw)
                .unwrap_or(std::ptr::null_mut());
        } else {
            match unsafe { CStr::from_ptr(request_json_utf8) }.to_str() {
                Ok(s) => s,
                Err(_) => {
                    return CString::new(json!({"ok": false, "error": "invalid utf-8"}).to_string())
                        .map(CString::into_raw)
                        .unwrap_or(std::ptr::null_mut());
                }
            }
        };
        let out = match call_local_ipc_json(ep, req) {
            Ok(resp) => resp,
            Err(err) => json!({"ok": false, "error": err.to_string()}).to_string(),
        };
        CString::new(out)
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut())
    }))
    .unwrap_or(std::ptr::null_mut())
}

/// C ABI: toggles a virtual display on macOS (routes through `kfrd` local IPC if active,
/// otherwise directly manages a `CGVirtualDisplay` instance with main-queue `CFRelease`).
///
/// # Safety
/// Caller must free the returned C string with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_macos_virtual_display_toggle(
    enabled: u8,
    width: u32,
    height: u32,
    refresh_hz: u16,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let out = toggle_macos_virtual_display_impl(enabled != 0, width, height, refresh_hz);
        CString::new(out)
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut())
    }))
    .unwrap_or(std::ptr::null_mut())
}

fn toggle_macos_virtual_display_impl(
    enabled: bool,
    width: u32,
    height: u32,
    refresh_hz: u16,
) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static ACTIVE_IPC_DISPLAY_ID: AtomicU32 = AtomicU32::new(0);

    // 1) 优先通过本地 kfrd IPC 执行（服务态与桌面态共享唯一虚拟屏管理器）。
    let ipc_req = if enabled {
        json!({
            "op": "attach_virtual_display",
            "width": width,
            "height": height,
            "refresh_hz": refresh_hz,
            "hidpi": true
        })
        .to_string()
    } else {
        let id = ACTIVE_IPC_DISPLAY_ID.swap(0, Ordering::AcqRel);
        if id == 0 {
            String::new()
        } else {
            json!({ "op": "detach_virtual_display", "id": id }).to_string()
        }
    };
    if !ipc_req.is_empty()
        && let Ok(resp_str) = call_local_ipc_json(None, &ipc_req)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&resp_str)
        && val.get("ok").and_then(|b| b.as_bool()) == Some(true)
    {
        if enabled
            && let Some(id) = val
                .get("payload")
                .and_then(|p| p.get("id"))
                .and_then(|v| v.as_u64())
        {
            ACTIVE_IPC_DISPLAY_ID.store(id as u32, Ordering::Release);
        }
        return resp_str;
    }

    // 2) 用户态无 kfrd 时，macOS 进程内直接调用 CoreGraphics 运行时类并把 CFRelease 调度至主队列。
    #[cfg(target_os = "macos")]
    {
        macos_inproc_vd::toggle(enabled, width, height, refresh_hz)
    }
    #[cfg(not(target_os = "macos"))]
    {
        json!({ "ok": false, "error": "kfrd local IPC unavailable" }).to_string()
    }
}

#[cfg(target_os = "macos")]
mod macos_inproc_vd {
    use std::ffi::c_void;
    use std::sync::Mutex;

    use serde_json::json;

    static INPROC_DISPLAY: Mutex<usize> = Mutex::new(0);

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const std::ffi::c_char) -> *mut c_void;
        fn sel_registerName(name: *const std::ffi::c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *mut c_void);
    }

    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
        fn pthread_main_np() -> i32;
    }

    extern "C" fn release_on_main(ptr: *mut c_void) {
        if !ptr.is_null() {
            unsafe { CFRelease(ptr) };
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    const KFR_VIRTUAL_VENDOR_ID: u32 = 0x1E6D;
    const KFR_VIRTUAL_PRODUCT_ID: u32 = 0x5B11;
    const RETIRE_GRACE_MS: u64 = 2_500;

    static INPROC_DISPLAY_CREATED: Mutex<Option<std::time::Instant>> = Mutex::new(None);

    fn release_main_queue(ptr: *mut c_void) {
        if ptr.is_null() {
            return;
        }
        if unsafe { pthread_main_np() } != 0 {
            unsafe { CFRelease(ptr) };
        } else {
            unsafe { dispatch_async_f(std::ptr::addr_of!(_dispatch_main_q), ptr, release_on_main) };
        }
    }

    /// 异步退场释放：避免在调用线程同步 sleep 阻塞，宽限期结束后投递主队列执行 CFRelease。
    fn schedule_async_release(ptr_addr: usize, created_at: Option<std::time::Instant>) {
        if ptr_addr == 0 {
            return;
        }
        let wait = created_at
            .map(|t| {
                let elapsed = t.elapsed();
                std::time::Duration::from_millis(RETIRE_GRACE_MS).saturating_sub(elapsed)
            })
            .unwrap_or(std::time::Duration::ZERO);
        if wait.is_zero() {
            release_main_queue(ptr_addr as *mut c_void);
            return;
        }
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            release_main_queue(ptr_addr as *mut c_void);
        });
    }

    pub fn toggle(enabled: bool, width: u32, height: u32, refresh_hz: u16) -> String {
        let Ok(mut slot) = INPROC_DISPLAY.lock() else {
            return json!({ "ok": false, "error": "virtual display lock poisoned" }).to_string();
        };
        if !enabled {
            let prev = *slot;
            *slot = 0;
            let created = INPROC_DISPLAY_CREATED.lock().ok().and_then(|mut g| g.take());
            if prev != 0 {
                schedule_async_release(prev, created);
            }
            return json!({ "ok": true, "enabled": false }).to_string();
        }
        if let Err(err) = crate::extensions::virtual_display::VirtualDisplaySpec::validated(
            width, height, refresh_hz, true,
        ) {
            return json!({ "ok": false, "error": err.to_string() }).to_string();
        }
        let desc_cls = unsafe { objc_getClass(c"CGVirtualDisplayDescriptor".as_ptr()) };
        let mode_cls = unsafe { objc_getClass(c"CGVirtualDisplayMode".as_ptr()) };
        let settings_cls = unsafe { objc_getClass(c"CGVirtualDisplaySettings".as_ptr()) };
        let disp_cls = unsafe { objc_getClass(c"CGVirtualDisplay".as_ptr()) };
        let array_cls = unsafe { objc_getClass(c"NSMutableArray".as_ptr()) };
        let nsstring_cls = unsafe { objc_getClass(c"NSString".as_ptr()) };
        if desc_cls.is_null()
            || mode_cls.is_null()
            || settings_cls.is_null()
            || disp_cls.is_null()
            || array_cls.is_null()
        {
            return json!({ "ok": false, "error": "CGVirtualDisplay runtime classes unavailable" })
                .to_string();
        }
        if *slot != 0 {
            return json!({ "ok": true, "enabled": true, "reused": true }).to_string();
        }
        unsafe {
            let msg0: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let msg1_ptr: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let msg1_cstr: unsafe extern "C" fn(*mut c_void, *mut c_void, *const std::ffi::c_char) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let msg1_u32: unsafe extern "C" fn(*mut c_void, *mut c_void, u32) =
                std::mem::transmute(objc_msgSend as *const ());
            let msg1_bool: unsafe extern "C" fn(*mut c_void, *mut c_void, i8) =
                std::mem::transmute(objc_msgSend as *const ());
            let msg1_cgsize: unsafe extern "C" fn(*mut c_void, *mut c_void, CGSize) =
                std::mem::transmute(objc_msgSend as *const ());
            let msg1_ptr_bool: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i8 =
                std::mem::transmute(objc_msgSend as *const ());
            let msg_mode: unsafe extern "C" fn(*mut c_void, *mut c_void, usize, usize, f64) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let msg0_u32: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32 =
                std::mem::transmute(objc_msgSend as *const ());

            let alloc_sel = sel_registerName(c"alloc".as_ptr());
            let init_sel = sel_registerName(c"init".as_ptr());
            let desc = msg0(msg0(desc_cls, alloc_sel), init_sel);
            if desc.is_null() {
                return json!({ "ok": false, "error": "CGVirtualDisplayDescriptor alloc failed" })
                    .to_string();
            }
            if !nsstring_cls.is_null() {
                let name = msg1_cstr(
                    nsstring_cls,
                    sel_registerName(c"stringWithUTF8String:".as_ptr()),
                    c"KenFutRemote Virtual Display".as_ptr(),
                );
                if !name.is_null() {
                    let _ = msg1_ptr(desc, sel_registerName(c"setName:".as_ptr()), name);
                }
            }
            msg1_u32(desc, sel_registerName(c"setMaxPixelsWide:".as_ptr()), width.max(3840));
            msg1_u32(desc, sel_registerName(c"setMaxPixelsHigh:".as_ptr()), height.max(2160));
            msg1_cgsize(
                desc,
                sel_registerName(c"setSizeInMillimeters:".as_ptr()),
                CGSize { width: 509.0, height: 286.0 },
            );
            msg1_u32(desc, sel_registerName(c"setVendorID:".as_ptr()), KFR_VIRTUAL_VENDOR_ID);
            msg1_u32(desc, sel_registerName(c"setProductID:".as_ptr()), KFR_VIRTUAL_PRODUCT_ID);
            msg1_u32(desc, sel_registerName(c"setSerialNum:".as_ptr()), 1);

            let display = msg1_ptr(
                msg0(disp_cls, alloc_sel),
                sel_registerName(c"initWithDescriptor:".as_ptr()),
                desc,
            );
            CFRelease(desc);
            if display.is_null() {
                return json!({ "ok": false, "error": "CGVirtualDisplay creation failed" })
                    .to_string();
            }

            let modes = msg0(msg0(array_cls, alloc_sel), init_sel);
            let settings = msg0(msg0(settings_cls, alloc_sel), init_sel);
            let mode_obj = msg_mode(
                msg0(mode_cls, alloc_sel),
                sel_registerName(c"initWithWidth:height:refreshRate:".as_ptr()),
                width as usize,
                height as usize,
                f64::from(refresh_hz.clamp(30, 240)),
            );
            if !mode_obj.is_null() && !modes.is_null() {
                let _ = msg1_ptr(modes, sel_registerName(c"addObject:".as_ptr()), mode_obj);
                CFRelease(mode_obj);
            }
            let applied = if !settings.is_null() && !modes.is_null() {
                msg1_bool(settings, sel_registerName(c"setHiDPI:".as_ptr()), 1);
                let _ = msg1_ptr(settings, sel_registerName(c"setModes:".as_ptr()), modes);
                CFRelease(modes);
                let ok = msg1_ptr_bool(display, sel_registerName(c"applySettings:".as_ptr()), settings);
                CFRelease(settings);
                ok != 0
            } else {
                if !modes.is_null() { CFRelease(modes); }
                if !settings.is_null() { CFRelease(settings); }
                false
            };
            if !applied {
                release_main_queue(display);
                return json!({ "ok": false, "error": "CGVirtualDisplay applySettings failed" })
                    .to_string();
            }
            let cg_id = msg0_u32(display, sel_registerName(c"displayID".as_ptr()));
            *slot = display as usize;
            if let Ok(mut g) = INPROC_DISPLAY_CREATED.lock() {
                *g = Some(std::time::Instant::now());
            }
            json!({
                "ok": true,
                "enabled": true,
                "display_id": cg_id,
                "width": width,
                "height": height,
                "refresh_hz": refresh_hz
            })
            .to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ipc_endpoint_uses_shared_path_on_macos_and_named_pipe_on_windows() {
        let ep = default_ipc_endpoint();
        #[cfg(target_os = "macos")]
        assert_eq!(ep, "/Users/Shared/KenFutRemote/kfrd.sock");
        #[cfg(windows)]
        assert_eq!(ep, r"\\.\pipe\kfr-daemon");
        assert!(!ep.is_empty());
    }
}
