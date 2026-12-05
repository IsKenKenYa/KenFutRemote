// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0)
// Copyright (c) CrossDesk Authors (GPL-3.0-only)
// Adapted from RustDesk (src/platform/windows.rs, windows.cc, commit e78e6ab, AGPL-3.0)
// and CrossDesk (apps/desktop/src/platform/windows/service/service_host.cpp, commit cc2ca42, GPL-3.0).

//! Windows Session 0 桌面切换、交互会话进程拉起与安全注意序列（SendSAS / Ctrl+Alt+Del）。

pub mod desktop;
pub mod process;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 当前活动输入桌面的分类，用于识别锁屏（Winlogon）与 UAC 安全桌面。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputDesktopKind {
    Default,
    Winlogon,
    ScreenSaver,
    Unknown(String),
}

impl InputDesktopKind {
    /// Winlogon 与屏保桌面均属于安全隔离桌面，需要服务态切换线程桌面才能穿透。
    pub fn is_secure_desktop(&self) -> bool {
        matches!(self, Self::Winlogon | Self::ScreenSaver)
    }

    pub fn canonical_desktop_path(&self) -> String {
        match self {
            Self::Default => r"winsta0\default".to_owned(),
            Self::Winlogon => r"winsta0\winlogon".to_owned(),
            Self::ScreenSaver => r"winsta0\screen-saver".to_owned(),
            Self::Unknown(name) if !name.is_empty() => format!(r"winsta0\{name}"),
            Self::Unknown(_) => r"winsta0\default".to_owned(),
        }
    }
}

/// Session 0 服务侧采样的活动桌面与控制台会话状态。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DesktopSnapshot {
    pub active_console_session_id: Option<u32>,
    pub desktop: InputDesktopKind,
    pub thread_matches_input: bool,
    pub secure_desktop: bool,
}

/// 在指定交互会话中启动辅助进程的身份目标。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperLaunchTarget {
    /// 通过 WTSQueryUserToken 以当前登录用户身份启动（用于普通桌面界面）。
    ActiveUser,
    /// 通过复制 SYSTEM 令牌并绑定到活动控制台 SessionId 启动（用于锁屏与 UAC 安全桌面）。
    SystemInteractive,
}

/// 跨会话启动桌面辅助进程的完整参数。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HelperLaunchSpec {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub session_id: u32,
    pub target: HelperLaunchTarget,
    pub desktop_name: String,
}

