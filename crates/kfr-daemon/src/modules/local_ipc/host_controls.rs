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

    /// 守护进程退出或远端会话断开时立即恢复隐私屏并卸载全部虚拟显示器。
    pub fn recover_all_on_shutdown(&self) {
        if let Ok(mut ctrl) = self.privacy_screen.lock() {
            let _ = ctrl.recover(PrivacyRecoveryTrigger::DaemonShutdown);
        }
        if let Ok(mut mgr) = self.virtual_displays.lock() {
            let _ = mgr.detach_all();
        }
    }
}
