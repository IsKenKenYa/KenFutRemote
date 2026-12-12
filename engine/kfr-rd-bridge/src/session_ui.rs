use std::{
    collections::{HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering},
    },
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

    fn json(&self) -> Value {
        let display = self.displays.get(self.active);
        let (width, height) = display.map(dimensions).unwrap_or_default();
        let bitrate_tier = self.bitrate_tier();
        let tier = if let Some(tier) = self.active_udp_tier() {
            tier
        } else if self.control_routes.relay {
            TransportTier::Relay
        } else {
            TransportTier::RustdeskCompat
        };
        json!({
            "fps": self.fps, "rtt_ms": self.rtt_ms, "route_tag": self.route, "codec": self.codec,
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
        if self.phase.fetch_update(Ordering::AcqRel, Ordering::Acquire, |phase| {
            (!matches!(phase, ENDED | AWAITING_AUTH)).then_some(RECONNECTING)
        }).is_err() {
            return false;
        }
        self.transfers.lock().unwrap().clear();
        *self.cursor_shapes.lock().unwrap() = CursorShapes::default();
        self.events.emit(json!({
            "type": "session_state", "session_handle": self.handle, "state": "reconnecting",
            "attempt": attempt, "max_attempts": MAX_RECONNECT_ATTEMPTS, "reason": reason,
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
        self.telemetry.read().unwrap().json()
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

    pub(crate) fn video_frame(&self, display: usize, frame: VideoEgressFrame<'_>) -> bool {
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

impl InvokeUiSession for SessionUi {
    fn set_peer_info(&self, peer_info: &PeerInfo) {
        {
            let mut data = self.telemetry.write().unwrap();
            data.displays.clone_from(&peer_info.displays);
            self.update_active(
                &mut data,
                usize::try_from(peer_info.current_display).unwrap_or_default(),
            );
            data.peer_platform.clone_from(&peer_info.platform);
        }
        self.emit_displays();
        self.events.emit(json!({"type": "peers_changed"}));
    }

    fn set_displays(&self, displays: &Vec<DisplayInfo>) {
        self.sync_displays(displays);
    }

    fn sync_displays(&self, displays: &Vec<DisplayInfo>) -> Option<i32> {
        let mut data = self.telemetry.write().unwrap();
        let active = data.active;
        let was_empty = data.displays.is_empty();
        data.displays.clone_from(displays);
        self.update_active(&mut data, active);
        let fallback = (!displays.is_empty() && (data.active != active || was_empty))
            .then_some(data.active as i32);
        drop(data);
        self.emit_displays();
        fallback
    }

    fn set_current_display(&self, index: i32) {
        if let Ok(index) = usize::try_from(index) {
            self.update_active(&mut self.telemetry.write().unwrap(), index);
            self.emit_displays();
        }
    }

    fn switch_display(&self, display: &SwitchDisplay) {
        if let Ok(index) = usize::try_from(display.display) {
            let mut data = self.telemetry.write().unwrap();
            if let Some(current) = data.displays.get_mut(index) {
                if display.width > 0 && display.height > 0 {
                    current.x = display.x;
                    current.y = display.y;
                    current.width = display.width;
                    current.height = display.height;
                    current.cursor_embedded = display.cursor_embedded;
                }
                self.update_active(&mut data, index);
                drop(data);
                self.emit_displays();
            }
        }
    }

    fn on_connected(&self, conn_type: ConnType) {
        crate::diagnostics::record_event(
            hbb_common::log::Level::Info,
            "kfr_rd_bridge::session",
            format!(
                "session_connected handle={} peer={} conn_type={conn_type:?}",
                self.handle, self.peer_id
            ),
        );
        if self
            .phase
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |phase| {
                matches!(phase, CONNECTING | RECONNECTING | AWAITING_AUTH).then_some(CONNECTED)
            })
            .is_ok()
        {
            self.state("connected");
        }
    }

    fn set_connection_type(&self, _: bool, direct: bool, stream_type: &str) {
        let route = if direct {
            "direct"
        } else if stream_type.eq_ignore_ascii_case("webrtc") {
            "webrtc"
        } else {
            "relay"
        };
        crate::diagnostics::record_event(
            hbb_common::log::Level::Info,
            "kfr_rd_bridge::session",
            format!(
                "route_changed handle={} peer={} route={route} direct={direct} stream_type={stream_type}",
                self.handle, self.peer_id
            ),
        );
        {
            let mut data = self.telemetry.write().unwrap();
            data.route = route;
            data.control_routes.relay = !direct;
            data.routes = data.control_routes;
        }
        self.events.emit(
            json!({"type": "route_changed", "session_handle": self.handle, "route_tag": route}),
        );
    }

    fn kfr_direct_candidates(&self, addresses: &[SocketAddr]) -> Vec<(SocketAddr, &'static str)> {
        let mode = self.telemetry.read().unwrap().stream_settings.mode;
        preferred_direct_candidates(mode, addresses, &usb_interfaces())
    }

    fn kfr_stream_profile(&self, local_ip: IpAddr, direct: bool, stream_type: &str) -> Option<KfrStreamBitrate> {
        let usb_interfaces = if direct { usb_interfaces() } else { Vec::new() };
        let mut data = self.telemetry.write().unwrap();
        data.control_routes = AvailableRoutes::from_rustdesk(direct, local_ip, stream_type, &usb_interfaces);
        data.routes = data.control_routes;
        data.udp_tier = None;
        data.udp_stats = MediaStats::default();
        data.tcp_video_frames_received = 0;
        data.target_bitrate_mbps = 0.0;
        data.bitrate_kbps = 0.0;
        Some(data.profile())
    }

    fn kfr_video_mode(&self) -> Option<&'static str> {
        Some(self.telemetry.read().unwrap().stream_settings.mode.as_str())
    }

    fn kfr_video_route(&self, route: Option<MediaRoute>) -> Option<KfrStreamBitrate> {
        let tier = route.map(crate::multiproto::active_media_tier);
        let mut data = self.telemetry.write().unwrap();
        let previous = data.udp_tier;
        data.udp_tier = tier;
        data.routes = tier.map_or(data.control_routes, |tier| data.control_routes.with_media(tier));
        if tier.is_none() {
            data.udp_stats = MediaStats::default();
        }
        let profile = data.profile();
        if previous != tier {
            let quality = data.json();
            drop(data);
            self.emit_quality(quality);
        }
        Some(profile)
    }

    fn kfr_video_stats(&self, stats: MediaStats, _frame_received: bool) {
        self.telemetry.write().unwrap().udp_stats = stats;
    }

    fn kfr_tcp_video_frame(&self) {
        let mut data = self.telemetry.write().unwrap();
        data.tcp_video_frames_received += 1;
    }

    fn update_quality_status(&self, quality: QualityStatus) {
        let mut data = self.telemetry.write().unwrap();
        if let Some(fps) = quality.fps.get(&data.active) {
            data.fps = (*fps).max(0);
        }
        if let Some(delay) = quality.delay {
            data.rtt_ms = delay.max(0);
        }
        if let Some(target) = quality.kfr_target_bitrate_kbps
            .or_else(|| quality.target_bitrate.map(|target| target.max(0) as u32))
        {
            data.target_bitrate_mbps = f64::from(target) / 1_000.0;
        }
        if let Some(codec) = quality.codec_format {
            data.codec = format!("{codec:?}");
        }
        if let Some(speed) = quality
            .speed
            .as_deref()
            .and_then(|speed| speed.strip_suffix("kB/s"))
            .and_then(|speed| speed.parse::<f64>().ok())
        {
            data.bitrate_kbps = speed * 8.192;
        }
        let quality = data.json();
        drop(data);
        self.emit_quality(quality);
    }

    fn set_cursor_data(&self, data: CursorData) {
        let shape = data.id.to_string();
        let changed = {
            let mut shapes = self.cursor_shapes.lock().unwrap();
            if self.ended() {
                return;
            }
            if data.width == 1 && data.height == 1 && data.colors.as_ref() == [0, 0, 0, 0] {
                shapes.hidden_id = Some(shape.clone());
            } else if shapes.hidden_id.as_deref() == Some(&shape) {
                shapes.hidden_id = None;
            }
            shapes.remember(&data)
        };
        self.set_cursor_id(shape);
        if changed {
            self.events.emit(json!({
                "type": "cursor_shape", "session_handle": self.handle, "cursor_id": data.id,
                "hotx": data.hotx, "hoty": data.hoty, "width": data.width, "height": data.height,
                "colors_base64": STANDARD.encode(&data.colors),
            }));
        }
    }

    fn set_cursor_id(&self, shape: String) {
        let visible = self.cursor_shapes.lock().unwrap().hidden_id.as_deref() != Some(shape.as_str());
        if self.cursor_visible.swap(visible, Ordering::Relaxed) != visible {
            self.events.emit(json!({
                "type": "cursor_visibility", "session_handle": self.handle, "visible": visible,
            }));
        }
        self.events.emit(json!({
            "type": "cursor", "session_handle": self.handle, "shape": shape, "visible": visible,
        }));
    }

    fn text_clipboard_received(&self, text: &str) {
        self.events
            .emit(json!({"type": "clipboard", "session_handle": self.handle, "text": text}));
    }

    fn transfer_progress(&self, id: i32, finished: u64, total: u64) {
        let progress = {
            let mut transfers = self.transfers.lock().unwrap();
            let progress = transfers.get_mut(&id);
            progress.map(|progress| {
                progress.finished = finished;
                progress.total = progress.total.max(total);
                *progress
            })
        };
        if let Some(progress) = progress {
            self.file_progress(id, progress, false, "");
        }
        if total != 0 {
            self.progress(
                finished
                    .saturating_mul(100)
                    .checked_div(total)
                    .unwrap_or(0)
                    .min(100),
            );
        }
    }

    fn job_done(&self, id: i32, file_num: i32) {
        let mut progress = self
            .transfers
            .lock()
            .unwrap()
            .remove(&id)
            .unwrap_or_default();
        progress.file_num = file_num;
        progress.speed = 0.0;
        progress.finished = progress.total.max(progress.finished);
        self.file_progress(id, progress, true, "");
        self.progress(100);
    }

    fn job_error(&self, id: i32, error: String, file_num: i32) {
        let mut progress = self
            .transfers
            .lock()
            .unwrap()
            .remove(&id)
            .unwrap_or_default();
        progress.file_num = file_num;
        progress.speed = 0.0;
        self.file_progress(id, progress, true, &error);
        self.events.emit(
            json!({"type": "file_progress", "session_handle": self.handle, "state": "error"}),
        );
    }

    fn msgbox(&self, kind: &str, title: &str, text: &str, _: &str, retry: bool) {
        if self.ended() {
            return;
        }
        let log_level = if kind == "error" || kind.contains("error") {
            hbb_common::log::Level::Warn
        } else {
            hbb_common::log::Level::Info
        };
        crate::diagnostics::record_event(
            log_level,
            "kfr_rd_bridge::session",
            format!(
                "msgbox handle={} peer={} kind={kind} retry={retry} title={title} text={text}",
                self.handle, self.peer_id
            ),
        );
        match kind {
            "input-2fa" => {
                self.awaiting_auth();
                self.state("two_factor_required");
                self.events.emit(json!({
                    "type": "session_2fa_required", "handle": self.handle, "title": title, "text": text,
                }));
            }
            "password"
            | "re-input-password"
            | "input-password"
            | "terminal-admin-login-password" => {
                self.awaiting_auth();
                self.events.emit(json!({
                    "type": "session_state", "session_handle": self.handle,
                    "state": "auth_required", "prompt": if text.is_empty() { title } else { text },
                }));
                self.events.emit(json!({
                    "type": "session_password_required", "handle": self.handle, "title": title,
                    "text": text, "is_retry": retry || kind == "re-input-password",
                }));
            }
            "restarting" | "restarting-show" => {
                self.transport_lost(title);
            }
            "error" if title == "Connection Error"
                && self.phase.load(Ordering::Acquire) == RECONNECTING
                && (retry || is_transient_dial_error(text)) =>
            {
                self.transport_lost(text);
            }
            "error" => self.connection_error(title, text),
            kind if kind.starts_with("insecure-connection") => self.connection_error(
                "服务端公钥校验失败",
                "服务端公钥不匹配或无法建立端到端加密，请在「设置 → 网络」重新点击「同步配置」后重试。",
            ),
            _ => {}
        }
    }

    fn transport_lost(&self, reason: &str) -> bool {
        if matches!(self.phase.load(Ordering::Acquire), CONNECTED | RECONNECTING) {
            *self.reconnect_reason.lock().unwrap() = Some(reason.to_owned());
            true
        } else {
            false
        }
    }

    fn update_folder_files(
        &self,
        id: i32,
        files: &Vec<FileEntry>,
        path: String,
        is_local: bool,
        only_count: bool,
    ) {
        if let Some(job) = self.transfers.lock().unwrap().get_mut(&id) {
            job.total = files
                .iter()
                .fold(0u64, |total, file| total.saturating_add(file.size));
            return;
        }
        if only_count {
            return;
        }
        let windows = if is_local {
            cfg!(windows)
        } else {
            self.telemetry.read().unwrap().peer_platform == "Windows"
        };
        let separator = if windows { '\\' } else { '/' };
        let entries: Vec<_> = files
            .iter()
            .map(|file| {
                let entry_type = file.entry_type.enum_value();
                let is_dir = matches!(
                    entry_type,
                    Ok(FileType::Dir | FileType::DirLink | FileType::DirDrive)
                );
                let entry_path = if windows && entry_type == Ok(FileType::DirDrive) {
                    format!("{}\\", file.name)
                } else if path.is_empty() {
                    file.name.clone()
                } else if path.ends_with(separator) || (windows && path.ends_with('/')) {
                    format!("{path}{}", file.name)
                } else {
                    format!("{path}{separator}{}", file.name)
                };
                json!({
                    "name": file.name, "path": entry_path, "is_dir": is_dir,
                    "size": file.size, "modified": file.modified_time,
                })
            })
            .collect();
        self.events.emit(json!({
            "type": "fs_dir_list", "handle": self.handle, "path": path, "entries": entries,
            "is_local": is_local,
        }));
    }

    fn override_file_confirm(
        &self,
        id: i32,
        file_num: i32,
        path: String,
        is_upload: bool,
        is_identical: bool,
    ) {
        self.events.emit(json!({
            "type": "fs_override_confirm", "handle": self.handle, "job_id": id,
            "path": path, "file_num": file_num, "is_upload": is_upload, "is_identical": is_identical,
        }));
    }

    fn job_progress(&self, id: i32, file_num: i32, speed: f64, finished: f64) {
        // RustDesk 接着发送整数大小，并通过 transfer_progress 补齐总量。
        if let Some(progress) = self.transfers.lock().unwrap().get_mut(&id) {
            progress.file_num = file_num;
            progress.speed = speed;
            progress.finished = finished as u64;
        }
    }

    fn set_cursor_position(&self, cp: CursorPosition) {
        self.events.emit(json!({
            "type": "cursor_position", "session_handle": self.handle, "x": cp.x, "y": cp.y,
        }));
    }

    // C ABI 没有其余界面操作的入口。
    fn set_display(&self, x: i32, y: i32, width: i32, height: i32, embedded: bool, scale: f64) {
        if !self.connected() || width <= 0 || height <= 0 {
            return;
        }
        let mut data = self.telemetry.write().unwrap();
        let active = data.active;
        let Some(display) = data.displays.get_mut(active) else {
            return;
        };
        if (display.x, display.y, display.width, display.height, display.cursor_embedded, display.scale)
            == (x, y, width, height, embedded, scale)
        {
            return;
        }
        display.x = x;
        display.y = y;
        display.width = width;
        display.height = height;
        display.cursor_embedded = embedded;
        display.scale = scale;
        drop(data);
        self.emit_displays();
    }
    fn set_platform_additions(&self, _: &str) {}
    fn update_privacy_mode(&self) {}
    fn set_permission(&self, _: &str, _: bool) {}
    fn close_success(&self) {}
    fn set_fingerprint(&self, _: String) {}
    fn clear_all_jobs(&self) {
        self.transfers.lock().unwrap().clear();
    }
    fn new_message(&self, _: String) {}
    fn update_transfer_list(&self) {}
    fn load_last_job(&self, _: i32, _: &str, _: bool) {}
    fn confirm_delete_files(&self, _: i32, _: i32, _: String) {}
    fn update_block_input_state(&self, _: bool) {}
    fn adapt_size(&self) {}
    fn on_rgba(&self, _display: usize, _rgb: &mut scrap::ImageRgb) {
        #[cfg(target_os = "macos")]
        crate::ffi::boundary((), || {
            let callback = self.video.read().unwrap();
            if let Some((callback, context)) = *callback {
                if _display == self.active_display.load(Ordering::Relaxed) {
                    if let Some(buffer) = crate::mac_video::PixelBuffer::from_rgb(_rgb) {
                        unsafe {
                            callback(
                                self.handle,
                                2,
                                buffer.0.cast(),
                                0,
                                _rgb.w as u32,
                                _rgb.h as u32,
                                0,
                                0,
                                context as *mut _,
                            );
                        }
                    }
                }
            }
        });
    }
    fn cancel_msgbox(&self, _: &str) {}
    fn switch_back(&self, _: &str) {}
    fn portable_service_running(&self, _: bool) {}
    fn on_voice_call_started(&self) {}
    fn on_voice_call_closed(&self, _: &str) {}
    fn on_voice_call_waiting(&self) {}
    fn on_voice_call_incoming(&self) {}
    fn get_rgba(&self, _: usize) -> *const u8 {
        std::ptr::null()
    }
    fn next_rgba(&self, _: usize) {}
    fn set_multiple_windows_session(&self, _: Vec<WindowsSession>) {}
    fn update_record_status(&self, _: bool) {}
    fn printer_request(&self, _: i32, _: String) {}
    fn handle_screenshot_resp(&self, _: String, _: String) {}
    fn handle_terminal_response(&self, response: TerminalResponse) {
        use terminal_response::Union;

        let (id, data, closed) = match response.union {
            Some(Union::Data(data)) => {
                let encoded = if data.compressed {
                    STANDARD.encode(decompress(&data.data))
                } else {
                    STANDARD.encode(&data.data)
                };
                (data.terminal_id, encoded, false)
            }
            Some(Union::Closed(closed)) => (closed.terminal_id, String::new(), true),
            Some(Union::Opened(opened)) => (opened.terminal_id, String::new(), !opened.success),
            Some(Union::Error(error)) => {
                self.events.emit(json!({
                    "type": "terminal_output", "handle": self.handle,
                    "terminal_id": error.terminal_id, "data_base64": "", "closed": false,
                    "error": error.message,
                }));
                return;
            }
            _ => return,
        };
        self.events.emit(json!({
            "type": "terminal_output", "handle": self.handle, "terminal_id": id,
            "data_base64": data, "closed": closed,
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
mod tests {
    use super::*;

    #[test]
    fn quality_events_and_stats_use_the_active_displays_refresh_and_measured_bitrate() {
        let (events, mut receiver) = Events::channel();
        let ui = SessionUi::new(17, "example.test".into(), events);
        ui.set_peer_info(&PeerInfo {
            displays: vec![
                DisplayInfo { width: 1920, height: 1080, refresh_rate_hz: 60, ..Default::default() },
                DisplayInfo { width: 2560, height: 1440, refresh_rate_hz: 144, ..Default::default() },
            ],
            ..Default::default()
        });
        ui.set_current_display(1);
        ui.kfr_stream_profile("192.168.1.2".parse().unwrap(), false, "Relay");
        ui.set_connection_type(true, false, "Relay");
        ui.update_quality_status(QualityStatus {
            speed: Some("5000kB/s".into()),
            fps: [(1, 120)].into(),
            delay: Some(11),
            target_bitrate: Some(20_000),
            kfr_target_bitrate_kbps: Some(50_000),
            ..Default::default()
        });
        let stats = ui.stats();
        assert_eq!(stats, json!({
            "fps":120, "rtt_ms":11, "route_tag":"relay", "codec":"",
            "width":2560, "height":1440, "bitrate_kbps":40_960.0,
            "transport_tier":"relay", "target_bitrate_mbps":50.0,
            "effective_ceiling_mbps":120, "ceiling_reason":"public_relay_cap",
            "fec_recovery_rate":f64::default(), "udp_video_packets_received":0,
            "udp_video_frames_received":0, "udp_video_frames_recovered":0,
            "udp_video_frames_dropped":0, "tcp_video_frames_received":0,
            "udp_video_frame_sequence_gaps":0,
            "actual_bitrate_mbps":40.96, "display_refresh_hz":144,
        }));
        let mut event = std::iter::from_fn(|| receiver.try_recv().ok())
            .find(|event| event["type"] == "quality").unwrap();
        assert_eq!(event.as_object_mut().unwrap().remove("session_handle"), Some(json!(17)));
        event.as_object_mut().unwrap().remove("type");
        assert_eq!(event, stats);
    }

    #[test]
    fn display_hotplug_clamps_capture_and_input_to_a_live_display() {
        let (events, mut messages) = Events::channel();
        let ui = SessionUi::new(7, "example".into(), events);
        let first = DisplayInfo { width: 1920, height: 1080, ..Default::default() };
        let second = DisplayInfo { x: 1920, width: 1200, height: 800, ..Default::default() };
        ui.set_displays(&vec![first.clone(), second]);
        ui.set_current_display(1);
        assert_eq!(ui.mouse_position(0.0, 0.0), Ok((1920, 0)));
        assert_eq!(ui.sync_displays(&vec![first]), Some(0));
        assert_eq!(ui.mouse_position(0.0, 0.0), Ok((0, 0)));
        assert!(ui.check_display(1).is_err());
        ui.on_connected(ConnType::DEFAULT_CONN);
        ui.set_display(-1280, 20, 1280, 720, false, 1.0);
        assert_eq!(ui.mouse_position(1.0, 1.0), Ok((-1, 739)));
        let last = std::iter::from_fn(|| messages.try_recv().ok()).last().unwrap();
        assert_eq!(last["active_index"], 0);
        assert_eq!(last["displays"][0]["width"], 1280);
        assert_eq!(last["displays"][0]["height"], 720);
        assert_eq!(ui.sync_displays(&vec![]), None);
        assert!(ui.mouse_position(0.0, 0.0).is_err());
    }

    #[test]
    fn cursor_visibility_follows_transparent_shape_and_cached_ids() {
        let (events, mut messages) = Events::channel();
        let ui = SessionUi::new(7, "example".into(), events);
        let hidden = CursorData { id: 42, width: 1, height: 1, colors: vec![0; 4].into(), ..Default::default() };
        ui.set_cursor_data(hidden);
        ui.set_cursor_id("43".into());
        ui.set_cursor_id("42".into());
        let all: Vec<_> = std::iter::from_fn(|| messages.try_recv().ok()).collect();
        let visibility: Vec<_> = all.iter().filter(|event| event["type"] == "cursor_visibility").cloned().collect();
        assert_eq!(visibility, [false, true, false].map(|visible| json!({
            "type": "cursor_visibility", "session_handle": 7, "visible": visible,
        })));
        let cursor: Vec<_> = all.iter().filter(|event| event["type"] == "cursor").map(|event| event["visible"].clone()).collect();
        assert_eq!(cursor, [json!(false), json!(true), json!(false)]);
    }

    #[test]
    fn cursor_shapes_are_emitted_when_new_changed_or_reconnected() {
        let (events, mut messages) = Events::channel();
        let ui = SessionUi::new(7, "example.test".into(), events);
        let shape = CursorData {
            id: 42,
            width: 1,
            height: 1,
            colors: vec![1; 4].into(),
            ..Default::default()
        };
        let other = CursorData {
            id: 43,
            ..shape.clone()
        };
        let changed = CursorData {
            colors: vec![2; 4].into(),
            ..shape.clone()
        };
        ui.set_cursor_data(shape.clone());
        ui.set_cursor_data(shape.clone());
        ui.set_cursor_data(other);
        ui.set_cursor_data(shape);
        ui.set_cursor_data(changed.clone());

        let events: Vec<_> = std::iter::from_fn(|| messages.try_recv().ok()).collect();
        let shapes: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "cursor_shape")
            .map(|event| {
                (
                    event["cursor_id"].as_u64().unwrap(),
                    event["colors_base64"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(shapes, [(42, "AQEBAQ=="), (43, "AQEBAQ=="), (42, "AgICAg==")]);
        let mut selected: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "cursor")
            .map(|event| event["shape"].as_str().unwrap())
            .collect();
        selected.dedup();
        assert_eq!(selected, ["42", "43", "42"]);

        assert!(ui.reconnecting(1, "Timeout"));
        ui.on_connected(ConnType::DEFAULT_CONN);
        ui.set_cursor_data(changed);
        let shape = std::iter::from_fn(|| messages.try_recv().ok())
            .find(|event| event["type"] == "cursor_shape")
            .unwrap();
        assert_eq!(shape["cursor_id"], 42);
    }

    #[test]
    fn auth_prompts_stop_automatic_reconnect_without_emitting_error() {
        let (events, mut messages) = Events::channel();
        let ui = SessionUi::new(7, "example".into(), events);
        ui.on_connected(ConnType::DEFAULT_CONN);
        ui.msgbox("restarting", "Remote restarting", "", "", false);
        assert_eq!(ui.take_reconnect_reason().as_deref(), Some("Remote restarting"));
        assert!(ui.reconnecting(1, "Remote restarting"));
        ui.msgbox("re-input-password", "Password required", "", "", true);
        assert!(!ui.transport_lost("Timeout"));
        assert!(!ui.reconnecting(2, "Timeout"));
        ui.msgbox("input-2fa", "2FA", "", "", false);
        let states: Vec<_> = std::iter::from_fn(|| messages.try_recv().ok())
            .filter(|event| event["type"] == "session_state").collect();
        assert_eq!(states[1], json!({
            "type": "session_state", "session_handle": 7, "state": "reconnecting",
            "attempt": 1, "max_attempts": 5, "reason": "Remote restarting",
        }));
        assert_eq!(states[2]["state"], "auth_required");
        assert_eq!(states[3]["state"], "two_factor_required");
        assert_eq!(states.len(), 4);
    }
}
