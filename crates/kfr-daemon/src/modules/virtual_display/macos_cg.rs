// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) CrossDesk Authors (GPL-3.0-only)
// Copyright (c) Snug Authors (MIT)
// Adapted from CrossDesk (apps/desktop/src/platform/macos/virtual_display/headless_display.mm, commit cc2ca42, GPL-3.0),
// originally adapted from Snug 2.8.0 (MIT).

//! macOS 运行时 `CGVirtualDisplay` 虚拟显示器控制器。
//! 全部 Objective-C 类通过 `objc_getClass` 在运行期按名称查找，避免 macOS 升级导致启动崩溃。

use std::time::{Duration, Instant};

/// 无物理显示器时 macOS WindowServer 合成的占位输出厂商/型号标识（'unkn' / 'virt'）。
pub const SYSTEM_PLACEHOLDER_VENDOR: u32 = 0x756e_6b6e;
pub const SYSTEM_PLACEHOLDER_MODEL: u32 = 0x7669_7274;
/// 创建虚拟显示器后至少保留 2.5 秒再释放，防止 WindowServer 注册中途被销毁。
pub const WINDOWSERVER_RETIRE_GRACE: Duration = Duration::from_millis(2_500);

pub fn is_macos_system_placeholder(is_builtin: bool, vendor: u32, model: u32) -> bool {
    !is_builtin && vendor == SYSTEM_PLACEHOLDER_VENDOR && model == SYSTEM_PLACEHOLDER_MODEL
}

pub fn remaining_retire_grace(created_at: Instant, now: Instant) -> Duration {
    WINDOWSERVER_RETIRE_GRACE.saturating_sub(now.saturating_duration_since(created_at))
}

#[cfg(target_os = "macos")]
mod imp {
    use std::collections::HashMap;
    use std::ffi::{CStr, c_char, c_void};
    use std::time::Instant;

    use kfr_core::extensions::virtual_display::{
        VirtualDisplayBackendKind, VirtualDisplayCapability, VirtualDisplayError,
    };

    use super::{is_macos_system_placeholder, remaining_retire_grace};
    use crate::modules::virtual_display::{DisplayMode, VirtualDisplayDriver};

    const KFR_VIRTUAL_VENDOR_ID: u32 = 0x4B46; // 'KF'
    const KFR_VIRTUAL_PRODUCT_ID: u32 = 0x0001;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGGetOnlineDisplayList(
            max_displays: u32,
            online_displays: *mut u32,
            display_count: *mut u32,
        ) -> i32;
        fn CGDisplayIsBuiltin(display: u32) -> i32;
        fn CGDisplayVendorNumber(display: u32) -> u32;
        fn CGDisplayModelNumber(display: u32) -> u32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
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

    extern "C" fn release_cf_on_main_queue(ptr: *mut c_void) {
        if !ptr.is_null() {
            unsafe { CFRelease(ptr) };
        }
    }

    fn release_display_on_main_queue(ptr: *mut c_void) {
        if ptr.is_null() {
            return;
        }
        if unsafe { pthread_main_np() } != 0 {
            unsafe { CFRelease(ptr) };
        } else {
            unsafe {
                dispatch_async_f(
                    std::ptr::addr_of!(_dispatch_main_q),
                    ptr,
                    release_cf_on_main_queue,
                );
            }
        }
    }

    unsafe fn sel(name: &CStr) -> *mut c_void {
        unsafe { sel_registerName(name.as_ptr()) }
    }

    unsafe fn msg0(obj: *mut c_void, s: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }

