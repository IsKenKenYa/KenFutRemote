// SPDX-License-Identifier: AGPL-3.0-only
//! 虚拟显示器能力协商、参数校验与状态模型（共享核心层，不依赖平台私有驱动头文件）。

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const MIN_VIRTUAL_DISPLAY_WIDTH: u32 = 640;
pub const MAX_VIRTUAL_DISPLAY_WIDTH: u32 = 7680;
pub const MIN_VIRTUAL_DISPLAY_HEIGHT: u32 = 360;
pub const MAX_VIRTUAL_DISPLAY_HEIGHT: u32 = 4320;
pub const MIN_VIRTUAL_DISPLAY_FPS: u16 = 30;
pub const MAX_VIRTUAL_DISPLAY_FPS: u16 = 240;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualDisplayBackendKind {
    WindowsIdd,
    MacOsCoreGraphics,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct VirtualDisplaySpec {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u16,
    pub hidpi: bool,
}

impl VirtualDisplaySpec {
    pub fn validated(width: u32, height: u32, refresh_hz: u16, hidpi: bool) -> Result<Self, VirtualDisplayError> {
        if !(MIN_VIRTUAL_DISPLAY_WIDTH..=MAX_VIRTUAL_DISPLAY_WIDTH).contains(&width)
            || !(MIN_VIRTUAL_DISPLAY_HEIGHT..=MAX_VIRTUAL_DISPLAY_HEIGHT).contains(&height)
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
        {
            return Err(VirtualDisplayError::InvalidSpec(
                "分辨率必须为偶数且在 640x360 到 7680x4320 范围内",
            ));
        }
        if !(MIN_VIRTUAL_DISPLAY_FPS..=MAX_VIRTUAL_DISPLAY_FPS).contains(&refresh_hz) {
            return Err(VirtualDisplayError::InvalidSpec(
                "刷新率必须在 30 到 240 Hz 范围内",
            ));
        }
        Ok(Self {
            width,
            height,
            refresh_hz,
            hidpi,
        })
    }

    pub fn refresh_millihertz(self) -> u32 {
        u32::from(self.refresh_hz) * 1_000
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct VirtualDisplayCapability {
    pub backend: VirtualDisplayBackendKind,
    pub available: bool,
    pub max_displays: u8,
    pub max_width: u32,
    pub max_height: u32,
    pub max_refresh_hz: u16,
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct VirtualDisplay {
    pub id: u32,
    pub backend: VirtualDisplayBackendKind,
    pub spec: VirtualDisplaySpec,
    pub system_display_name: Option<String>,
    pub attached: bool,
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum VirtualDisplayError {
    #[error("无效的虚拟显示器参数：{0}")]
    InvalidSpec(&'static str),
    #[error("当前平台或系统不支持虚拟显示器：{0}")]
    BackendUnavailable(String),
    #[error("虚拟显示器驱动未安装或未就绪：{0}")]
    DriverNotInstalled(String),
    #[error("虚拟显示器 ID {0} 已挂载")]
    AlreadyAttached(u32),
    #[error("未找到虚拟显示器 ID {0}")]
    NotFound(u32),
    #[error("系统调用失败：{0}")]
    OsError(String),
}

/// 将请求参数按宿主虚拟显示能力夹紧并对齐到偶数分辨率。
pub fn negotiate_virtual_display_mode(
    requested: VirtualDisplaySpec,
    capability: &VirtualDisplayCapability,
) -> Result<VirtualDisplaySpec, VirtualDisplayError> {
    if !capability.available || capability.max_displays == 0 {
        return Err(VirtualDisplayError::BackendUnavailable(
            capability.detail.clone(),
        ));
    }
    let width = requested
        .width
        .clamp(MIN_VIRTUAL_DISPLAY_WIDTH, capability.max_width.min(MAX_VIRTUAL_DISPLAY_WIDTH))
        & !1;
    let height = requested
        .height
        .clamp(MIN_VIRTUAL_DISPLAY_HEIGHT, capability.max_height.min(MAX_VIRTUAL_DISPLAY_HEIGHT))
        & !1;
    let refresh_hz = requested
        .refresh_hz
        .clamp(MIN_VIRTUAL_DISPLAY_FPS, capability.max_refresh_hz.min(MAX_VIRTUAL_DISPLAY_FPS));
    VirtualDisplaySpec::validated(width, height, refresh_hz, requested.hidpi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_dimensions_evenness_and_refresh_bounds() {
        let ok = VirtualDisplaySpec::validated(2560, 1440, 144, false).unwrap();
        assert_eq!(ok.refresh_millihertz(), 144_000);
        assert!(VirtualDisplaySpec::validated(1921, 1080, 60, false).is_err());
        assert!(VirtualDisplaySpec::validated(320, 240, 60, false).is_err());
        assert!(VirtualDisplaySpec::validated(1920, 1080, 15, false).is_err());
        assert!(VirtualDisplaySpec::validated(1920, 1080, 300, false).is_err());
    }

    #[test]
    fn negotiates_mode_within_host_capability_and_rejects_unavailable() {
        let cap = VirtualDisplayCapability {
            backend: VirtualDisplayBackendKind::WindowsIdd,
            available: true,
            max_displays: 2,
            max_width: 3840,
            max_height: 2160,
            max_refresh_hz: 144,
            detail: "ready".into(),
        };
        let req = VirtualDisplaySpec::validated(5120, 2880, 240, true).unwrap();
        let neg = negotiate_virtual_display_mode(req, &cap).unwrap();
        assert_eq!(neg.width, 3840);
        assert_eq!(neg.height, 2160);
        assert_eq!(neg.refresh_hz, 144);
        assert!(neg.hidpi);

        let unavailable = VirtualDisplayCapability {
            available: false,
            ..cap
        };
        assert!(matches!(
            negotiate_virtual_display_mode(req, &unavailable),
            Err(VirtualDisplayError::BackendUnavailable(_))
        ));
    }
}
