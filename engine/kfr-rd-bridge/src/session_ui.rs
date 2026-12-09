use std::sync::{
    Arc, RwLock,
    atomic::{AtomicI32, AtomicU8, Ordering},
};

use base::message_proto::{
    CursorData, CursorPosition, DisplayInfo, FileEntry, PeerInfo, SwitchDisplay, TerminalResponse,
    WindowsSession,
};
use hbb_common::rendezvous_proto::ConnType;
use librustdesk::{InvokeUiSession, QualityStatus, VideoEgressCodec, VideoEgressFrame};
use serde_json::{Value, json};

use crate::{
    config::{Callback, Events},
    ffi::{INVALID, UNAVAILABLE, VideoCallback},
};

const CONNECTING: u8 = 0;
const CONNECTED: u8 = 1;
const ENDED: u8 = 2;

#[derive(Clone, Default)]
pub(crate) struct SessionUi {
    handle: u64,
    events: Events,
    phase: Arc<AtomicU8>,
    video: Arc<Callback<VideoCallback>>,
    telemetry: Arc<RwLock<Telemetry>>,
    jobs: Arc<AtomicI32>,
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
}

impl SessionUi {
    pub(crate) fn new(handle: u64, events: Events) -> Self {
        Self {
            handle,
            events,
            ..Self::default()
        }
    }

    pub(crate) fn state(&self, state: &str) {
        self.events
            .emit(json!({"type": "session_state", "session_handle": self.handle, "state": state}));
    }

    pub(crate) fn connected(&self) -> bool {
        self.phase.load(Ordering::Acquire) == CONNECTED
    }

    pub(crate) fn ended(&self) -> bool {
        self.phase.load(Ordering::Acquire) == ENDED
    }

    pub(crate) fn begin_stop(&self) -> bool {
        self.phase.swap(ENDED, Ordering::AcqRel) == CONNECTING
    }

    pub(crate) fn finished(&self) {
        self.begin_stop();
        self.state("closed");
    }

    pub(crate) fn stats(&self) -> Value {
        let data = self.telemetry.read().unwrap();
        let (width, height) = data
            .displays
            .get(data.active)
            .map(dimensions)
            .unwrap_or_default();
        json!({
            "fps": data.fps, "rtt_ms": data.rtt_ms, "route_tag": data.route, "codec": data.codec,
            "width": width, "height": height, "bitrate_kbps": data.bitrate_kbps,
        })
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

    pub(crate) fn set_video(&self, callback: Option<VideoCallback>, data: usize) {
        *self.video.write().unwrap() = callback.map(|callback| (callback, data));
    }

    pub(crate) fn clear_video(&self) {
        self.set_video(None, 0);
    }

    pub(crate) fn video_frame(&self, display: usize, frame: VideoEgressFrame<'_>) -> bool {
        let callback = self.video.read().unwrap();
        let Some((callback, user_data)) = *callback else {
            return false;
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
                        return false;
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
                if display != self.telemetry.read().unwrap().active {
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
                // RustDesk DisplayInfo 未提供刷新率。
                json!({"index": index, "name": name, "width": width, "height": height,
                "refresh_hz": 0, "is_primary": display.x == 0 && display.y == 0})
            })
            .collect();
        self.events.emit(json!({
            "type": "displays", "session_handle": self.handle,
            "active_index": data.active, "displays": displays
        }));
    }

    fn progress(&self, percent: u64) {
        self.events.emit(
            json!({"type": "file_progress", "session_handle": self.handle, "percent": percent}),
        );
    }
}

impl InvokeUiSession for SessionUi {
    fn set_peer_info(&self, peer_info: &PeerInfo) {
        {
            let mut data = self.telemetry.write().unwrap();
            data.active = usize::try_from(peer_info.current_display).unwrap_or_default();
            data.displays.clone_from(&peer_info.displays);
        }
        self.emit_displays();
        self.events.emit(json!({"type": "peers_changed"}));
    }

    fn set_displays(&self, displays: &Vec<DisplayInfo>) {
        self.telemetry
            .write()
            .unwrap()
            .displays
            .clone_from(displays);
        self.emit_displays();
    }

