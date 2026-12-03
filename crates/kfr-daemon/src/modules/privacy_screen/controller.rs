// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from RustDesk (src/privacy_mode/{win_exclude_from_capture.rs, win_mag.rs, win_topmost_window.rs}, commit e78e6ab, AGPL-3.0)
// and CrossDesk (apps/desktop/src/platform/windows/privacy/privacy_backend_win.cpp, commit cc2ca42, GPL-3.0).

//! 隐私屏能力判定与断线/锁屏/紧急热键自动恢复状态机。

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::windows_backend::create_platform_privacy_ops;

/// Windows 10 2004（Build 19041）起 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` 才允许
/// 本地显示黑屏遮罩而 DXGI 采集穿透捕获真实桌面。
pub const MIN_EXCLUDE_FROM_CAPTURE_BUILD: u32 = 19_041;
pub const WDA_NONE: u32 = 0x0000_0000;
pub const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowsPrivacyMethod {
    ExcludeFromCapture,
    MagnifierFallback,
    Unsupported,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PrivacyCapabilities {
    pub supported: bool,
    pub method: WindowsPrivacyMethod,
    pub can_block_local_input: bool,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyRecoveryTrigger {
    RemoteDisable,
    SessionDisconnected,
    DesktopLocked,
    EmergencyHotkey,
    SecureDesktopTimeout,
    DaemonShutdown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PrivacyStatus {
    pub active: bool,
    pub method: WindowsPrivacyMethod,
    pub block_local_input: bool,
    pub monitor_count: usize,
    pub recovery_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_recovery_reason: Option<PrivacyRecoveryTrigger>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum PrivacyBackendError {
    #[error("当前平台或系统环境不支持隐私屏：{0}")]
    Unsupported(String),
    #[error("创建隐私遮罩窗口失败：{0}")]
    OverlayFailed(String),
    #[error("恢复隐私屏状态失败：{0}")]
    RecoveryFailed(String),
}

/// 根据系统版本、DWM 合成状态、是否处于 RDP 会话以及 `Magnification.dll` 可用性判定隐私屏实现方式。
pub fn evaluate_windows_privacy_support(
    major_version: u32,
    build_number: u32,
    dwm_composed: bool,
    is_remote_session: bool,
    magnifier_available: bool,
) -> PrivacyCapabilities {
    if is_remote_session {
        return PrivacyCapabilities {
            supported: false,
            method: WindowsPrivacyMethod::Unsupported,
            can_block_local_input: false,
            reason: "远程桌面（RDP）会话不支持本地防窥隐私屏，仅限物理控制台会话".to_owned(),
        };
    }
    if !dwm_composed {
        return PrivacyCapabilities {
            supported: false,
            method: WindowsPrivacyMethod::Unsupported,
            can_block_local_input: false,
            reason: "桌面窗口管理器（DWM）合成未启用，无法安全隐藏遮罩层".to_owned(),
        };
    }
    if major_version >= 10 && build_number >= MIN_EXCLUDE_FROM_CAPTURE_BUILD {
        return PrivacyCapabilities {
            supported: true,
            method: WindowsPrivacyMethod::ExcludeFromCapture,
            can_block_local_input: true,
            reason: "支持 WDA_EXCLUDEFROMCAPTURE 零拷贝防窥遮罩（Windows 10 2004+）".to_owned(),
        };
    }
    if magnifier_available {
        return PrivacyCapabilities {
            supported: true,
            method: WindowsPrivacyMethod::MagnifierFallback,
            can_block_local_input: true,
            reason: "当前系统版本低于 Build 19041，降级为 Magnification API 防窥模式".to_owned(),
        };
    }
    PrivacyCapabilities {
        supported: false,
        method: WindowsPrivacyMethod::Unsupported,
        can_block_local_input: false,
        reason: "需要 Windows 10 2004（Build 19041）及以上版本或可用的 Magnification.dll".to_owned(),
    }
}

/// 平台隐私屏底层执行抽象，便于在无 GUI 测试与多平台中验证自动恢复状态机。
pub trait PrivacyPlatformOps: Send {
    fn probe(&self) -> PrivacyCapabilities;
    fn enable(
        &mut self,
        method: WindowsPrivacyMethod,
        block_local_input: bool,
    ) -> Result<usize, PrivacyBackendError>;
    fn disable(&mut self) -> Result<(), PrivacyBackendError>;
}

/// 带断线/锁屏/紧急热键自动恢复保障的隐私屏控制器。
/// 无论由远端关闭、网络中断、锁屏还是进程退出触发，`Drop` 均会再次执行恢复。
pub struct PrivacyScreenController {
    ops: Box<dyn PrivacyPlatformOps>,
    active: bool,
    method: WindowsPrivacyMethod,
    block_local_input: bool,
    monitor_count: usize,
    recovery_pending: bool,
    last_recovery_reason: Option<PrivacyRecoveryTrigger>,
    last_error: Option<String>,
}

impl PrivacyScreenController {
    pub fn new(ops: Box<dyn PrivacyPlatformOps>) -> Self {
        let cap = ops.probe();
        Self {
            ops,
            active: false,
            method: cap.method,
            block_local_input: false,
            monitor_count: 0,
            recovery_pending: false,
            last_recovery_reason: None,
            last_error: None,
        }
    }

    pub fn platform_default() -> Self {
        Self::new(create_platform_privacy_ops())
    }

    pub fn capabilities(&self) -> PrivacyCapabilities {
        self.ops.probe()
    }

    pub fn status(&self) -> PrivacyStatus {
        PrivacyStatus {
            active: self.active,
            method: self.method,
            block_local_input: self.block_local_input,
            monitor_count: self.monitor_count,
            recovery_pending: self.recovery_pending,
            last_recovery_reason: self.last_recovery_reason,
            last_error: self.last_error.clone(),
        }
    }

    pub fn enable(&mut self, block_local_input: bool) -> Result<PrivacyStatus, PrivacyBackendError> {
        if self.recovery_pending {
            self.recover(PrivacyRecoveryTrigger::RemoteDisable)?;
        }
        let cap = self.ops.probe();
        if !cap.supported {
            self.last_error = Some(cap.reason.clone());
            return Err(PrivacyBackendError::Unsupported(cap.reason));
        }
        if self.active && self.block_local_input == block_local_input {
            return Ok(self.status());
        }
        if self.active {
            self.recover(PrivacyRecoveryTrigger::RemoteDisable)?;
        }
        let allow_block = block_local_input && cap.can_block_local_input;
        match self.ops.enable(cap.method, allow_block) {
            Ok(monitors) => {
                self.active = true;
                self.method = cap.method;
                self.block_local_input = allow_block;
                self.monitor_count = monitors;
                self.recovery_pending = false;
                self.last_error = None;
                Ok(self.status())
            }
            Err(err) => {
                // 启用中途失败必须立刻回收已创建的遮罩窗口与输入锁，绝不留下黑屏残留。
                let _ = self.ops.disable();
                self.active = false;
                self.block_local_input = false;
                self.monitor_count = 0;
                self.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }

    pub fn recover(&mut self, trigger: PrivacyRecoveryTrigger) -> Result<PrivacyStatus, PrivacyBackendError> {
        if !self.active && !self.recovery_pending {
            return Ok(self.status());
        }
        self.last_recovery_reason = Some(trigger);
        match self.ops.disable() {
            Ok(()) => {
                self.active = false;
                self.block_local_input = false;
                self.monitor_count = 0;
                self.recovery_pending = false;
                self.last_error = None;
                Ok(self.status())
            }
            Err(err) => {
                self.recovery_pending = true;
                self.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }

    pub fn on_session_disconnect(&mut self) -> Result<PrivacyStatus, PrivacyBackendError> {
        self.recover(PrivacyRecoveryTrigger::SessionDisconnected)
    }

    pub fn on_desktop_locked(&mut self) -> Result<PrivacyStatus, PrivacyBackendError> {
        self.recover(PrivacyRecoveryTrigger::DesktopLocked)
    }

    pub fn on_emergency_hotkey(&mut self) -> Result<PrivacyStatus, PrivacyBackendError> {
        self.recover(PrivacyRecoveryTrigger::EmergencyHotkey)
    }
}

impl Drop for PrivacyScreenController {
    fn drop(&mut self) {
        if (self.active || self.recovery_pending)
            && let Err(err) = self.recover(PrivacyRecoveryTrigger::DaemonShutdown)
        {
            tracing::error!(%err, "隐私屏销毁时自动恢复失败");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use super::*;

    struct TestPrivacyOps {
        caps: PrivacyCapabilities,
        fail_enable: bool,
        fail_disable_once: bool,
        enabled_flag: Arc<AtomicBool>,
        disable_calls: Arc<AtomicUsize>,
    }

    impl PrivacyPlatformOps for TestPrivacyOps {
        fn probe(&self) -> PrivacyCapabilities {
            self.caps.clone()
        }

        fn enable(
            &mut self,
            _method: WindowsPrivacyMethod,
            _block_local_input: bool,
        ) -> Result<usize, PrivacyBackendError> {
            if self.fail_enable {
                return Err(PrivacyBackendError::OverlayFailed("simulated failure".into()));
            }
            self.enabled_flag.store(true, Ordering::SeqCst);
            Ok(2)
        }

        fn disable(&mut self) -> Result<(), PrivacyBackendError> {
            self.disable_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_disable_once {
                self.fail_disable_once = false;
                return Err(PrivacyBackendError::RecoveryFailed("transient".into()));
            }
            self.enabled_flag.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn evaluates_windows_privacy_methods_and_blocks_rdp_or_no_dwm() {
        let modern = evaluate_windows_privacy_support(10, 19_041, true, false, true);
        assert!(modern.supported);
        assert_eq!(modern.method, WindowsPrivacyMethod::ExcludeFromCapture);

        let older = evaluate_windows_privacy_support(10, 18_362, true, false, true);
        assert!(older.supported);
        assert_eq!(older.method, WindowsPrivacyMethod::MagnifierFallback);

        let rdp = evaluate_windows_privacy_support(10, 22_621, true, true, true);
        assert!(!rdp.supported);
        assert_eq!(rdp.method, WindowsPrivacyMethod::Unsupported);

        let no_dwm = evaluate_windows_privacy_support(10, 22_621, false, false, true);
        assert!(!no_dwm.supported);
    }

    #[test]
    fn privacy_controller_auto_recovers_on_disconnect_and_drop() {
        let enabled = Arc::new(AtomicBool::new(false));
        let disables = Arc::new(AtomicUsize::new(0));
        let ops = TestPrivacyOps {
            caps: evaluate_windows_privacy_support(10, 22_621, true, false, true),
            fail_enable: false,
            fail_disable_once: false,
            enabled_flag: enabled.clone(),
            disable_calls: disables.clone(),
        };
        {
            let mut ctrl = PrivacyScreenController::new(Box::new(ops));
            let st = ctrl.enable(true).unwrap();
            assert!(st.active && st.block_local_input && st.monitor_count == 2);
            assert!(enabled.load(Ordering::SeqCst));

            let recovered = ctrl.on_session_disconnect().unwrap();
            assert!(!recovered.active);
            assert_eq!(
                recovered.last_recovery_reason,
                Some(PrivacyRecoveryTrigger::SessionDisconnected)
            );
            assert!(!enabled.load(Ordering::SeqCst));

            // 再次开启后直接 Drop，必须自动恢复防止黑屏卡住。
            ctrl.enable(false).unwrap();
            assert!(enabled.load(Ordering::SeqCst));
        }
        assert!(!enabled.load(Ordering::SeqCst));
        assert_eq!(disables.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn privacy_controller_retains_recovery_pending_on_failure_and_retries() {
        let enabled = Arc::new(AtomicBool::new(false));
        let disables = Arc::new(AtomicUsize::new(0));
        let ops = TestPrivacyOps {
            caps: evaluate_windows_privacy_support(10, 22_621, true, false, true),
            fail_enable: false,
            fail_disable_once: true,
            enabled_flag: enabled.clone(),
            disable_calls: disables.clone(),
        };
        let mut ctrl = PrivacyScreenController::new(Box::new(ops));
        ctrl.enable(true).unwrap();
        assert!(ctrl.on_desktop_locked().is_err());
        assert!(ctrl.status().recovery_pending);
        let ok = ctrl.on_emergency_hotkey().unwrap();
        assert!(!ok.active && !ok.recovery_pending);
    }
}
