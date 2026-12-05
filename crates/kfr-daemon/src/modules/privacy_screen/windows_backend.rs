// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0)
// Copyright (c) CrossDesk Authors (GPL-3.0-only)
// Adapted from RustDesk (src/privacy_mode/{win_exclude_from_capture.rs, win_topmost_window.rs}, commit e78e6ab, AGPL-3.0)
// and CrossDesk (apps/desktop/src/platform/windows/privacy/privacy_backend_win.cpp, commit cc2ca42, GPL-3.0).

//! Windows 原生隐私屏遮罩实现（`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` + 紧急热键 + `BlockInput`）。

use super::controller::PrivacyPlatformOps;
#[cfg(not(windows))]
use super::controller::{PrivacyBackendError, PrivacyCapabilities, WindowsPrivacyMethod};

pub(super) fn create_platform_privacy_ops() -> Box<dyn PrivacyPlatformOps> {
    #[cfg(windows)]
    {
        Box::new(imp::WindowsPrivacyOps::new())
    }
    #[cfg(not(windows))]
    {
        Box::new(NonWindowsPrivacyOps)
    }
}

#[cfg(not(windows))]
struct NonWindowsPrivacyOps;

#[cfg(not(windows))]
impl PrivacyPlatformOps for NonWindowsPrivacyOps {
    fn probe(&self) -> PrivacyCapabilities {
        PrivacyCapabilities {
            supported: false,
            method: WindowsPrivacyMethod::Unsupported,
            can_block_local_input: false,
            reason: "Windows WDA_EXCLUDEFROMCAPTURE 隐私屏后端仅在 Windows 平台运行（macOS 由原生 MacPrivacyScreenController 提供）".to_owned(),
        }
    }

    fn enable(
        &mut self,
        _method: WindowsPrivacyMethod,
        _block_local_input: bool,
    ) -> Result<usize, PrivacyBackendError> {
        Err(PrivacyBackendError::Unsupported(self.probe().reason))
    }

