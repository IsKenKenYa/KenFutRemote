// SPDX-License-Identifier: AGPL-3.0-only
//! 守护进程本地 IPC 系统级能力调度器：统筹 Session 0 桌面穿透、虚拟显示器挂载与防窥隐私屏恢复。

use std::sync::Mutex;

use kfr_core::extensions::virtual_display::VirtualDisplaySpec;
use serde_json::{Value, json};

use crate::modules::{
    privacy_screen::{PrivacyRecoveryTrigger, PrivacyScreenController},
    virtual_display::HostVirtualDisplayManager,
    win_session,
};

pub struct DaemonHostControls {
    virtual_displays: Mutex<HostVirtualDisplayManager>,
    privacy_screen: Mutex<PrivacyScreenController>,
    privacy_helper_pid: Mutex<Option<u32>>,
}

impl Default for DaemonHostControls {
    fn default() -> Self {
        Self::new()
    }
}

impl DaemonHostControls {
    pub fn new() -> Self {
        Self {
            virtual_displays: Mutex::new(HostVirtualDisplayManager::platform_default()),
            privacy_screen: Mutex::new(PrivacyScreenController::platform_default()),
            privacy_helper_pid: Mutex::new(None),
        }
    }

    fn terminate_privacy_helper(&self) {
        let pid = self
            .privacy_helper_pid
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some(pid) = pid else { return };
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .status();
        }
        #[cfg(not(windows))]
        {
            let _ = pid;
        }
    }

    pub fn desktop_status(&self) -> Result<Value, String> {
        let snap = win_session::query_input_desktop().map_err(|e| e.to_string())?;
        serde_json::to_value(&snap).map_err(|e| e.to_string())
    }

    pub fn send_sas(&self) -> Result<Value, String> {
        let res = win_session::send_sas().map_err(|e| e.to_string())?;
        serde_json::to_value(&res).map_err(|e| e.to_string())
    }

    pub fn virtual_display_capability(&self) -> Result<Value, String> {
        let mgr = self
            .virtual_displays
            .lock()
            .map_err(|_| "虚拟显示器控制器锁异常".to_owned())?;
        Ok(json!({
            "capability": mgr.capability(),
            "mounted": mgr.mounted_displays(),
        }))
    }

    pub fn attach_virtual_display(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u16,
        hidpi: bool,
    ) -> Result<Value, String> {
        let spec = VirtualDisplaySpec::validated(width, height, refresh_hz, hidpi)
            .map_err(|e| e.to_string())?;
        let mut mgr = self
            .virtual_displays
            .lock()
            .map_err(|_| "虚拟显示器控制器锁异常".to_owned())?;
        let mounted = mgr.attach(spec).map_err(|e| e.to_string())?;
        serde_json::to_value(&mounted).map_err(|e| e.to_string())
    }

    pub fn detach_virtual_display(&self, id: u32) -> Result<Value, String> {
        let mut mgr = self
            .virtual_displays
            .lock()
            .map_err(|_| "虚拟显示器控制器锁异常".to_owned())?;
        mgr.detach(id).map_err(|e| e.to_string())?;
        Ok(json!({ "detached_id": id }))
    }

    pub fn set_privacy_screen(&self, enabled: bool, block_local_input: bool) -> Result<Value, String> {
        if enabled {
            // 在 Windows 服务态（Session 0）启用隐私屏前，必须确认已切到活动输入桌面；
            // 若无法在当前会话建窗，则通过 launch_in_session 在活动控制台会话启动隔离 helper。
            if cfg!(windows)
                && !win_session::is_input_desktop_selected()
                && let Err(switch_err) = win_session::select_input_desktop()
            {
                let session_id = win_session::active_console_session_id()
                    .map_err(|e| format!("桌面切换失败({switch_err})且无活动控制台会话({e})"))?;
                let exe = std::env::current_exe()
                    .map_err(|e| format!("无法解析当前守护进程路径：{e}"))?;
                let spec = win_session::HelperLaunchSpec {
                    executable: exe,
                    args: vec![
                        "--privacy-helper".to_owned(),
                        if block_local_input {
                            "--block-input".to_owned()
                        } else {
                            "--overlay-only".to_owned()
                        },
                    ],
                    session_id,
                    target: win_session::HelperLaunchTarget::ActiveUser,
                    desktop_name: r"winsta0\default".to_owned(),
                };
                self.terminate_privacy_helper();
                let pid = win_session::launch_in_session(&spec)
                    .map_err(|e| format!("Session 0 跨会话启动隐私屏 helper 失败：{e}"))?;
                if let Ok(mut slot) = self.privacy_helper_pid.lock() {
                    *slot = Some(pid);
                }
                return Ok(json!({
                    "active": true,
                    "delegated_session_id": session_id,
                    "helper_pid": pid,
                }));
            }
        } else {
            self.terminate_privacy_helper();
        }
        let mut ctrl = self
            .privacy_screen
            .lock()
            .map_err(|_| "隐私屏控制器锁异常".to_owned())?;
        let status = if enabled {
            ctrl.enable(block_local_input).map_err(|e| e.to_string())?
        } else {
            ctrl.recover(PrivacyRecoveryTrigger::RemoteDisable)
                .map_err(|e| e.to_string())?
        };
        serde_json::to_value(&status).map_err(|e| e.to_string())
    }

    /// 远端会话断开时立即触发隐私屏自动恢复并终止任何跨会话 helper。
    pub fn on_session_disconnect(&self) -> Result<Value, String> {
        self.terminate_privacy_helper();
        let mut ctrl = self
            .privacy_screen
            .lock()
            .map_err(|_| "隐私屏控制器锁异常".to_owned())?;
        let status = ctrl.on_session_disconnect().map_err(|e| e.to_string())?;
        serde_json::to_value(&status).map_err(|e| e.to_string())
    }

    /// 检测到桌面锁屏（Winlogon/ScreenSaver）时立即恢复隐私屏与本地输入。
    pub fn on_desktop_locked(&self) -> Result<Value, String> {
        self.terminate_privacy_helper();
        let mut ctrl = self
            .privacy_screen
            .lock()
            .map_err(|_| "隐私屏控制器锁异常".to_owned())?;
        let status = ctrl.on_desktop_locked().map_err(|e| e.to_string())?;
        serde_json::to_value(&status).map_err(|e| e.to_string())
    }

    /// 触发紧急热键（Ctrl+Alt+Shift+P）时立即恢复隐私屏与本地输入。
    pub fn on_emergency_hotkey(&self) -> Result<Value, String> {
        let mut ctrl = self
            .privacy_screen
            .lock()
            .map_err(|_| "隐私屏控制器锁异常".to_owned())?;
        let status = ctrl.on_emergency_hotkey().map_err(|e| e.to_string())?;
        serde_json::to_value(&status).map_err(|e| e.to_string())
    }

    /// 守护进程退出或远端会话断开时立即恢复隐私屏并卸载全部虚拟显示器。
    pub fn recover_all_on_shutdown(&self) {
        let _ = self.on_session_disconnect();
        if let Ok(mut ctrl) = self.privacy_screen.lock() {
            let _ = ctrl.recover(PrivacyRecoveryTrigger::DaemonShutdown);
        }
        if let Ok(mut mgr) = self.virtual_displays.lock() {
            let _ = mgr.detach_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_controls_recovery_triggers_succeed_cleanly_when_inactive() {
        let controls = DaemonHostControls::new();
        assert!(controls.on_session_disconnect().is_ok());
        assert!(controls.on_desktop_locked().is_ok());
        assert!(controls.on_emergency_hotkey().is_ok());
        controls.recover_all_on_shutdown();
    }
}