    fn set_current_display(&self, index: i32) {
        if let Ok(index) = usize::try_from(index) {
            self.telemetry.write().unwrap().active = index;
            self.emit_displays();
        }
    }

    fn switch_display(&self, display: &SwitchDisplay) {
        if let Ok(index) = usize::try_from(display.display) {
            let mut data = self.telemetry.write().unwrap();
            if let Some(current) = data.displays.get_mut(index) {
                current.x = display.x;
                current.y = display.y;
                current.width = display.width;
                current.height = display.height;
                data.active = index;
                drop(data);
                self.emit_displays();
            }
        }
    }

    fn on_connected(&self, _: ConnType) {
        if self
            .phase
            .compare_exchange(CONNECTING, CONNECTED, Ordering::AcqRel, Ordering::Acquire)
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
        self.telemetry.write().unwrap().route = route;
        self.events.emit(
            json!({"type": "route_changed", "session_handle": self.handle, "route_tag": route}),
        );
    }

    fn update_quality_status(&self, quality: QualityStatus) {
        let mut data = self.telemetry.write().unwrap();
        if let Some(fps) = quality.fps.get(&data.active) {
            data.fps = (*fps).max(0);
        }
        if let Some(delay) = quality.delay {
            data.rtt_ms = delay.max(0);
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
    }

    fn set_cursor_data(&self, data: CursorData) {
        self.set_cursor_id(data.id.to_string());
    }

    fn set_cursor_id(&self, shape: String) {
        self.events
            .emit(json!({"type": "cursor", "session_handle": self.handle, "shape": shape}));
    }

    fn text_clipboard_received(&self, text: &str) {
        self.events
            .emit(json!({"type": "clipboard", "session_handle": self.handle, "text": text}));
    }

    fn transfer_progress(&self, _: i32, finished: u64, total: u64) {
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

    fn job_done(&self, _: i32, _: i32) {
        self.progress(100);
    }

    fn job_error(&self, _: i32, _: String, _: i32) {
        self.events.emit(
            json!({"type": "file_progress", "session_handle": self.handle, "state": "error"}),
        );
    }

    fn msgbox(&self, kind: &str, _: &str, _: &str, _: &str, _: bool) {
        if matches!(
            kind,
            "error" | "password" | "re-input-password" | "input-password"
        ) {
            self.state("error");
        }
    }

    // ABI 1 没有这些 RustDesk 界面操作的入口。
    fn set_cursor_position(&self, _: CursorPosition) {}
    fn set_display(&self, _: i32, _: i32, _: i32, _: i32, _: bool, _: f64) {}
    fn set_platform_additions(&self, _: &str) {}
    fn update_privacy_mode(&self) {}
    fn set_permission(&self, _: &str, _: bool) {}
    fn close_success(&self) {}
    fn set_fingerprint(&self, _: String) {}
    fn clear_all_jobs(&self) {}
    fn new_message(&self, _: String) {}
    fn update_transfer_list(&self) {}
    fn load_last_job(&self, _: i32, _: &str, _: bool) {}
    fn update_folder_files(&self, _: i32, _: &Vec<FileEntry>, _: String, _: bool, _: bool) {}
    fn confirm_delete_files(&self, _: i32, _: i32, _: String) {}
    fn override_file_confirm(&self, _: i32, _: i32, _: String, _: bool, _: bool) {}
    fn update_block_input_state(&self, _: bool) {}
    fn job_progress(&self, _: i32, _: i32, _: f64, _: f64) {}
    fn adapt_size(&self) {}
    fn on_rgba(&self, _display: usize, _rgb: &mut scrap::ImageRgb) {
        #[cfg(target_os = "macos")]
        crate::ffi::boundary((), || {
            let callback = self.video.read().unwrap();
            if let Some((callback, context)) = *callback {
                if _display == self.telemetry.read().unwrap().active {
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
    fn handle_terminal_response(&self, _: TerminalResponse) {}
}

fn dimensions(display: &DisplayInfo) -> (u32, u32) {
    (display.width.max(0) as u32, display.height.max(0) as u32)
}
