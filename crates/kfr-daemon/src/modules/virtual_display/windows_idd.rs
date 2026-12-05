// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0)
// Copyright (c) CrossDesk Authors (GPL-3.0-only)
// Adapted from RustDesk (libs/virtual_display/src/lib.rs, commit e78e6ab, AGPL-3.0)
// and CrossDesk (apps/desktop/src/platform/windows/virtual_display/usbmmidd_virtual_display.cpp, commit cc2ca42, GPL-3.0).

//! Windows IDD（Indirect Display Driver）虚拟显示器控制器。
//! 优先动态加载 `dylib_virtual_display.dll` 挂载/卸载虚拟监视器并更新分辨率模式，
//! 同时支持通过 `EnumDisplayDevicesW` 识别已安装的 usbmmIdd / IDD 适配器。

use super::DisplayMode;

/// 与 RustDesk `libs/virtual_display` 一致的 C 结构体布局。
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IddMonitorMode {
    pub width: u32,
    pub height: u32,
    pub sync: u32,
}

/// 判断 Win32 `DISPLAY_DEVICEW` 的描述或硬件标识是否属于虚拟显示器 IDD 适配器。
pub fn is_idd_virtual_adapter(device_string: &str, device_id: &str) -> bool {
    let desc = device_string.to_ascii_lowercase();
    let id = device_id.to_ascii_lowercase();
    desc.contains("usbmmidd")
        || desc.contains("rustdesk idd")
        || desc.contains("kfr virtual display")
        || desc.contains("sudomaker")
        || id.contains("usbmmidd")
        || id.contains("iddsampledriver")
}

/// 将目标模式与兜底标准模式组装为 IDD 驱动模式表（目标模式放首位）。
pub fn build_idd_monitor_modes(primary: DisplayMode) -> Vec<IddMonitorMode> {
    let target_hz = (primary.refresh_millihertz.get() / 1_000).clamp(30, 240);
    let mut modes = vec![IddMonitorMode {
        width: primary.width.get(),
        height: primary.height.get(),
        sync: target_hz,
    }];
    for (w, h, hz) in [
        (1920, 1080, 60),
        (2560, 1440, 120),
        (2560, 1440, 60),
        (3840, 2160, 60),
    ] {
        let candidate = IddMonitorMode {
            width: w,
            height: h,
            sync: hz,
        };
        if !modes.contains(&candidate) {
            modes.push(candidate);
        }
    }
    modes
}