    fn disable(&mut self) -> Result<(), PrivacyBackendError> {
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::{OsStr, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};

    use super::super::controller::{
        PrivacyBackendError, PrivacyCapabilities, PrivacyPlatformOps, WDA_EXCLUDEFROMCAPTURE,
        WDA_NONE, WindowsPrivacyMethod, evaluate_windows_privacy_support,
    };

    type Handle = *mut c_void;
    type Hwnd = *mut c_void;
    type Hmodule = *mut c_void;
    type Bool = i32;

    const SM_REMOTESESSION: i32 = 0x1000;
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const WM_QUIT: u32 = 0x0012;
    const WM_HOTKEY: u32 = 0x0312;
    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_NOREPEAT: u32 = 0x4000;
    const VK_F12: u32 = 0x7B;
    const EMERGENCY_HOTKEY_ID: i32 = 0x4B46;

    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> Hmodule;
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> Hmodule;
        fn FreeLibrary(h_lib_module: Hmodule) -> Bool;
        fn GetProcAddress(h_module: Hmodule, lp_proc_name: *const i8) -> *const c_void;
        fn GetCurrentThreadId() -> u32;
        fn GetLastError() -> u32;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmIsCompositionEnabled(pf_enabled: *mut Bool) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn EnumDisplayMonitors(
            hdc: Handle,
            lprc_clip: *const Rect,
            lpfn_enum: unsafe extern "system" fn(Handle, Handle, *mut Rect, isize) -> Bool,
            dw_data: isize,
        ) -> Bool;
        fn GetMonitorInfoW(h_monitor: Handle, lpmi: *mut MonitorInfo) -> Bool;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: Hwnd,
            h_menu: Handle,
            h_instance: Hmodule,
            lp_param: *mut c_void,
        ) -> Hwnd;
        fn DestroyWindow(h_wnd: Hwnd) -> Bool;
        fn SetWindowDisplayAffinity(h_wnd: Hwnd, dw_affinity: u32) -> Bool;
        fn RegisterHotKey(h_wnd: Hwnd, id: i32, fs_modifiers: u32, vk: u32) -> Bool;
        fn UnregisterHotKey(h_wnd: Hwnd, id: i32) -> Bool;
        fn BlockInput(f_block_it: Bool) -> Bool;
        fn GetMessageW(lp_msg: *mut Msg, h_wnd: Hwnd, w_msg_filter_min: u32, w_msg_filter_max: u32) -> Bool;
        fn PostThreadMessageW(id_thread: u32, msg: u32, w_param: usize, l_param: isize) -> Bool;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn enum_monitor_cb(
        h_monitor: Handle,
        _hdc: Handle,
        _lprc: *mut Rect,
        l_param: isize,
    ) -> Bool {
        let rects = unsafe { &mut *(l_param as *mut Vec<Rect>) };
        let mut info = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
            rc_monitor: Rect { left: 0, top: 0, right: 0, bottom: 0 },
            rc_work: Rect { left: 0, top: 0, right: 0, bottom: 0 },
            dw_flags: 0,
        };
        if unsafe { GetMonitorInfoW(h_monitor, &mut info) } != 0 {
            rects.push(info.rc_monitor);
        }
        1
    }

    fn query_os_version() -> (u32, u32) {
        let ntdll = wide("ntdll.dll");
        let module = unsafe { GetModuleHandleW(ntdll.as_ptr()) };
        if module.is_null() {
            return (0, 0);
        }
        let proc = unsafe { GetProcAddress(module, c"RtlGetVersion".as_ptr()) };
        if proc.is_null() {
            return (0, 0);
        }
        let rtl_get_version: unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32 =
            unsafe { std::mem::transmute(proc) };
        let mut info = RtlOsVersionInfoW {
            dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
            dw_major_version: 0,
            dw_minor_version: 0,
            dw_build_number: 0,
            dw_platform_id: 0,
            sz_csd_version: [0; 128],
        };
        if unsafe { rtl_get_version(&mut info) } == 0 {
            (info.dw_major_version, info.dw_build_number)
        } else {
            (0, 0)
        }
    }

    fn has_magnification_dll() -> bool {
        let mag = wide("Magnification.dll");
        let h = unsafe { LoadLibraryW(mag.as_ptr()) };
        if h.is_null() {
            return false;
        }
        let ok = unsafe { !GetProcAddress(h, c"MagInitialize".as_ptr()).is_null() };
        unsafe {
            let _ = FreeLibrary(h);
        }
        ok
    }

    pub struct WindowsPrivacyOps {
        worker_tid: Option<u32>,
        worker: Option<JoinHandle<()>>,
        blocked_input: bool,
        unblock_failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Default for WindowsPrivacyOps {
        fn default() -> Self {
            Self::new()
        }
    }

    impl WindowsPrivacyOps {
        pub fn new() -> Self {
            Self {
                worker_tid: None,
                worker: None,
                blocked_input: false,
                unblock_failed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }
        }
    }

    impl PrivacyPlatformOps for WindowsPrivacyOps {
        fn probe(&self) -> PrivacyCapabilities {
            let (major, build) = query_os_version();
            let mut composed: Bool = 0;
            let dwm_ok = unsafe { DwmIsCompositionEnabled(&mut composed) } == 0 && composed != 0;
            let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
            let mag = has_magnification_dll();
            evaluate_windows_privacy_support(major, build, dwm_ok, remote, mag)
        }

        fn enable(
            &mut self,
            method: WindowsPrivacyMethod,
            block_local_input: bool,
        ) -> Result<usize, PrivacyBackendError> {
            let _ = self.disable();
            let mut rects: Vec<Rect> = Vec::new();
            unsafe {
                let _ = EnumDisplayMonitors(
                    null_mut(),
                    null(),
                    enum_monitor_cb,
                    (&mut rects as *mut Vec<Rect>) as isize,
                );
            }
            if rects.is_empty() {
                return Err(PrivacyBackendError::OverlayFailed(
                    "未枚举到物理显示器矩形区域".to_owned(),
                ));
            }
            let monitor_count = rects.len();
            let (tx, rx) = mpsc::sync_channel::<Result<u32, String>>(1);
            self.unblock_failed
                .store(false, std::sync::atomic::Ordering::Release);
            let unblock_failed = std::sync::Arc::clone(&self.unblock_failed);
            let handle = thread::Builder::new()
                .name("kfr-win-privacy".to_owned())
                .spawn(move || {
                    let tid = unsafe { GetCurrentThreadId() };
                    let class_name = wide("STATIC");
                    let title = wide("KenFutRemotePrivacyCover");
                    let hinst = unsafe { GetModuleHandleW(null()) };
                    let mut windows: Vec<Hwnd> = Vec::with_capacity(rects.len());
                    for r in &rects {
                        let hwnd = unsafe {
                            CreateWindowExW(
                                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                                class_name.as_ptr(),
                                title.as_ptr(),
                                WS_POPUP | WS_VISIBLE,
                                r.left,
                                r.top,
                                (r.right - r.left).max(1),
                                (r.bottom - r.top).max(1),
                                null_mut(),
                                null_mut(),
                                hinst,
                                null_mut(),
                            )
                        };
                        if hwnd.is_null() {
                            let code = unsafe { GetLastError() };
                            for w in windows {
                                unsafe {
                                    let _ = DestroyWindow(w);
                                }
                            }
                            let _ = tx.send(Err(format!("CreateWindowExW 失败（错误码 {code}）")));
                            return;
                        }
                        if method == WindowsPrivacyMethod::ExcludeFromCapture
                            && unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } == 0
                        {
                            let code = unsafe { GetLastError() };
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                            for w in windows {
                                unsafe {
                                    let _ = DestroyWindow(w);
                                }
                            }
                            let _ = tx.send(Err(format!(
                                "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) 失败（错误码 {code}）"
                            )));
                            return;
                        }
                        windows.push(hwnd);
                    }
                    let hotkey_ok = unsafe {
                        RegisterHotKey(
                            null_mut(),
                            EMERGENCY_HOTKEY_ID,
                            MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                            VK_F12,
                        ) != 0
                    };
                    // Windows 要求 BlockInput(1) 与 BlockInput(0) 必须由同一线程调用。
                    let input_blocked = if block_local_input {
                        if unsafe { BlockInput(1) != 0 } {
                            true
                        } else {
                            if hotkey_ok {
                                unsafe {
                                    let _ = UnregisterHotKey(null_mut(), EMERGENCY_HOTKEY_ID);
                                }
                            }
                            for hwnd in windows {
                                unsafe {
                                    let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
                                    let _ = DestroyWindow(hwnd);
                                }
                            }
                            let _ = tx.send(Err("BlockInput(1) 被系统拒绝（需管理员或 SYSTEM 权限）".to_owned()));
                            return;
                        }
                    } else {
                        false
                    };
                    let _ = tx.send(Ok(tid));
                    let mut msg = Msg {
                        hwnd: null_mut(),
                        message: 0,
                        w_param: 0,
                        l_param: 0,
                        time: 0,
                        pt_x: 0,
                        pt_y: 0,
                    };
                    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
                        if msg.message == WM_HOTKEY && msg.w_param == EMERGENCY_HOTKEY_ID as usize {
                            break;
                        }
                    }
                    if input_blocked {
                        let restored = unsafe { BlockInput(0) };
                        if restored == 0 {
                            unblock_failed.store(true, std::sync::atomic::Ordering::Release);
                            tracing::error!("BlockInput(0) 恢复本地输入失败");
                        }
                    }
                    if hotkey_ok {
                        unsafe {
                            let _ = UnregisterHotKey(null_mut(), EMERGENCY_HOTKEY_ID);
                        }
                    }
                    for hwnd in windows {
                        unsafe {
                            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                })
                .map_err(|err| PrivacyBackendError::OverlayFailed(err.to_string()))?;

            match rx.recv() {
                Ok(Ok(tid)) => {
                    self.worker_tid = Some(tid);
                    self.worker = Some(handle);
                    self.blocked_input = block_local_input;
                    Ok(monitor_count)
                }
                Ok(Err(msg)) => {
                    let _ = handle.join();
                    Err(PrivacyBackendError::OverlayFailed(msg))
                }
                Err(_) => {
                    let _ = handle.join();
                    Err(PrivacyBackendError::OverlayFailed("隐私遮罩线程意外退出".to_owned()))
                }
            }
        }

        fn disable(&mut self) -> Result<(), PrivacyBackendError> {
            self.blocked_input = false;
            if let Some(tid) = self.worker_tid.take() {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
                }
            }
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
            if self
                .unblock_failed
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                return Err(PrivacyBackendError::RecoveryFailed(
                    "BlockInput(0) 返回失败，本地键鼠输入可能仍受限".to_owned(),
                ));
            }
            Ok(())
        }
    }

    impl Drop for WindowsPrivacyOps {
        fn drop(&mut self) {
            let _ = self.disable();
        }
    }
}
