// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0)
// Copyright (c) CrossDesk Authors (GPL-3.0-only)
// Adapted from RustDesk (src/platform/windows.rs lines 947-1005 & windows.cc lines 220-291, commit e78e6ab, AGPL-3.0)
// and CrossDesk (apps/desktop/src/platform/windows/service/service_host.cpp, commit cc2ca42, GPL-3.0).

//! Windows Session 0 跨会话进程拉起（WTSQueryUserToken / CreateProcessAsUserW）与 SendSAS（Ctrl+Alt+Del）。

use super::{HelperLaunchSpec, SasDispatchResult, Session0Error};

#[cfg(windows)]
mod imp {
    use std::ffi::{OsStr, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use std::sync::Mutex;

    static SAS_POLICY_LOCK: Mutex<()> = Mutex::new(());

    use super::{
        HelperLaunchSpec, SasDispatchResult, Session0Error,
        super::{HelperLaunchTarget, build_windows_command_line, sas_policy_needs_override},
    };

    type Handle = *mut c_void;
    type Hkey = *mut c_void;
    type Hmodule = *mut c_void;
    type Bool = i32;

    const INVALID_SESSION_ID: u32 = 0xFFFF_FFFF;
    const TOKEN_ALL_ACCESS: u32 = 0x000F_01FF;
    const SECURITY_IMPERSONATION: u32 = 2;
    const TOKEN_PRIMARY: u32 = 1;
    const TOKEN_SESSION_ID: u32 = 12;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
    const SW_SHOW: u16 = 5;

    const HKEY_LOCAL_MACHINE: Hkey = 0x8000_0002usize as Hkey;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_DWORD: u32 = 4;
    const ERROR_SUCCESS: i32 = 0;

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: Handle,
        h_std_output: Handle,
        h_std_error: Handle,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: Handle,
        h_thread: Handle,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WTSGetActiveConsoleSessionId() -> u32;
        fn GetCurrentProcess() -> Handle;
        fn CloseHandle(h_object: Handle) -> Bool;
        fn GetLastError() -> u32;
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> Hmodule;
        fn FreeLibrary(h_lib_module: Hmodule) -> Bool;
        fn GetProcAddress(h_module: Hmodule, lp_proc_name: *const i8) -> *const c_void;
    }

    #[link(name = "wtsapi32")]
    unsafe extern "system" {
        fn WTSQueryUserToken(session_id: u32, ph_token: *mut Handle) -> Bool;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process_handle: Handle, desired_access: u32, token_handle: *mut Handle) -> Bool;
        fn DuplicateTokenEx(
            h_existing_token: Handle,
            dw_desired_access: u32,
            lp_token_attributes: *const c_void,
            impersonation_level: u32,
            token_type: u32,
            ph_new_token: *mut Handle,
        ) -> Bool;
        fn SetTokenInformation(
            token_handle: Handle,
            token_information_class: u32,
            token_information: *const c_void,
            token_information_length: u32,
        ) -> Bool;
        fn CreateProcessAsUserW(
            h_token: Handle,
            lp_application_name: *const u16,
            lp_command_line: *mut u16,
            lp_process_attributes: *const c_void,
            lp_thread_attributes: *const c_void,
            b_inherit_handles: Bool,
            dw_creation_flags: u32,
            lp_environment: *mut c_void,
            lp_current_directory: *const u16,
            lp_startup_info: *const StartupInfoW,
            lp_process_information: *mut ProcessInformation,
        ) -> Bool;
        fn RegOpenKeyExW(
            h_key: Hkey,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut Hkey,
        ) -> i32;
        fn RegQueryValueExW(
            h_key: Hkey,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            h_key: Hkey,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegDeleteValueW(h_key: Hkey, lp_value_name: *const u16) -> i32;
        fn RegCloseKey(h_key: Hkey) -> i32;
    }

