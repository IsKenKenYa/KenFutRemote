use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicI32, AtomicU8, AtomicUsize, Ordering},
    },
};

use base::message_proto::{
    CursorData, CursorPosition, DisplayInfo, FileEntry, FileType, PeerInfo, SwitchDisplay,
    TerminalResponse, WindowsSession, terminal_response,
};
use hbb_common::{
    base64::{Engine, engine::general_purpose::STANDARD},
    compress::decompress,
    rendezvous_proto::ConnType,
};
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
    peer_id: String,
    events: Events,
    phase: Arc<AtomicU8>,
    active_display: Arc<AtomicUsize>,
    video: Arc<Callback<VideoCallback>>,
    telemetry: Arc<RwLock<Telemetry>>,
    jobs: Arc<AtomicI32>,
    transfers: Arc<Mutex<HashMap<i32, FileProgress>>>,
    last_error: Arc<Mutex<Option<(String, String)>>>,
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
    windows_peer: bool,
}

#[derive(Clone, Copy, Default)]
struct FileProgress {
    file_num: i32,
    speed: f64,
    finished: u64,
    total: u64,
}

impl SessionUi {
    pub(crate) fn new(handle: u64, peer_id: String, events: Events) -> Self {
        Self {
            handle,
            peer_id,
            events,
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
        self.phase.swap(ENDED, Ordering::AcqRel) == CONNECTING
    }

    pub(crate) fn finished(&self) {
        self.begin_stop();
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
            data.active = usize::try_from(peer_info.current_display).unwrap_or_default();
            self.active_display.store(data.active, Ordering::Relaxed);
            data.displays.clone_from(&peer_info.displays);
            data.windows_peer = peer_info.platform == "Windows";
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
            self.active_display.store(index, Ordering::Relaxed);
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
                self.active_display.store(index, Ordering::Relaxed);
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
        crate::diagnostics::record_event(
            hbb_common::log::Level::Info,
            "kfr_rd_bridge::session",
            format!(
                "route_changed handle={} peer={} route={route} direct={direct} stream_type={stream_type}",
                self.handle, self.peer_id
            ),
        );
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
        self.events.emit(json!({
            "type": "cursor_shape", "session_handle": self.handle, "cursor_id": data.id,
            "hotx": data.hotx, "hoty": data.hoty, "width": data.width, "height": data.height,
            "colors_base64": STANDARD.encode(&data.colors),
        }));
    }

    fn set_cursor_id(&self, shape: String) {
        self.events
            .emit(json!({"type": "cursor", "session_handle": self.handle, "shape": shape}));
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
            "input-2fa" => self.events.emit(json!({
                "type": "session_2fa_required", "handle": self.handle, "title": title, "text": text,
            })),
            "password"
            | "re-input-password"
            | "input-password"
            | "terminal-admin-login-password" => {
                self.events.emit(json!({
                    "type": "session_password_required", "handle": self.handle, "title": title,
                    "text": text, "is_retry": retry || kind == "re-input-password",
                }));
            }
            _ => {}
        }
        if kind == "error" {
            if let Ok(mut guard) = self.last_error.lock() {
                *guard = Some((title.to_owned(), text.to_owned()));
            }
            self.emit_error_state("error", title, text);
        } else if kind.starts_with("insecure-connection") {
            let detail = "服务端公钥不匹配或无法建立端到端加密，请在「设置 → 网络」重新点击「同步配置」后重试。";
            if let Ok(mut guard) = self.last_error.lock() {
                *guard = Some(("服务端公钥校验失败".to_owned(), detail.to_owned()));
            }
            self.emit_error_state("error", "服务端公钥校验失败", detail);
        } else if matches!(kind, "password" | "re-input-password" | "input-password") {
            self.state("error");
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
            self.telemetry.read().unwrap().windows_peer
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
    fn set_display(&self, _: i32, _: i32, _: i32, _: i32, _: bool, _: f64) {}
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
