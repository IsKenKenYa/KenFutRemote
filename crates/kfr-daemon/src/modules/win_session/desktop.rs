// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0)
// Copyright (c) CrossDesk Authors (GPL-3.0-only)
// Adapted from RustDesk (src/platform/windows.cc lines 294-370, commit e78e6ab, AGPL-3.0)
// and CrossDesk (apps/desktop/src/platform/windows/service/service_host.cpp, commit cc2ca42, GPL-3.0).

//! Windows 输入桌面探测与当前线程桌面切换（穿透 Winlogon 锁屏与 UAC 安全桌面）。

use super::{DesktopSnapshot, InputDesktopKind, Session0Error};

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    use super::{
        DesktopSnapshot, InputDesktopKind, Session0Error,
        super::{classify_desktop_name, process::active_console_session_id},
    };

    type Handle = *mut c_void;
    type Bool = i32;

    const UOI_NAME: u32 = 2;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DESKTOP_READOBJECTS: u32 = 0x0001;
    const DESKTOP_CREATEWINDOW: u32 = 0x0002;
    const DESKTOP_CREATEMENU: u32 = 0x0004;
    const DESKTOP_HOOKCONTROL: u32 = 0x0008;
    const DESKTOP_ENUMERATE: u32 = 0x0040;
    const DESKTOP_WRITEOBJECTS: u32 = 0x0080;
    const DESKTOP_SWITCHDESKTOP: u32 = 0x0100;

    const FULL_INPUT_DESKTOP_ACCESS: u32 = DESKTOP_CREATEMENU
        | DESKTOP_CREATEWINDOW
        | DESKTOP_ENUMERATE
        | DESKTOP_HOOKCONTROL
        | DESKTOP_WRITEOBJECTS
        | DESKTOP_READOBJECTS
        | DESKTOP_SWITCHDESKTOP
        | GENERIC_WRITE;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenInputDesktop(dw_flags: u32, f_inherit: Bool, dw_desired_access: u32) -> Handle;
        fn GetThreadDesktop(dw_thread_id: u32) -> Handle;
        fn SetThreadDesktop(h_desktop: Handle) -> Bool;
        fn CloseDesktop(h_desktop: Handle) -> Bool;
        fn GetUserObjectInformationW(
            h_obj: Handle,
            n_index: u32,
            pv_info: *mut c_void,
            n_length: u32,
            lpn_length_needed: *mut u32,
        ) -> Bool;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn GetLastError() -> u32;
    }

    fn read_desktop_name(desk: Handle) -> Option<String> {
        if desk.is_null() {
            return None;
        }
        let mut buf = [0u16; 256];
        let mut needed: u32 = 0;
        let ok = unsafe {
            GetUserObjectInformationW(
                desk,
                UOI_NAME,
                buf.as_mut_ptr().cast(),
                (buf.len() * std::mem::size_of::<u16>()) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    pub fn query_input_desktop() -> Result<DesktopSnapshot, Session0Error> {
        let input = unsafe { OpenInputDesktop(0, 0, GENERIC_READ) };
        if input.is_null() {
            return Err(Session0Error::DesktopOpenFailed(unsafe { GetLastError() }));
        }
        let input_name = read_desktop_name(input).unwrap_or_default();
        let current = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        let current_name = read_desktop_name(current).unwrap_or_default();
        unsafe {
            let _ = CloseDesktop(input);
        }
        let kind = classify_desktop_name(&input_name);
        Ok(DesktopSnapshot {
            active_console_session_id: active_console_session_id().ok(),
            secure_desktop: kind.is_secure_desktop(),
            desktop: kind,
            thread_matches_input: !input_name.is_empty()
                && input_name.eq_ignore_ascii_case(&current_name),
        })
    }

    pub fn is_input_desktop_selected() -> bool {
        query_input_desktop()
            .map(|snap| snap.thread_matches_input)
            .unwrap_or(false)
    }

    pub fn select_input_desktop() -> Result<InputDesktopKind, Session0Error> {
        let desktop = unsafe { OpenInputDesktop(0, 0, FULL_INPUT_DESKTOP_ACCESS) };
        if desktop.is_null() {
            return Err(Session0Error::DesktopOpenFailed(unsafe { GetLastError() }));
        }
        let old = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        if unsafe { SetThreadDesktop(desktop) } == 0 {
            let err = unsafe { GetLastError() };
            unsafe {
                let _ = CloseDesktop(desktop);
            }
            return Err(Session0Error::DesktopSwitchFailed(err));
        }
        let name = read_desktop_name(desktop).unwrap_or_default();
        if !old.is_null() && old != desktop {
            unsafe {
                let _ = CloseDesktop(old);
            }
        }
        Ok(classify_desktop_name(&name))
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{DesktopSnapshot, InputDesktopKind, Session0Error};

    pub fn query_input_desktop() -> Result<DesktopSnapshot, Session0Error> {
        Err(Session0Error::UnsupportedPlatform)
    }

    pub fn is_input_desktop_selected() -> bool {
        false
    }

    pub fn select_input_desktop() -> Result<InputDesktopKind, Session0Error> {
        Err(Session0Error::UnsupportedPlatform)
    }
}

pub use imp::{is_input_desktop_selected, query_input_desktop, select_input_desktop};

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn non_windows_reports_explicit_unsupported_error() {
        assert_eq!(query_input_desktop(), Err(Session0Error::UnsupportedPlatform));
        assert_eq!(select_input_desktop(), Err(Session0Error::UnsupportedPlatform));
        assert!(!is_input_desktop_selected());
    }
}