    #[link(name = "userenv")]
    unsafe extern "system" {
        fn CreateEnvironmentBlock(lp_environment: *mut *mut c_void, h_token: Handle, b_inherit: Bool) -> Bool;
        fn DestroyEnvironmentBlock(lp_environment: *mut c_void) -> Bool;
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn active_console_session_id() -> Result<u32, Session0Error> {
        let sid = unsafe { WTSGetActiveConsoleSessionId() };
        if sid == INVALID_SESSION_ID {
            Err(Session0Error::NoActiveConsoleSession)
        } else {
            Ok(sid)
        }
    }

    fn acquire_session_token(session_id: u32, target: HelperLaunchTarget) -> Result<Handle, Session0Error> {
        match target {
            HelperLaunchTarget::ActiveUser => {
                let mut user_token: Handle = null_mut();
                if unsafe { WTSQueryUserToken(session_id, &mut user_token) } == 0 {
                    return Err(Session0Error::TokenAcquireFailed {
                        operation: "WTSQueryUserToken",
                        code: unsafe { GetLastError() },
                    });
                }
                let mut primary: Handle = null_mut();
                let ok = unsafe {
                    DuplicateTokenEx(
                        user_token,
                        TOKEN_ALL_ACCESS,
                        null(),
                        SECURITY_IMPERSONATION,
                        TOKEN_PRIMARY,
                        &mut primary,
                    )
                };
                unsafe {
                    let _ = CloseHandle(user_token);
                }
                if ok == 0 {
                    return Err(Session0Error::TokenAcquireFailed {
                        operation: "DuplicateTokenEx",
                        code: unsafe { GetLastError() },
                    });
                }
                Ok(primary)
            }
            HelperLaunchTarget::SystemInteractive => {
                let mut self_token: Handle = null_mut();
                if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut self_token) } == 0 {
                    return Err(Session0Error::TokenAcquireFailed {
                        operation: "OpenProcessToken",
                        code: unsafe { GetLastError() },
                    });
                }
                let mut primary: Handle = null_mut();
                let dup_ok = unsafe {
                    DuplicateTokenEx(
                        self_token,
                        TOKEN_ALL_ACCESS,
                        null(),
                        SECURITY_IMPERSONATION,
                        TOKEN_PRIMARY,
                        &mut primary,
                    )
                };
                unsafe {
                    let _ = CloseHandle(self_token);
                }
                if dup_ok == 0 {
                    return Err(Session0Error::TokenAcquireFailed {
                        operation: "DuplicateTokenEx",
                        code: unsafe { GetLastError() },
                    });
                }
                let sid_ok = unsafe {
                    SetTokenInformation(
                        primary,
                        TOKEN_SESSION_ID,
                        (&session_id as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    )
                };
                if sid_ok == 0 {
                    let err = unsafe { GetLastError() };
                    unsafe {
                        let _ = CloseHandle(primary);
                    }
                    return Err(Session0Error::TokenAcquireFailed {
                        operation: "SetTokenInformation(TokenSessionId)",
                        code: err,
                    });
                }
                Ok(primary)
            }
        }
    }

    pub fn launch_in_session(spec: &HelperLaunchSpec) -> Result<u32, Session0Error> {
        let exe_str = spec
            .executable
            .to_str()
            .ok_or(Session0Error::InvalidArgument("可执行文件路径包含非 UTF-8 字符"))?;
        let cmd_line = build_windows_command_line(exe_str, &spec.args)?;
        let mut cmd_wide = to_wide_nul(&cmd_line);
        let mut desktop_wide = to_wide_nul(if spec.desktop_name.is_empty() {
            r"winsta0\default"
        } else {
            &spec.desktop_name
        });

        let token = acquire_session_token(spec.session_id, spec.target)?;
        let mut env_block: *mut c_void = null_mut();
        let mut flags = DETACHED_PROCESS;
        if spec.target == HelperLaunchTarget::ActiveUser
            && unsafe { CreateEnvironmentBlock(&mut env_block, token, 0) } != 0
            && !env_block.is_null()
        {
            flags |= CREATE_UNICODE_ENVIRONMENT;
        }

        let si = StartupInfoW {
            cb: std::mem::size_of::<StartupInfoW>() as u32,
            lp_reserved: null_mut(),
            lp_desktop: desktop_wide.as_mut_ptr(),
            lp_title: null_mut(),
            dw_x: 0,
            dw_y: 0,
            dw_x_size: 0,
            dw_y_size: 0,
            dw_x_count_chars: 0,
            dw_y_count_chars: 0,
            dw_fill_attribute: 0,
            dw_flags: STARTF_USESHOWWINDOW,
            w_show_window: SW_SHOW,
            cb_reserved2: 0,
            lp_reserved2: null_mut(),
            h_std_input: null_mut(),
            h_std_output: null_mut(),
            h_std_error: null_mut(),
        };
        let mut pi = ProcessInformation {
            h_process: null_mut(),
            h_thread: null_mut(),
            dw_process_id: 0,
            dw_thread_id: 0,
        };
        let created = unsafe {
            CreateProcessAsUserW(
                token,
                null(),
                cmd_wide.as_mut_ptr(),
                null(),
                null(),
                0,
                flags,
                env_block,
                null(),
                &si,
                &mut pi,
            )
        };
        let err = if created == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        if !env_block.is_null() {
            unsafe {
                let _ = DestroyEnvironmentBlock(env_block);
            }
        }
        unsafe {
            let _ = CloseHandle(token);
        }
        if created == 0 {
            return Err(Session0Error::LaunchFailed(err));
        }
        unsafe {
            if !pi.h_thread.is_null() {
                let _ = CloseHandle(pi.h_thread);
            }
            if !pi.h_process.is_null() {
                let _ = CloseHandle(pi.h_process);
            }
        }
        Ok(pi.dw_process_id)
    }