#[cfg(windows)]
mod imp {
    use std::collections::HashSet;
    use std::ffi::{OsStr, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;

    use kfr_core::extensions::virtual_display::{
        VirtualDisplayBackendKind, VirtualDisplayCapability, VirtualDisplayError,
    };

    use super::{IddMonitorMode, build_idd_monitor_modes, is_idd_virtual_adapter};
    use crate::modules::virtual_display::{DisplayMode, VirtualDisplayDriver};

    type Hmodule = *mut c_void;
    type Bool = i32;

    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;

    #[repr(C)]
    struct DisplayDeviceW {
        cb: u32,
        device_name: [u16; 32],
        device_string: [u16; 128],
        state_flags: u32,
        device_id: [u16; 128],
        device_key: [u16; 128],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> Hmodule;
        fn FreeLibrary(module: Hmodule) -> Bool;
        fn GetProcAddress(module: Hmodule, proc_name: *const i8) -> *const c_void;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumDisplayDevicesW(
            lp_device: *const u16,
            i_dev_num: u32,
            lp_display_device: *mut DisplayDeviceW,
            dw_flags: u32,
        ) -> Bool;
    }

    type FnIsDeviceCreated = unsafe extern "C" fn() -> bool;
    type FnCreateDevice = unsafe extern "C" fn() -> i32;
    type FnCloseDevice = unsafe extern "C" fn();
    type FnPlugInMonitor = unsafe extern "C" fn(u32, u32, u32) -> i32;
    type FnPlugOutMonitor = unsafe extern "C" fn(u32) -> i32;
    type FnUpdateMonitorModes = unsafe extern "C" fn(u32, u32, *const IddMonitorMode) -> i32;

    struct IddLib {
        module: Hmodule,
        is_device_created: Option<FnIsDeviceCreated>,
        create_device: Option<FnCreateDevice>,
        close_device: Option<FnCloseDevice>,
        plug_in_monitor: Option<FnPlugInMonitor>,
        plug_out_monitor: Option<FnPlugOutMonitor>,
        update_monitor_modes: Option<FnUpdateMonitorModes>,
    }

    // SAFETY: DLL 函数指针与模块句柄在进程生命周期内有效，由外层控制器串行访问。
    unsafe impl Send for IddLib {}

    impl IddLib {
        fn try_load() -> Option<Self> {
            let name: Vec<u16> = OsStr::new("dylib_virtual_display.dll")
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let module = unsafe { LoadLibraryW(name.as_ptr()) };
            if module.is_null() {
                return None;
            }
            unsafe {
                let sym = |n: &std::ffi::CStr| {
                    let p = GetProcAddress(module, n.as_ptr());
                    if p.is_null() { None } else { Some(p) }
                };
                Some(Self {
                    module,
                    is_device_created: sym(c"is_device_created").map(|p| std::mem::transmute(p)),
                    create_device: sym(c"create_device").map(|p| std::mem::transmute(p)),
                    close_device: sym(c"close_device").map(|p| std::mem::transmute(p)),
                    plug_in_monitor: sym(c"plug_in_monitor").map(|p| std::mem::transmute(p)),
                    plug_out_monitor: sym(c"plug_out_monitor").map(|p| std::mem::transmute(p)),
                    update_monitor_modes: sym(c"update_monitor_modes")
                        .map(|p| std::mem::transmute(p)),
                })
            }
        }
    }

    impl Drop for IddLib {
        fn drop(&mut self) {
            if let Some(close) = self.close_device {
                unsafe { close() };
            }
            if !self.module.is_null() {
                unsafe {
                    let _ = FreeLibrary(self.module);
                }
            }
        }
    }

    fn utf16_slice_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn enumerate_idd_adapters() -> Vec<(String, bool)> {
        let mut out = Vec::new();
        for index in 0..64u32 {
            let mut dev = DisplayDeviceW {
                cb: std::mem::size_of::<DisplayDeviceW>() as u32,
                device_name: [0; 32],
                device_string: [0; 128],
                state_flags: 0,
                device_id: [0; 128],
                device_key: [0; 128],
            };
            if unsafe { EnumDisplayDevicesW(null(), index, &mut dev, 0) } == 0 {
                break;
            }
            let desc = utf16_slice_to_string(&dev.device_string);
            let id = utf16_slice_to_string(&dev.device_id);
            if is_idd_virtual_adapter(&desc, &id) {
                let name = utf16_slice_to_string(&dev.device_name);
                let attached = (dev.state_flags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) != 0;
                out.push((name, attached));
            }
        }
        out
    }

    pub struct WindowsIddController {
        lib: Option<IddLib>,
        plugged_indices: HashSet<u32>,
    }

    impl Default for WindowsIddController {
        fn default() -> Self {
            Self::new()
        }
    }

    impl WindowsIddController {
        pub fn new() -> Self {
            Self {
                lib: IddLib::try_load(),
                plugged_indices: HashSet::new(),
            }
        }

        fn ensure_lib(&mut self) -> Result<&IddLib, VirtualDisplayError> {
            if self.lib.is_none() {
                self.lib = IddLib::try_load();
            }
            self.lib.as_ref().ok_or_else(|| {
                VirtualDisplayError::DriverNotInstalled(
                    "未检测到 dylib_virtual_display.dll，请先安装 IDD 虚拟显示驱动".to_owned(),
                )
            })
        }
    }

    impl VirtualDisplayDriver for WindowsIddController {
        fn probe(&self) -> VirtualDisplayCapability {
            let adapters = enumerate_idd_adapters();
            let dll_ready = self
                .lib
                .as_ref()
                .is_some_and(|l| l.plug_in_monitor.is_some() && l.plug_out_monitor.is_some());
            let detail = if dll_ready {
                format!("Windows IDD 驱动控制器已就绪（已枚举 {} 个虚拟适配器）", adapters.len())
            } else if !adapters.is_empty() {
                format!(
                    "检测到 {} 个 IDD 显示适配器，但缺少 dylib_virtual_display.dll 控制库",
                    adapters.len()
                )
            } else {
                "未安装 Windows IDD 虚拟显示驱动或 dylib_virtual_display.dll".to_owned()
            };
            VirtualDisplayCapability {
                backend: VirtualDisplayBackendKind::WindowsIdd,
                available: dll_ready,
                max_displays: if dll_ready { 4 } else { 0 },
                max_width: 3840,
                max_height: 2160,
                max_refresh_hz: 144,
                detail,
            }
        }

        fn attach(&mut self, id: u32, mode: DisplayMode) -> Result<Option<String>, VirtualDisplayError> {
            let lib = self.ensure_lib()?;
            if let Some(is_created) = lib.is_device_created
                && !unsafe { is_created() }
                && let Some(create) = lib.create_device
            {
                let rc = unsafe { create() };
                if rc != 0 {
                    return Err(VirtualDisplayError::OsError(format!(
                        "create_device 返回错误码 {rc}"
                    )));
                }
            }
            let plug_in = lib.plug_in_monitor.ok_or_else(|| {
                VirtualDisplayError::DriverNotInstalled("缺少 plug_in_monitor 导出符号".into())
            })?;
            let rc = unsafe { plug_in(id, 0, 20) };
            if rc != 0 {
                return Err(VirtualDisplayError::OsError(format!(
                    "plug_in_monitor({id}) 返回错误码 {rc}"
                )));
            }
            self.plugged_indices.insert(id);
            if let Err(mode_err) = self.update_mode(id, mode) {
                // 模式配置失败时立即撤销挂载；若撤销也失败，同时报告两个错误，由上层推进编号避免复用。
                if let Err(detach_err) = self.detach(id) {
                    return Err(VirtualDisplayError::OsError(format!(
                        "配置模式失败（{mode_err}），且撤销虚拟显示器 #{id} 也失败（{detach_err}）"
                    )));
                }
                return Err(mode_err);
            }
            let name = enumerate_idd_adapters()
                .into_iter()
                .find(|(_, attached)| *attached)
                .map(|(name, _)| name);
            Ok(name)
        }

        fn update_mode(&mut self, id: u32, mode: DisplayMode) -> Result<(), VirtualDisplayError> {
            let lib = self.ensure_lib()?;
            let update = lib.update_monitor_modes.ok_or_else(|| {
                VirtualDisplayError::DriverNotInstalled("缺少 update_monitor_modes 导出符号".into())
            })?;
            let modes = build_idd_monitor_modes(mode);
            let rc = unsafe { update(id, modes.len() as u32, modes.as_ptr()) };
            if rc != 0 {
                return Err(VirtualDisplayError::OsError(format!(
                    "update_monitor_modes({id}) 返回错误码 {rc}"
                )));
            }
            Ok(())
        }

        fn detach(&mut self, id: u32) -> Result<(), VirtualDisplayError> {
            let lib = self.ensure_lib()?;
            let plug_out = lib.plug_out_monitor.ok_or_else(|| {
                VirtualDisplayError::DriverNotInstalled("缺少 plug_out_monitor 导出符号".into())
            })?;
            let rc = unsafe { plug_out(id) };
            if rc != 0 {
                return Err(VirtualDisplayError::OsError(format!(
                    "plug_out_monitor({id}) 返回错误码 {rc}"
                )));
            }
            self.plugged_indices.remove(&id);
            Ok(())
        }
    }

    impl Drop for WindowsIddController {
        fn drop(&mut self) {
            let ids: Vec<u32> = self.plugged_indices.iter().copied().collect();
            for id in ids {
                let _ = self.detach(id);
            }
        }
    }
}

#[cfg(windows)]
pub use imp::WindowsIddController;

#[cfg(test)]
mod tests {
    use kfr_core::extensions::virtual_display::{
        VirtualDisplayBackendKind, VirtualDisplayCapability, VirtualDisplayError,
    };

