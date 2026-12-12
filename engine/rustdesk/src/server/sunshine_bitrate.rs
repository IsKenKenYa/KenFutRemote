use std::time::{Duration, Instant};

pub const MIN_STREAM_BITRATE_MBPS: u32 = 5;
pub const MAX_STREAM_BITRATE_MBPS: u32 = 500;
pub const DEFAULT_ROUTE_LIMIT_MBPS: u32 = 120;
const REFERENCE_FPS: f64 = 60.0;

/// 每个条目按 60 FPS 计，插值后按帧率缩放。
const RESOLUTIONS: [(u32, f64); 6] = [
    (640 * 360, 2.0),
    (854 * 480, 4.0),
    (1280 * 720, 10.0),
    (1920 * 1080, 20.0),
    (2560 * 1440, 32.27486121839514),
    (3840 * 2160, 72.36272269866329),
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StreamBitrate {
    pub bitrate_mbps: u32,
    pub chroma_444: bool,
}

impl StreamBitrate {
    pub fn route_ceiling_mbps(lan: bool, usb: bool) -> u32 {
        if lan || usb {
            MAX_STREAM_BITRATE_MBPS
        } else {
            DEFAULT_ROUTE_LIMIT_MBPS
        }
    }

    pub(crate) fn is_manual(self) -> bool {
        self.bitrate_mbps > 0
    }

    pub fn new(bitrate_mbps: u32, chroma_444: bool) -> Option<Self> {
        (bitrate_mbps == 0
            || (MIN_STREAM_BITRATE_MBPS..=MAX_STREAM_BITRATE_MBPS).contains(&bitrate_mbps))
        .then_some(Self {
            bitrate_mbps,
            chroma_444,
        })
    }

    pub fn target_mbps(self, width: u32, height: u32, fps: u32, route_limit_mbps: u32) -> f64 {
        let estimate = if self.bitrate_mbps == 0 {
            let pixels = width.saturating_mul(height);
            let pixels = pixels.clamp(RESOLUTIONS[0].0, RESOLUTIONS[RESOLUTIONS.len() - 1].0);
            let mut resolution = RESOLUTIONS[0].1;
            for interval in RESOLUTIONS.windows(2) {
                let [(low, low_mbps), (high, high_mbps)] = interval else {
                    continue;
                };
                if pixels <= *high {
                    let weight = f64::from(pixels - low) / f64::from(high - low);
                    resolution = low_mbps + (high_mbps - low_mbps) * weight;
                    break;
                }
            }
            let fps_factor = f64::from(fps) / REFERENCE_FPS;
            let fps_factor = if fps_factor > 1.0 {
                fps_factor.sqrt()
            } else {
                fps_factor
            };
            let chroma_factor = if self.chroma_444 { 2.0 } else { 1.0 };
            resolution * fps_factor * chroma_factor
        } else {
            f64::from(self.bitrate_mbps)
        };
        let limit = route_limit_mbps.clamp(MIN_STREAM_BITRATE_MBPS, MAX_STREAM_BITRATE_MBPS);
        estimate.clamp(f64::from(MIN_STREAM_BITRATE_MBPS), f64::from(limit))
    }
}

const STATIC_WINDOW: Duration = Duration::from_millis(250);
const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct SharpeningRefresh {
    next: Option<Instant>,
}

impl SharpeningRefresh {
    pub(crate) fn content_changed(&mut self, now: Instant) {
        self.next = Some(now + STATIC_WINDOW);
    }

    pub(crate) fn should_refresh(&mut self, now: Instant) -> bool {
        if self.next.is_some_and(|deadline| now >= deadline) {
            self.next = Some(now + REFRESH_INTERVAL);
            return true;
        }
        false
    }
}
