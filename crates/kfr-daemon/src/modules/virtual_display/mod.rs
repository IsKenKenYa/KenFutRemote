//! Platform-neutral mode and identity for a host-managed virtual display.

use std::num::NonZeroU32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: NonZeroU32,
    pub height: NonZeroU32,
    pub refresh_millihertz: NonZeroU32,
}

impl DisplayMode {
    pub fn new(width: u32, height: u32, refresh_millihertz: u32) -> Option<Self> {
        Some(Self {
            width: NonZeroU32::new(width)?,
            height: NonZeroU32::new(height)?,
            refresh_millihertz: NonZeroU32::new(refresh_millihertz)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualDisplay {
    /// Stable identifier within the backend, including before attachment.
    pub id: u32,
    pub mode: DisplayMode,
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