/// 触发 Ctrl+Alt+Del 安全注意序列（SendSAS）的执行结果。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SasDispatchResult {
    pub dispatched: bool,
    pub policy_temporarily_enabled: bool,
    pub detail: String,
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum Session0Error {
    #[error("Windows Session 0 桌面控制仅在 Windows 平台可用")]
    UnsupportedPlatform,
    #[error("打开活动输入桌面失败（Win32 错误码 {0}）")]
    DesktopOpenFailed(u32),
    #[error("切换当前线程桌面失败（Win32 错误码 {0}）")]
    DesktopSwitchFailed(u32),
    #[error("未检测到活动控制台会话（WTSGetActiveConsoleSessionId 无效）")]
    NoActiveConsoleSession,
    #[error("获取会话令牌失败（{operation}，Win32 错误码 {code}）")]
    TokenAcquireFailed { operation: &'static str, code: u32 },
    #[error("CreateProcessAsUserW 启动进程失败（Win32 错误码 {0}）")]
    LaunchFailed(u32),
    #[error("未能加载 sas.dll 或未找到 SendSAS 导出函数")]
    SasLibraryMissing,
    #[error("参数无效：{0}")]
    InvalidArgument(&'static str),
    #[error("Win32 调用 {api} 失败（错误码 {code}）")]
    Win32 { api: &'static str, code: u32 },
}

/// 将 Win32 `GetUserObjectInformationW(UOI_NAME)` 返回的桌面名称归类。
pub fn classify_desktop_name(raw_name: &str) -> InputDesktopKind {
    let trimmed = raw_name.trim().trim_end_matches('\0');
    if trimmed.eq_ignore_ascii_case("default") {
        InputDesktopKind::Default
    } else if trimmed.eq_ignore_ascii_case("winlogon") {
        InputDesktopKind::Winlogon
    } else if trimmed.eq_ignore_ascii_case("screen-saver")
        || trimmed.eq_ignore_ascii_case("screensaver")
    {
        InputDesktopKind::ScreenSaver
    } else {
        InputDesktopKind::Unknown(trimmed.to_owned())
    }
}

/// 依据 `SoftwareSASGeneration` 注册表值判断是否需要临时置 1 以放行服务态 `SendSAS`。
/// - `0`：禁用；`1`：允许服务；`2`：允许辅助功能；`3`：两者皆允许。
pub fn sas_policy_needs_override(current_value: Option<u32>) -> bool {
    !matches!(current_value, Some(1 | 3))
}

/// 按 Windows 命令行转义规则拼接可执行文件路径与参数。
pub fn build_windows_command_line(executable: &str, args: &[String]) -> Result<String, Session0Error> {
    if executable.trim().is_empty() || executable.contains('\0') {
        return Err(Session0Error::InvalidArgument("可执行文件路径为空或包含 NUL 字节"));
    }
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(quote_windows_arg(executable));
    for arg in args {
        if arg.contains('\0') {
            return Err(Session0Error::InvalidArgument("命令行参数包含 NUL 字节"));
        }
        parts.push(quote_windows_arg(arg));
    }
    Ok(parts.join(" "))
}

/// 根据目标桌面自动选择默认窗口站桌面名称。
pub fn select_helper_desktop(target: HelperLaunchTarget, input_desktop: &InputDesktopKind) -> String {
    match target {
        HelperLaunchTarget::ActiveUser => r"winsta0\default".to_owned(),
        HelperLaunchTarget::SystemInteractive => input_desktop.canonical_desktop_path(),
    }
}

fn quote_windows_arg(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in value.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

pub use desktop::{is_input_desktop_selected, query_input_desktop, select_input_desktop};
pub use process::{active_console_session_id, launch_in_session, send_sas};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_windows_desktop_names_case_insensitively() {
        assert_eq!(classify_desktop_name("Default"), InputDesktopKind::Default);
        assert!(!classify_desktop_name("Default").is_secure_desktop());
        assert_eq!(
            classify_desktop_name("Winlogon\0"),
            InputDesktopKind::Winlogon
        );
        assert!(classify_desktop_name("WINLOGON").is_secure_desktop());
        assert_eq!(
            classify_desktop_name("Screen-Saver"),
            InputDesktopKind::ScreenSaver
        );
        assert!(classify_desktop_name("screensaver").is_secure_desktop());
        assert_eq!(
            classify_desktop_name("CustomDesk"),
            InputDesktopKind::Unknown("CustomDesk".into())
        );
    }

    #[test]
    fn sas_policy_override_matches_windows_registry_semantics() {
        assert!(sas_policy_needs_override(None));
        assert!(sas_policy_needs_override(Some(0)));
        assert!(!sas_policy_needs_override(Some(1)));
        assert!(sas_policy_needs_override(Some(2)));
        assert!(!sas_policy_needs_override(Some(3)));
    }

    #[test]
    fn windows_command_line_quotes_paths_spaces_and_rejects_nul() {
        let cmd = build_windows_command_line(
            r"C:\Program Files\KenFutRemote\kfrd.exe",
            &[
                "--service-mode".into(),
                r#"--label="A B""#.into(),
                r"C:\Data Dir\".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            cmd,
            r#""C:\Program Files\KenFutRemote\kfrd.exe" "--service-mode" "--label=\"A B\"" "C:\Data Dir\\""#
        );
        assert!(build_windows_command_line("", &[]).is_err());
        assert!(build_windows_command_line("kfrd.exe", &["bad\0arg".into()]).is_err());
    }

    #[test]
    fn helper_desktop_selection_targets_winlogon_for_system_secure_desktop() {
        assert_eq!(
            select_helper_desktop(HelperLaunchTarget::ActiveUser, &InputDesktopKind::Winlogon),
            r"winsta0\default"
        );
        assert_eq!(
            select_helper_desktop(
                HelperLaunchTarget::SystemInteractive,
                &InputDesktopKind::Winlogon
            ),
            r"winsta0\winlogon"
        );
    }
}