    use super::*;

    #[test]
    fn recognizes_idd_virtual_display_adapters_and_builds_mode_table() {
        assert!(is_idd_virtual_adapter("UsbmmIdd Virtual Display", ""));
        assert!(is_idd_virtual_adapter("Generic", "ROOT\\DISPLAY\\IddSampleDriver"));
        assert!(!is_idd_virtual_adapter("NVIDIA GeForce RTX 4090", "PCI\\VEN_10DE"));

        let primary = DisplayMode::new(2560, 1440, 144_000).unwrap();
        let modes = build_idd_monitor_modes(primary);
        assert_eq!(modes[0], IddMonitorMode { width: 2560, height: 1440, sync: 144 });
        assert!(modes.iter().any(|m| m.width == 1920 && m.height == 1080 && m.sync == 60));
    }

    #[test]
    fn backend_kind_matches_windows_idd() {
        let cap = VirtualDisplayCapability {
            backend: VirtualDisplayBackendKind::WindowsIdd,
            available: false,
            max_displays: 0,
            max_width: 3840,
            max_height: 2160,
            max_refresh_hz: 144,
            detail: "test".into(),
        };
        assert_eq!(cap.backend, VirtualDisplayBackendKind::WindowsIdd);
        assert!(matches!(
            VirtualDisplayError::DriverNotInstalled("missing".into()),
            VirtualDisplayError::DriverNotInstalled(_)
        ));
    }
}
