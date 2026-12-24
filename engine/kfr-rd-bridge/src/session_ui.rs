use std::{
    collections::{HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use base::message_proto::{
    CursorData, CursorPosition, DisplayInfo, FileEntry, FileType, KfrStreamBitrate, PeerInfo, SwitchDisplay,
    TerminalResponse, WindowsSession, terminal_response,
};
use hbb_common::{
    base64::{Engine, engine::general_purpose::STANDARD},
    compress::decompress,
    rendezvous_proto::ConnType,
};
use librustdesk::{
    InvokeUiSession, QualityStatus, VideoEgressCodec, VideoEgressFrame,
    kfr_video::{MediaRoute, MediaStats},
};
use serde_json::{Value, json};

use crate::{
    config::{Callback, Events},
    ffi::{INVALID, UNAVAILABLE, VideoCallback},
    multiproto::{AvailableRoutes, TransportTier, preferred_direct_candidates, settings::StreamSettings, usb_wired},
};

const CONNECTING: u8 = 0;
const CONNECTED: u8 = 1;
const ENDED: u8 = 2;
const RECONNECTING: u8 = 3;
const AWAITING_AUTH: u8 = 4;
pub(crate) const MAX_RECONNECT_ATTEMPTS: u32 = 5;
const MAX_CURSOR_SHAPES: usize = 64;

mod moonlight;
#[cfg(windows)]
mod moonlight_av1;
mod rustdesk;
mod transfer;

#[derive(Default)]
struct RateCounter {
    window_start_ms: AtomicU64,
    window_frames: AtomicU64,
    last_fps: AtomicU64,
}

impl RateCounter {
    fn record(&self, now_ms: u64) {
        let start = self.window_start_ms.load(Ordering::Relaxed);
        if start == 0 {
            self.window_start_ms.store(now_ms, Ordering::Relaxed);
            self.window_frames.store(1, Ordering::Relaxed);
            return;
        }
        let count = self.window_frames.fetch_add(1, Ordering::Relaxed) + 1;
        let elapsed = now_ms.saturating_sub(start);
        if elapsed >= 1_000
            && self
                .window_start_ms
                .compare_exchange(start, now_ms, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            self.window_frames.store(0, Ordering::Relaxed);
            let fps = (count.saturating_mul(1_000) + elapsed / 2) / elapsed;
            self.last_fps.store(fps, Ordering::Relaxed);
        }
    }

    fn fps(&self, now_ms: u64) -> Option<i32> {
        let start = self.window_start_ms.load(Ordering::Relaxed);
        if start == 0 {
            return None;
        }
        let elapsed = now_ms.saturating_sub(start);
        if elapsed > 2_500 {
            return Some(0);
        }
        let last = self.last_fps.load(Ordering::Relaxed);
        if last > 0 {
            return Some(last.min(i32::MAX as u64) as i32);
        }
        let count = self.window_frames.load(Ordering::Relaxed);
        if elapsed >= 200 && count > 0 {
            let fps = (count.saturating_mul(1_000) + elapsed / 2) / elapsed;
            return Some(fps.min(i32::MAX as u64) as i32);
        }
        Some(0)
    }

    fn reset(&self) {
        self.window_start_ms.store(0, Ordering::Relaxed);
        self.window_frames.store(0, Ordering::Relaxed);
        self.last_fps.store(0, Ordering::Relaxed);
    }
}

#[derive(Clone, Default)]
pub(crate) struct SessionUi {
    handle: u64,
    peer_id: String,
    events: Events,
    phase: Arc<AtomicU8>,
    active_display: Arc<AtomicUsize>,
    cursor_visible: Arc<AtomicBool>,
    cursor_shapes: Arc<Mutex<CursorShapes>>,
    video: Arc<Callback<VideoCallback>>,
    last_frame_unix_ms: Arc<AtomicU64>,
    last_peer_activity_unix_ms: Arc<AtomicU64>,
    rx_rate: Arc<RateCounter>,
    decode_rate: Arc<RateCounter>,
    telemetry: Arc<RwLock<Telemetry>>,
    jobs: Arc<AtomicI32>,
    transfers: Arc<Mutex<HashMap<i32, FileProgress>>>,
    last_error: Arc<Mutex<Option<(String, String)>>>,
    reconnect_reason: Arc<Mutex<Option<String>>>,
}

#[derive(Default)]
struct Telemetry {
    displays: Vec<DisplayInfo>,
    active: usize,
    route: &'static str,
    moonlight: bool,
    engine_fallback_reason: Option<&'static str>,
    codec: String,
    rtt_ms: i32,
    fps: i32,
    bitrate_kbps: f64,
    target_bitrate_mbps: f64,
    stream_settings: StreamSettings,
    routes: AvailableRoutes,
    control_routes: AvailableRoutes,
    udp_tier: Option<TransportTier>,
    udp_stats: MediaStats,
    tcp_video_frames_received: u64,
    peer_platform: String,
}

impl Telemetry {
    fn active_udp_tier(&self) -> Option<TransportTier> {
        self.udp_tier.filter(|_| self.stream_settings.mode != crate::multiproto::TransportMode::RustdeskCompat)
    }

    fn bitrate_tier(&self) -> TransportTier {
        use crate::multiproto::TransportMode;
        if self.stream_settings.mode == TransportMode::RustdeskCompat {
            return self.control_routes.select(TransportMode::Auto).unwrap_or_default();
        }
        self.active_udp_tier().or_else(|| self.routes.select(TransportMode::Auto)).unwrap_or_default()
    }

    fn profile(&self) -> KfrStreamBitrate {
        self.stream_settings.profile(self.bitrate_tier())
    }

    fn json(
        &self,
        last_frame_age_ms: Option<u64>,
        last_peer_activity_age_ms: Option<u64>,
        rx_fps: Option<i32>,
        decode_fps: Option<i32>,
    ) -> Value {
        let display = self.displays.get(self.active);
        let (width, height) = display.map(dimensions).unwrap_or_default();
        let rx_fps = rx_fps.unwrap_or(self.fps);
        let decode_fps = decode_fps.unwrap_or(0);
        let capabilities = json!({
            "live_fps_switch": !self.moonlight,
            "live_display_switch": !self.moonlight,
            "live_privacy_mode": !self.moonlight,
            "live_bitrate_switch": !self.moonlight,
            "live_transport_switch": !self.moonlight,
            "clipboard": !self.moonlight,
            "sas": !self.moonlight,
            "gamepad": self.moonlight,
        });
        if self.moonlight {
            return json!({
                "engine": "apollo_moonlight", "route_tag": self.route,
                "fps": self.fps, "rx_fps": rx_fps, "decode_fps": decode_fps,
                "rtt_ms": self.rtt_ms, "codec": self.codec,
                "width": width, "height": height, "bitrate_kbps": self.bitrate_kbps,
                "target_bitrate_mbps": self.target_bitrate_mbps,
                "actual_bitrate_mbps": self.bitrate_kbps / 1000.0,
                "display_refresh_hz": display.map_or(0, |display| display.refresh_rate_hz),
                "last_frame_age_ms": last_frame_age_ms,
                "last_peer_activity_age_ms": last_peer_activity_age_ms,
                "capabilities": capabilities,
            });
        }
        let bitrate_tier = self.bitrate_tier();
        let tier = if let Some(tier) = self.active_udp_tier() {
            tier
        } else if self.control_routes.relay {
            TransportTier::Relay
        } else {
            TransportTier::RustdeskCompat
        };
        json!({
            "engine": "rustdesk",
            "engine_fallback_reason": self.engine_fallback_reason,
            "fps": self.fps, "rx_fps": rx_fps, "decode_fps": decode_fps,
            "rtt_ms": self.rtt_ms, "route_tag": self.route, "codec": self.codec,
            "width": width, "height": height, "bitrate_kbps": self.bitrate_kbps,
            "transport_tier": tier,
            "effective_ceiling_mbps": bitrate_tier.bitrate_ceiling_mbps(),
            "ceiling_reason": bitrate_tier.ceiling_reason(),
            "fec_recovery_rate": self.udp_stats.fec_recovery_rate,
            "udp_video_packets_received": self.udp_stats.packets_received,
            "udp_video_frames_received": self.udp_stats.frames_received,
            "udp_video_frames_recovered": self.udp_stats.frames_recovered,
            "udp_video_frames_dropped": self.udp_stats.frames_dropped,
            "udp_video_frame_sequence_gaps": self.udp_stats.frame_sequence_gaps,
            "tcp_video_frames_received": self.tcp_video_frames_received,
            "target_bitrate_mbps": self.target_bitrate_mbps,
            "actual_bitrate_mbps": self.bitrate_kbps / 1_000.0,
            "display_refresh_hz": display.map_or(0, |display| display.refresh_rate_hz),
            "last_frame_age_ms": last_frame_age_ms,
            "last_peer_activity_age_ms": last_peer_activity_age_ms,
            "capabilities": capabilities,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct FileProgress {
    file_num: i32,
    speed: f64,
    finished: u64,
    total: u64,
}

#[derive(Default)]
struct CursorShapes {
    seen: VecDeque<(u64, u64)>,
    hidden_id: Option<String>,
}

impl CursorShapes {
    fn remember(&mut self, data: &CursorData) -> bool {
        let mut hasher = DefaultHasher::new();
        (data.width, data.height, data.hotx, data.hoty, &data.colors).hash(&mut hasher);
        let digest = hasher.finish();
        if let Some(index) = self.seen.iter().position(|(id, _)| *id == data.id) {
            if self.seen[index].1 == digest {
                return false;
            }
            self.seen.remove(index);
        } else if self.seen.len() == MAX_CURSOR_SHAPES {
            self.seen.pop_front();
        }
        self.seen.push_back((data.id, digest));
        true
    }
}

impl SessionUi {
    pub(crate) fn new(handle: u64, peer_id: String, events: Events) -> Self {
        Self {
            handle,
            peer_id,
            events,
            cursor_visible: Arc::new(AtomicBool::new(true)),
            ..Self::default()
        }
    }

    pub(crate) fn state(&self, state: &str) {
        self.events
            .emit(json!({"type": "session_state", "session_handle": self.handle, "state": state}));
    }

    fn emit_error_state(&self, state: &str, title: &str, text: &str) {
        let diag = crate::diagnostics::classify_connection_error(&self.peer_id, title, text);
        self.events.emit(json!({
            "type": "session_state",
            "session_handle": self.handle,
            "state": state,
            "error_code": diag.error_code,
            "error_message": diag.error_message,
            "error_detail": diag.error_detail,
            "verbose_mode": diag.verbose_mode,
            "diagnostic_report": diag.diagnostic_report,
        }));
    }

    pub(crate) fn connected(&self) -> bool {
        self.phase.load(Ordering::Acquire) == CONNECTED
    }

    pub(crate) fn ended(&self) -> bool {
        self.phase.load(Ordering::Acquire) == ENDED
    }

    pub(crate) fn begin_stop(&self) -> bool {
        matches!(self.phase.swap(ENDED, Ordering::AcqRel), CONNECTING | RECONNECTING)
    }

    pub(crate) fn take_reconnect_reason(&self) -> Option<String> {
        self.reconnect_reason.lock().unwrap().take()
    }

    pub(crate) fn reconnecting(&self, attempt: u32, reason: &str) -> bool {
        self.reconnecting_with_max(attempt, MAX_RECONNECT_ATTEMPTS, reason)
    }

    pub(crate) fn reconnecting_with_max(&self, attempt: u32, max_attempts: u32, reason: &str) -> bool {
        if self.phase.fetch_update(Ordering::AcqRel, Ordering::Acquire, |phase| {
            (!matches!(phase, ENDED | AWAITING_AUTH)).then_some(RECONNECTING)
        }).is_err() {
            return false;
        }
        self.transfers.lock().unwrap().clear();
        *self.cursor_shapes.lock().unwrap() = CursorShapes::default();
        self.events.emit(json!({
            "type": "session_state", "session_handle": self.handle, "state": "reconnecting",
            "attempt": attempt, "max_attempts": max_attempts, "reason": reason,
        }));
        true
    }

    pub(crate) fn reconnect_exhausted(&self, reason: &str) {
        self.connection_error("Connection Error", reason);
    }

    pub(crate) fn connection_error(&self, title: &str, text: &str) {
        *self.last_error.lock().unwrap() = Some((title.to_owned(), text.to_owned()));
        self.emit_error_state("error", title, text);
    }

    fn awaiting_auth(&self) {
        self.phase.fetch_update(Ordering::AcqRel, Ordering::Acquire, |phase| {
            (phase != ENDED).then_some(AWAITING_AUTH)
        }).ok();
        self.take_reconnect_reason();
    }

    pub(crate) fn finished(&self) {
        self.begin_stop();
        *self.cursor_shapes.lock().unwrap() = CursorShapes::default();
        let last_error = self.last_error.lock().ok().and_then(|g| g.clone());
        crate::diagnostics::record_event(
            hbb_common::log::Level::Info,
            "kfr_rd_bridge::session",
            format!(
                "session_finished handle={} peer={} has_error={}",
                self.handle,
                self.peer_id,
                last_error.is_some()
            ),
        );
        let (title, text) = last_error.unwrap_or_default();
        self.emit_error_state("closed", &title, &text);
    }

    pub(crate) fn stats(&self) -> Value {
        let now_ms = Self::now_unix_ms();
        self.telemetry.read().unwrap().json(
            self.last_frame_age_ms(),
            self.last_peer_activity_age_ms(),
            self.rx_rate.fps(now_ms),
            self.decode_rate.fps(now_ms),
        )
    }

    pub(crate) fn engine_fallback(&self, reason: &'static str) {
        self.telemetry.write().unwrap().engine_fallback_reason = Some(reason);
        let mut quality = self.stats();
        // RustDesk 还没有报告传输路径。
        quality["transport_tier"] = Value::Null;
        self.emit_quality(quality);
    }

    fn emit_quality(&self, mut quality: Value) {
        quality["type"] = json!("quality");
        quality["session_handle"] = json!(self.handle);
        self.events.emit(quality);
    }

    pub(crate) fn configure_stream(&self, apply: impl FnOnce(&mut StreamSettings)) -> KfrStreamBitrate {
        let mut data = self.telemetry.write().unwrap();
        apply(&mut data.stream_settings);
        data.profile()
    }

    pub(crate) fn peer_platform(&self) -> String {
        self.telemetry.read().unwrap().peer_platform.clone()
    }

    pub(crate) fn mouse_position(&self, x: f64, y: f64) -> Result<(i32, i32), i32> {
        let data = self.telemetry.read().unwrap();
        let display = data.displays.get(data.active).ok_or(UNAVAILABLE)?;
        let scale = |pos: f64, origin: i32, length: i32| {
            origin.saturating_add((pos * f64::from(length.saturating_sub(1))).round() as i32)
        };
        Ok((
            scale(x, display.x, display.width),
            scale(y, display.y, display.height),
        ))
    }

    pub(crate) fn check_display(&self, index: usize) -> Result<(), i32> {
        let telemetry = self.telemetry.read().unwrap();
        if telemetry.displays.get(index).is_some() {
            Ok(())
        } else {
            Err(INVALID)
        }
    }

    pub(crate) fn next_job(&self) -> i32 {
        self.jobs.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    pub(crate) fn next_transfer(&self) -> i32 {
        let id = self.next_job();
        self.transfers
            .lock()
            .unwrap()
            .insert(id, FileProgress::default());
        id
    }

    pub(crate) fn forget_transfer(&self, id: i32) {
        self.transfers.lock().unwrap().remove(&id);
    }

    pub(crate) fn set_video(&self, callback: Option<VideoCallback>, data: usize) {
        *self.video.write().unwrap() = callback.map(|callback| (callback, data));
    }

    pub(crate) fn clear_video(&self) {
        self.set_video(None, 0);
    }

    fn now_unix_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }

    pub(crate) fn note_peer_activity(&self) {
        let now_ms = Self::now_unix_ms();
        self.last_peer_activity_unix_ms.fetch_max(now_ms, Ordering::Relaxed);
    }

    pub(crate) fn note_peer_activity_with_age(&self, age_ms: u64) {
        let now_ms = Self::now_unix_ms();
        let observed = now_ms.saturating_sub(age_ms);
        if observed > 0 {
            self.last_peer_activity_unix_ms.fetch_max(observed, Ordering::Relaxed);
        }
    }

    pub(crate) fn note_rx_frame(&self) {
        let now_ms = Self::now_unix_ms();
        self.rx_rate.record(now_ms);
        self.last_peer_activity_unix_ms.fetch_max(now_ms, Ordering::Relaxed);
    }

    pub(crate) fn note_video_frame(&self) {
        let now_ms = Self::now_unix_ms();
        self.decode_rate.record(now_ms);
        self.last_frame_unix_ms.fetch_max(now_ms, Ordering::Relaxed);
        self.last_peer_activity_unix_ms.fetch_max(now_ms, Ordering::Relaxed);
    }

    pub(crate) fn last_frame_age_ms(&self) -> Option<u64> {
        let last = self.last_frame_unix_ms.load(Ordering::Relaxed);
        if last == 0 {
            return None;
        }
        let now_ms = Self::now_unix_ms().max(last);
        Some(now_ms.saturating_sub(last))
    }

    pub(crate) fn last_peer_activity_age_ms(&self) -> Option<u64> {
        let last = self.last_peer_activity_unix_ms.load(Ordering::Relaxed);
        if last == 0 {
            return None;
        }
        let now_ms = Self::now_unix_ms().max(last);
        Some(now_ms.saturating_sub(last))
    }

    pub(crate) fn measured_rx_fps(&self) -> Option<i32> {
        self.rx_rate.fps(Self::now_unix_ms())
    }

    pub(crate) fn measured_decode_fps(&self) -> Option<i32> {
        self.decode_rate.fps(Self::now_unix_ms())
    }

    pub(crate) fn clear_moonlight_state(&self) {
        self.telemetry.write().unwrap().moonlight = false;
        self.last_frame_unix_ms.store(0, Ordering::Relaxed);
        self.last_peer_activity_unix_ms.store(0, Ordering::Relaxed);
        self.rx_rate.reset();
        self.decode_rate.reset();
    }

    pub(crate) fn video_frame(&self, display: usize, frame: VideoEgressFrame<'_>) -> bool {
        self.note_video_frame();
        let callback = self.video.read().unwrap();
        let Some((callback, user_data)) = *callback else {
            // 原生解码器尚未接入时丢弃 Annex B 帧，保留已协商的编解码器。
            return matches!(frame, VideoEgressFrame::AnnexB { .. });
        };
        let user_data = user_data as *mut _;
        match frame {
            VideoEgressFrame::AnnexB { codec, frames } => {
                let kind = match codec {
                    VideoEgressCodec::H264 => 0,
                    VideoEgressCodec::H265 => 1,
                    _ => return false,
                };
                let (width, height) = {
                    let data = self.telemetry.read().unwrap();
                    if display != data.active {
                        return true;
                    }
                    data.displays
                        .get(display)
                        .map(dimensions)
                        .unwrap_or_default()
                };
                for frame in frames {
                    unsafe {
                        callback(
                            self.handle,
                            kind,
                            frame.data.as_ptr(),
                            frame.data.len(),
                            width,
                            height,
                            (frame.pts.max(0) as u64).saturating_mul(1000),
                            0,
                            user_data,
                        );
                    }
                }
            }
            VideoEgressFrame::D3d11(frame) => {
                if display != self.active_display.load(Ordering::Relaxed) {
                    return false;
                }
                unsafe {
                    callback(
                        self.handle,
                        3,
                        frame.shared_handle as *const u8,
                        0,
                        frame.width,
                        frame.height,
                        frame.pts_us,
                        frame.adapter_luid,
                        user_data,
                    );
                }
            }
        }
        true
    }

    fn emit_displays(&self) {
        let data = self.telemetry.read().unwrap();
        let displays: Vec<_> = data
            .displays
            .iter()
            .enumerate()
            .map(|(index, display)| {
                let (width, height) = dimensions(display);
                let name = if display.name.is_empty() {
                    format!("Display {}", index + 1)
                } else {
                    display.name.clone()
                };
                json!({
                    "index": index, "name": name, "width": width, "height": height,
                    "refresh_hz": display.refresh_rate_hz, "refresh_rate_hz": display.refresh_rate_hz,
                    "is_virtual": display.is_virtual, "is_primary": display.x == 0 && display.y == 0
                })
            })
            .collect();
        self.events.emit(json!({
            "type": "displays", "session_handle": self.handle,
            "active_index": data.active, "displays": displays
        }));
    }

    fn update_active(&self, data: &mut Telemetry, index: usize) {
        data.active = index.min(data.displays.len().saturating_sub(1));
        self.active_display.store(data.active, Ordering::Relaxed);
    }

    fn progress(&self, percent: u64) {
        self.events.emit(
            json!({"type": "file_progress", "session_handle": self.handle, "percent": percent}),
        );
    }

    fn file_progress(&self, id: i32, progress: FileProgress, done: bool, error: &str) {
        self.events.emit(json!({
            "type": "fs_job_progress", "handle": self.handle, "job_id": id,
            "file_num": progress.file_num, "speed": progress.speed,
            "finished_size": progress.finished, "total_size": progress.total,
            "done": done, "error": error,
        }));
    }
}

fn dimensions(display: &DisplayInfo) -> (u32, u32) {
    (display.width.max(0) as u32, display.height.max(0) as u32)
}

fn usb_interfaces() -> Vec<usb_wired::UsbInterfaceInfo> {
    match usb_wired::enumerate() {
        Ok(interfaces) => interfaces,
        Err(error) => {
            hbb_common::log::warn!("Could not enumerate USB network interfaces: {error}");
            Vec::new()
        }
    }
}

fn is_transient_dial_error(text: &str) -> bool {
    text == "Remote desktop is offline"
        || text.starts_with("Failed to connect via rendezvous server")
        || text.starts_with("Failed to connect via relay server")
        || text.starts_with("Failed to connect to rendezvous server")
        || text == "Failed to make direct connection to remote desktop"
}

#[cfg(test)]
impl SessionUi {
    pub(crate) fn available_routes(&self) -> AvailableRoutes {
        self.telemetry.read().unwrap().routes
    }
}

#[cfg(test)]
mod tests;