    /// 触发安全注意序列（Ctrl+Alt+Del）；若策略键禁止服务触发则临时置 1，发送完毕后还原原值。
    pub fn send_sas() -> Result<SasDispatchResult, Session0Error> {
        let _guard = SAS_POLICY_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll_wide = to_wide_nul("sas.dll");
        let module = unsafe { LoadLibraryW(dll_wide.as_ptr()) };
        if module.is_null() {
            return Err(Session0Error::SasLibraryMissing);
        }
        let proc = unsafe { GetProcAddress(module, c"SendSAS".as_ptr()) };
        if proc.is_null() {
            unsafe {
                let _ = FreeLibrary(module);
            }
            return Err(Session0Error::SasLibraryMissing);
        }
        let send_sas_fn: unsafe extern "system" fn(Bool) = unsafe { std::mem::transmute(proc) };

        let subkey = to_wide_nul(r"Software\Microsoft\Windows\CurrentVersion\Policies\System");
        let value_name = to_wide_nul("SoftwareSASGeneration");
        let mut hkey: Hkey = null_mut();
        let mut restore: Option<Option<u32>> = None;

        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ | KEY_WRITE, &mut hkey) }
            == ERROR_SUCCESS
        {
            const ERROR_FILE_NOT_FOUND: i32 = 2;
            let mut val: u32 = 0;
            let mut ty: u32 = 0;
            let mut len: u32 = std::mem::size_of::<u32>() as u32;
            let query_rc = unsafe {
                RegQueryValueExW(
                    hkey,
                    value_name.as_ptr(),
                    null_mut(),
                    &mut ty,
                    (&mut val as *mut u32).cast(),
                    &mut len,
                )
            };
            // 仅在明确读到 REG_DWORD 原值或确认键原本不存在（ERROR_FILE_NOT_FOUND）时才允许临时覆盖，
            // 防止查询失败或非 DWORD 类型时误删原有系统策略。
            let safe_current: Option<Option<u32>> = if query_rc == ERROR_SUCCESS && ty == REG_DWORD {
                Some(Some(val))
            } else if query_rc == ERROR_FILE_NOT_FOUND {
                Some(None)
            } else {
                None
            };
            if let Some(current) = safe_current
                && sas_policy_needs_override(current)
            {
                let enable_services: u32 = 1;
                if unsafe {
                    RegSetValueExW(
                        hkey,
                        value_name.as_ptr(),
                        0,
                        REG_DWORD,
                        (&enable_services as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    )
                } == ERROR_SUCCESS
                {
                    restore = Some(current);
                }
            }
        }

        unsafe { send_sas_fn(0) };

        let mut restore_err: Option<i32> = None;
        if !hkey.is_null() {
            if let Some(prev) = restore {
                let rc = match prev {
                    Some(v) => unsafe {
                        RegSetValueExW(
                            hkey,
                            value_name.as_ptr(),
                            0,
                            REG_DWORD,
                            (&v as *const u32).cast(),
                            std::mem::size_of::<u32>() as u32,
                        )
                    },
                    None => unsafe { RegDeleteValueW(hkey, value_name.as_ptr()) },
                };
                if rc != ERROR_SUCCESS {
                    restore_err = Some(rc);
                }
            }
            unsafe {
                let _ = RegCloseKey(hkey);
            }
        }
        unsafe {
            let _ = FreeLibrary(module);
        }
        if let Some(rc) = restore_err {
            return Err(Session0Error::Win32 {
                api: "RegSetValueExW/RegDeleteValueW(restore SoftwareSASGeneration)",
                code: rc as u32,
            });
        }

        Ok(SasDispatchResult {
            dispatched: true,
            policy_temporarily_enabled: restore.is_some(),
            detail: "SendSAS(FALSE) 已向 Winlogon 发送 Ctrl+Alt+Del 安全注意序列".to_owned(),
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{HelperLaunchSpec, SasDispatchResult, Session0Error};

    pub fn active_console_session_id() -> Result<u32, Session0Error> {
        Err(Session0Error::UnsupportedPlatform)
    }

    pub fn launch_in_session(_spec: &HelperLaunchSpec) -> Result<u32, Session0Error> {
        Err(Session0Error::UnsupportedPlatform)
    }

    pub fn send_sas() -> Result<SasDispatchResult, Session0Error> {
        Err(Session0Error::UnsupportedPlatform)
    }
}

pub use imp::{active_console_session_id, launch_in_session, send_sas};

#[cfg(all(test, not(windows)))]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::modules::win_session::HelperLaunchTarget;

    #[test]
    fn non_windows_process_and_sas_report_explicit_unsupported_error() {
        assert_eq!(active_console_session_id(), Err(Session0Error::UnsupportedPlatform));
        assert_eq!(send_sas(), Err(Session0Error::UnsupportedPlatform));
        let spec = HelperLaunchSpec {
            executable: PathBuf::from("kfrd.exe"),
            args: vec!["--service-mode".into()],
            session_id: 1,
            target: HelperLaunchTarget::SystemInteractive,
            desktop_name: r"winsta0\winlogon".into(),
        };
        assert_eq!(launch_in_session(&spec), Err(Session0Error::UnsupportedPlatform));
    }
}
