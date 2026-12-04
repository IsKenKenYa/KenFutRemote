// SPDX-License-Identifier: AGPL-3.0-only
//! 宿主虚拟显示器生命周期管理：统一封装 Windows IDD 与 macOS CGVirtualDisplay 后端，
//! 在断开连接或控制器销毁时确保所有已挂载虚拟显示器彻底卸载。

pub mod macos_cg;
pub mod windows_idd;

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use kfr_core::extensions::virtual_display::{
    VirtualDisplay as CoreVirtualDisplay, VirtualDisplayCapability, VirtualDisplayError,
    VirtualDisplaySpec, negotiate_virtual_display_mode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: NonZeroU32,
    pub height: NonZeroU32,
    pub refresh_millihertz: NonZeroU32,
    pub hidpi: bool,
}

impl DisplayMode {
    pub fn new(width: u32, height: u32, refresh_millihertz: u32) -> Option<Self> {
        Some(Self {
            width: NonZeroU32::new(width)?,
            height: NonZeroU32::new(height)?,
            refresh_millihertz: NonZeroU32::new(refresh_millihertz)?,
            hidpi: false,
        })
    }

    pub fn from_spec(spec: VirtualDisplaySpec) -> Option<Self> {
        let mut mode = Self::new(spec.width, spec.height, spec.refresh_millihertz())?;
        mode.hidpi = spec.hidpi;
        Some(mode)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualDisplay {
    /// 虚拟显示器在后端内的稳定编号（挂载前后保持一致）。
    pub id: u32,
    pub mode: DisplayMode,
}

/// 平台虚拟显示器驱动抽象。
pub trait VirtualDisplayDriver: Send {
    fn probe(&self) -> VirtualDisplayCapability;
    fn attach(&mut self, id: u32, mode: DisplayMode) -> Result<Option<String>, VirtualDisplayError>;
    fn update_mode(&mut self, id: u32, mode: DisplayMode) -> Result<(), VirtualDisplayError>;
    fn detach(&mut self, id: u32) -> Result<(), VirtualDisplayError>;
}

#[cfg(not(any(windows, target_os = "macos")))]
struct UnsupportedVirtualDisplayDriver;

#[cfg(not(any(windows, target_os = "macos")))]
impl VirtualDisplayDriver for UnsupportedVirtualDisplayDriver {
    fn probe(&self) -> VirtualDisplayCapability {
        VirtualDisplayCapability {
            backend: kfr_core::extensions::virtual_display::VirtualDisplayBackendKind::Unsupported,
            available: false,
            max_displays: 0,
            max_width: 0,
            max_height: 0,
            max_refresh_hz: 0,
            detail: "当前操作系统尚未提供虚拟显示器驱动".to_owned(),
        }
    }

    fn attach(&mut self, _id: u32, _mode: DisplayMode) -> Result<Option<String>, VirtualDisplayError> {
        Err(VirtualDisplayError::BackendUnavailable(
            "当前操作系统不支持虚拟显示器".to_owned(),
        ))
    }

    fn update_mode(&mut self, _id: u32, _mode: DisplayMode) -> Result<(), VirtualDisplayError> {
        Err(VirtualDisplayError::BackendUnavailable(
            "当前操作系统不支持虚拟显示器".to_owned(),
        ))
    }

    fn detach(&mut self, _id: u32) -> Result<(), VirtualDisplayError> {
        Err(VirtualDisplayError::BackendUnavailable(
            "当前操作系统不支持虚拟显示器".to_owned(),
        ))
    }
}

/// 创建当前运行平台对应的真实虚拟显示器驱动实现。
pub fn create_platform_driver() -> Box<dyn VirtualDisplayDriver> {
    #[cfg(windows)]
    {
        Box::new(windows_idd::WindowsIddController::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(macos_cg::MacOsVirtualDisplayController::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Box::new(UnsupportedVirtualDisplayDriver)
    }
}

/// 宿主侧虚拟显示器管理器：负责能力探测、数量上限检查、模式协商与会话结束自动清理。
pub struct HostVirtualDisplayManager {
    driver: Box<dyn VirtualDisplayDriver>,
    mounted: BTreeMap<u32, CoreVirtualDisplay>,
    next_id: u32,
}

impl HostVirtualDisplayManager {
    pub fn new(driver: Box<dyn VirtualDisplayDriver>) -> Self {
        Self {
            driver,
            mounted: BTreeMap::new(),
            next_id: 1,
        }
    }

    pub fn platform_default() -> Self {
        Self::new(create_platform_driver())
    }

    pub fn capability(&self) -> VirtualDisplayCapability {
        self.driver.probe()
    }

    pub fn mounted_displays(&self) -> Vec<CoreVirtualDisplay> {
        self.mounted.values().cloned().collect()
    }

    pub fn attach(
        &mut self,
        requested: VirtualDisplaySpec,
    ) -> Result<CoreVirtualDisplay, VirtualDisplayError> {
        let cap = self.driver.probe();
        if self.mounted.len() >= usize::from(cap.max_displays) {
            return Err(VirtualDisplayError::BackendUnavailable(format!(
                "已达到虚拟显示器挂载上限（{}）",
                cap.max_displays
            )));
        }
        let negotiated = negotiate_virtual_display_mode(requested, &cap)?;
        let mode = DisplayMode::from_spec(negotiated)
            .ok_or(VirtualDisplayError::InvalidSpec("协商出的显示模式无效"))?;
        let id = self.next_id;
        // 无论挂载成败都推进编号，防止后端回滚失败残留占用时下次挂载复用同一编号。
        self.next_id = self.next_id.saturating_add(1);
        let system_display_name = self.driver.attach(id, mode)?;
        let record = CoreVirtualDisplay {
            id,
            backend: cap.backend,
            spec: negotiated,
            system_display_name,
            attached: true,
        };
        self.mounted.insert(id, record.clone());
        Ok(record)
    }

    pub fn update_mode(
        &mut self,
        id: u32,
        requested: VirtualDisplaySpec,
    ) -> Result<CoreVirtualDisplay, VirtualDisplayError> {
        if !self.mounted.contains_key(&id) {
            return Err(VirtualDisplayError::NotFound(id));
        }
        let cap = self.driver.probe();
        let negotiated = negotiate_virtual_display_mode(requested, &cap)?;
        let mode = DisplayMode::from_spec(negotiated)
            .ok_or(VirtualDisplayError::InvalidSpec("协商出的显示模式无效"))?;
        self.driver.update_mode(id, mode)?;
        let record = self
            .mounted
            .get_mut(&id)
            .ok_or(VirtualDisplayError::NotFound(id))?;
        record.spec = negotiated;
        Ok(record.clone())
    }

    pub fn detach(&mut self, id: u32) -> Result<(), VirtualDisplayError> {
        if !self.mounted.contains_key(&id) {
            return Err(VirtualDisplayError::NotFound(id));
        }
        self.driver.detach(id)?;
        self.mounted.remove(&id);
        Ok(())
    }

    /// 卸载全部已挂载的虚拟显示器，返回未能成功卸载的错误列表（永不静默吞错）。
    pub fn detach_all(&mut self) -> Vec<(u32, VirtualDisplayError)> {
        let ids: Vec<u32> = self.mounted.keys().copied().collect();
        let mut errors = Vec::new();
        for id in ids {
            if let Err(err) = self.detach(id) {
                errors.push((id, err));
            }
        }
        errors
    }
}

impl Drop for HostVirtualDisplayManager {
    fn drop(&mut self) {
        let errors = self.detach_all();
        if !errors.is_empty() {
            tracing::error!(?errors, "销毁虚拟显示器管理器时部分显示器未能卸载");
        }
    }
}

#[cfg(test)]
mod tests {
    use kfr_core::extensions::virtual_display::VirtualDisplayBackendKind;

    use super::*;

    struct InMemoryDriver {
        attached: BTreeMap<u32, DisplayMode>,
        max_displays: u8,
    }

    impl InMemoryDriver {
        fn new(max_displays: u8) -> Self {
            Self {
                attached: BTreeMap::new(),
                max_displays,
            }
        }
    }

    impl VirtualDisplayDriver for InMemoryDriver {
        fn probe(&self) -> VirtualDisplayCapability {
            VirtualDisplayCapability {
                backend: VirtualDisplayBackendKind::WindowsIdd,
                available: self.max_displays > 0,
                max_displays: self.max_displays,
                max_width: 3840,
                max_height: 2160,
                max_refresh_hz: 144,
                detail: "test-idd".into(),
            }
        }

        fn attach(&mut self, id: u32, mode: DisplayMode) -> Result<Option<String>, VirtualDisplayError> {
            self.attached.insert(id, mode);
            Ok(Some(format!(r"\\.\DISPLAY{id}")))
        }

        fn update_mode(&mut self, id: u32, mode: DisplayMode) -> Result<(), VirtualDisplayError> {
            if !self.attached.contains_key(&id) {
                return Err(VirtualDisplayError::NotFound(id));
            }
            self.attached.insert(id, mode);
            Ok(())
        }

        fn detach(&mut self, id: u32) -> Result<(), VirtualDisplayError> {
            self.attached
                .remove(&id)
                .map(|_| ())
                .ok_or(VirtualDisplayError::NotFound(id))
        }
    }

    #[test]
    fn display_mode_requires_positive_dimensions_and_refresh() {
        let mode = DisplayMode::new(3840, 2160, 59_940).unwrap();
        assert_eq!(mode.width.get(), 3840);
        assert_eq!(mode.height.get(), 2160);
        assert_eq!(mode.refresh_millihertz.get(), 59_940);
        assert_eq!(DisplayMode::new(0, 2160, 60_000), None);
        assert_eq!(DisplayMode::new(3840, 0, 60_000), None);
        assert_eq!(DisplayMode::new(3840, 2160, 0), None);
    }

    #[test]
    fn manager_attaches_updates_enforces_limit_and_detaches_cleanly() {
        let mut mgr = HostVirtualDisplayManager::new(Box::new(InMemoryDriver::new(1)));
        let req = VirtualDisplaySpec::validated(2560, 1440, 120, false).unwrap();
        let mounted = mgr.attach(req).unwrap();
        assert_eq!(mounted.id, 1);
        assert_eq!(mounted.system_display_name.as_deref(), Some(r"\\.\DISPLAY1"));
        assert!(mgr.attach(req).is_err());

        let updated = mgr
            .update_mode(1, VirtualDisplaySpec::validated(3840, 2160, 144, false).unwrap())
            .unwrap();
        assert_eq!(updated.spec.width, 3840);
        assert_eq!(updated.spec.refresh_hz, 144);
        assert!(mgr.detach_all().is_empty());
        assert!(mgr.mounted_displays().is_empty());
    }
}