    unsafe fn msg1_ptr(obj: *mut c_void, s: *mut c_void, a: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) }
    }

    unsafe fn msg1_u32(obj: *mut c_void, s: *mut c_void, a: u32) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u32) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) };
    }

    unsafe fn msg1_bool(obj: *mut c_void, s: *mut c_void, a: i8) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, i8) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) };
    }

    unsafe fn msg1_cgsize(obj: *mut c_void, s: *mut c_void, a: CGSize) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, CGSize) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) };
    }

    unsafe fn msg1_ptr_ret_bool(obj: *mut c_void, s: *mut c_void, a: *mut c_void) -> i8 {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i8 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) }
    }

    unsafe fn msg0_u32(obj: *mut c_void, s: *mut c_void) -> u32 {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }

    unsafe fn init_mode(cls: *mut c_void, w: usize, h: usize, hz: f64) -> *mut c_void {
        let alloc = unsafe { msg0(cls, sel(c"alloc")) };
        if alloc.is_null() {
            return std::ptr::null_mut();
        }
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize, usize, f64) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(alloc, sel(c"initWithWidth:height:refreshRate:"), w, h, hz) }
    }

    unsafe fn ns_string(utf8: &CStr) -> *mut c_void {
        let cls = unsafe { objc_getClass(c"NSString".as_ptr()) };
        if cls.is_null() {
            return std::ptr::null_mut();
        }
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(cls, sel(c"stringWithUTF8String:"), utf8.as_ptr()) }
    }

    fn runtime_classes_present() -> Option<(*mut c_void, *mut c_void, *mut c_void, *mut c_void)> {
        let desc = unsafe { objc_getClass(c"CGVirtualDisplayDescriptor".as_ptr()) };
        let mode = unsafe { objc_getClass(c"CGVirtualDisplayMode".as_ptr()) };
        let settings = unsafe { objc_getClass(c"CGVirtualDisplaySettings".as_ptr()) };
        let display = unsafe { objc_getClass(c"CGVirtualDisplay".as_ptr()) };
        if desc.is_null() || mode.is_null() || settings.is_null() || display.is_null() {
            None
        } else {
            Some((desc, mode, settings, display))
        }
    }

    pub fn has_only_headless_placeholder() -> bool {
        let mut count: u32 = 0;
        if unsafe { CGGetOnlineDisplayList(0, std::ptr::null_mut(), &mut count) } != 0 {
            return false;
        }
        if count == 0 {
            return true;
        }
        let mut ids = vec![0u32; count as usize];
        if unsafe { CGGetOnlineDisplayList(count, ids.as_mut_ptr(), &mut count) } != 0 {
            return false;
        }
        ids.truncate(count as usize);
        ids.into_iter().all(|id| {
            let builtin = unsafe { CGDisplayIsBuiltin(id) } != 0;
            let vendor = unsafe { CGDisplayVendorNumber(id) };
            let model = unsafe { CGDisplayModelNumber(id) };
            is_macos_system_placeholder(builtin, vendor, model)
        })
    }

    struct AttachedMacDisplay {
        objc_display: *mut c_void,
        cg_display_id: u32,
        created_at: Instant,
    }

    // SAFETY: CGVirtualDisplay 对象由控制器独占管理并在主序列中创建/释放。
    unsafe impl Send for AttachedMacDisplay {}

    #[derive(Default)]
    pub struct MacOsVirtualDisplayController {
        attached: HashMap<u32, AttachedMacDisplay>,
    }

    impl MacOsVirtualDisplayController {
        pub fn new() -> Self {
            Self {
                attached: HashMap::new(),
            }
        }

        fn build_settings(
            mode_cls: *mut c_void,
            settings_cls: *mut c_void,
            mode: DisplayMode,
        ) -> Result<*mut c_void, VirtualDisplayError> {
            let array_cls = unsafe { objc_getClass(c"NSMutableArray".as_ptr()) };
            if array_cls.is_null() {
                return Err(VirtualDisplayError::OsError("NSMutableArray 类不可用".into()));
            }
            let modes = unsafe { msg0(msg0(array_cls, sel(c"alloc")), sel(c"init")) };
            let settings = unsafe { msg0(msg0(settings_cls, sel(c"alloc")), sel(c"init")) };
            if modes.is_null() || settings.is_null() {
                if !modes.is_null() {
                    unsafe { CFRelease(modes) };
                }
                if !settings.is_null() {
                    unsafe { CFRelease(settings) };
                }
                return Err(VirtualDisplayError::OsError("初始化 CGVirtualDisplaySettings 失败".into()));
            }
            let hz = f64::from(mode.refresh_millihertz.get()) / 1_000.0;
            let primary_mode = unsafe {
                init_mode(mode_cls, mode.width.get() as usize, mode.height.get() as usize, hz.clamp(30.0, 240.0))
            };
            if !primary_mode.is_null() {
                unsafe {
                    let _ = msg1_ptr(modes, sel(c"addObject:"), primary_mode);
                    CFRelease(primary_mode);
                }
            }
            unsafe {
                msg1_bool(settings, sel(c"setHiDPI:"), i8::from(mode.hidpi));
                let _ = msg1_ptr(settings, sel(c"setModes:"), modes);
                CFRelease(modes);
            }
            Ok(settings)
        }
    }

    impl VirtualDisplayDriver for MacOsVirtualDisplayController {
        fn probe(&self) -> VirtualDisplayCapability {
            let available = runtime_classes_present().is_some();
            let headless = has_only_headless_placeholder();
            VirtualDisplayCapability {
                backend: VirtualDisplayBackendKind::MacOsCoreGraphics,
                available,
                max_displays: if available { 4 } else { 0 },
                max_width: 3840,
                max_height: 2160,
                max_refresh_hz: 144,
                detail: if available {
                    format!(
                        "macOS CGVirtualDisplay 运行时类已就绪（当前无物理屏={}）",
                        headless
                    )
                } else {
                    "当前 macOS 版本未暴露 CGVirtualDisplay 运行时类".to_owned()
                },
            }
        }

        fn attach(&mut self, id: u32, mode: DisplayMode) -> Result<Option<String>, VirtualDisplayError> {
            let (desc_cls, mode_cls, settings_cls, display_cls) = runtime_classes_present()
                .ok_or_else(|| {
                    VirtualDisplayError::BackendUnavailable("缺少 CGVirtualDisplay 运行时类".into())
                })?;

            let desc = unsafe { msg0(msg0(desc_cls, sel(c"alloc")), sel(c"init")) };
            if desc.is_null() {
                return Err(VirtualDisplayError::OsError("创建 CGVirtualDisplayDescriptor 失败".into()));
            }
            unsafe {
                let name = ns_string(c"KenFutRemote Virtual Display");
                if !name.is_null() {
                    let _ = msg1_ptr(desc, sel(c"setName:"), name);
                }
                msg1_u32(desc, sel(c"setMaxPixelsWide:"), mode.width.get().max(3840));
                msg1_u32(desc, sel(c"setMaxPixelsHigh:"), mode.height.get().max(2160));
                msg1_cgsize(desc, sel(c"setSizeInMillimeters:"), CGSize { width: 509.0, height: 286.0 });
                msg1_u32(desc, sel(c"setVendorID:"), KFR_VIRTUAL_VENDOR_ID);
                msg1_u32(desc, sel(c"setProductID:"), KFR_VIRTUAL_PRODUCT_ID);
                msg1_u32(desc, sel(c"setSerialNum:"), id.max(1));
            }

            let alloc = unsafe { msg0(display_cls, sel(c"alloc")) };
            let screen = unsafe { msg1_ptr(alloc, sel(c"initWithDescriptor:"), desc) };
            unsafe { CFRelease(desc) };
            if screen.is_null() {
                return Err(VirtualDisplayError::OsError("CGVirtualDisplay 初始化返回空指针".into()));
            }

            let settings = Self::build_settings(mode_cls, settings_cls, mode)?;
            let applied = unsafe { msg1_ptr_ret_bool(screen, sel(c"applySettings:"), settings) };
            unsafe { CFRelease(settings) };
            if applied == 0 {
                unsafe { CFRelease(screen) };
                return Err(VirtualDisplayError::OsError("CGVirtualDisplay applySettings 返回失败".into()));
            }
            let cg_id = unsafe { msg0_u32(screen, sel(c"displayID")) };
            self.attached.insert(
                id,
                AttachedMacDisplay {
                    objc_display: screen,
                    cg_display_id: cg_id,
                    created_at: Instant::now(),
                },
            );
            Ok(Some(format!("CGVirtualDisplay#{cg_id}")))
        }

        fn update_mode(&mut self, id: u32, mode: DisplayMode) -> Result<(), VirtualDisplayError> {
            let (_, mode_cls, settings_cls, _) = runtime_classes_present().ok_or_else(|| {
                VirtualDisplayError::BackendUnavailable("缺少 CGVirtualDisplay 运行时类".into())
            })?;
            let entry = self
                .attached
                .get(&id)
                .ok_or(VirtualDisplayError::NotFound(id))?;
            let settings = Self::build_settings(mode_cls, settings_cls, mode)?;
            let applied = unsafe { msg1_ptr_ret_bool(entry.objc_display, sel(c"applySettings:"), settings) };
            unsafe { CFRelease(settings) };
            if applied == 0 {
                return Err(VirtualDisplayError::OsError("更新 CGVirtualDisplay 模式失败".into()));
            }
            Ok(())
        }

        fn detach(&mut self, id: u32) -> Result<(), VirtualDisplayError> {
            let entry = self
                .attached
                .remove(&id)
                .ok_or(VirtualDisplayError::NotFound(id))?;
            let wait = remaining_retire_grace(entry.created_at, Instant::now());
            if wait.is_zero() {
                release_display_on_main_queue(entry.objc_display);
            } else {
                // 异步宽限退场：不在 IPC 调用线程同步 sleep 2.5s，等待宽限期结束后投递主队列释放。
                let ptr_addr = entry.objc_display as usize;
                std::thread::spawn(move || {
                    std::thread::sleep(wait);
                    release_display_on_main_queue(ptr_addr as *mut c_void);
                });
            }
            Ok(())
        }
    }

    impl Drop for MacOsVirtualDisplayController {
        fn drop(&mut self) {
            let ids: Vec<u32> = self.attached.keys().copied().collect();
            for id in ids {
                if let Some(entry) = self.attached.remove(&id) {
                    release_display_on_main_queue(entry.objc_display);
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::MacOsVirtualDisplayController;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_macos_headless_placeholder_and_retire_grace() {
        assert!(is_macos_system_placeholder(
            false,
            SYSTEM_PLACEHOLDER_VENDOR,
            SYSTEM_PLACEHOLDER_MODEL
        ));
        assert!(!is_macos_system_placeholder(
            true,
            SYSTEM_PLACEHOLDER_VENDOR,
            SYSTEM_PLACEHOLDER_MODEL
        ));
        assert!(!is_macos_system_placeholder(false, 0x0610, 0xA032));

        let start = Instant::now();
        assert_eq!(
            remaining_retire_grace(start, start + Duration::from_millis(500)),
            Duration::from_millis(2_000)
        );
        assert_eq!(
            remaining_retire_grace(start, start + Duration::from_secs(3)),
            Duration::ZERO
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_virtual_display_probe_runs_safely_at_runtime() {
        use crate::modules::virtual_display::VirtualDisplayDriver;

        let ctrl = MacOsVirtualDisplayController::new();
        let cap = ctrl.probe();
        assert_eq!(
            cap.backend,
            kfr_core::extensions::virtual_display::VirtualDisplayBackendKind::MacOsCoreGraphics
        );
        assert!(!cap.detail.is_empty());
    }
}
