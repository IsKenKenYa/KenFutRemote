use super::*;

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
            self.note_peer_activity();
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
        let reason = {
            let mut data = self.telemetry.write().unwrap();
            data.route = route;
            data.control_routes.relay = !direct;
            data.routes = data.control_routes;
            data.engine_fallback_reason
        };
        self.events.emit(
            json!({"type": "route_changed", "session_handle": self.handle, "route_tag": route,
                "engine": "rustdesk", "engine_fallback_reason": reason}),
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
            let quality = data.json(
                self.last_frame_age_ms(),
                self.last_peer_activity_age_ms(),
                self.measured_rx_fps(),
                self.measured_decode_fps(),
            );
            drop(data);
            self.emit_quality(quality);
        }
        Some(profile)
    }

    fn kfr_video_stats(&self, stats: MediaStats, frame_received: bool) {
        if frame_received {
            self.note_rx_frame();
        }
        self.telemetry.write().unwrap().udp_stats = stats;
    }

    fn kfr_tcp_video_frame(&self) {
        self.note_rx_frame();
        let mut data = self.telemetry.write().unwrap();
        data.tcp_video_frames_received += 1;
    }

    fn update_quality_status(&self, quality: QualityStatus) {
        let speed_kb = quality
            .speed
            .as_deref()
            .and_then(|speed| speed.strip_suffix("kB/s"))
            .and_then(|speed| speed.parse::<f64>().ok());
        // 仅在收到真实 RTT 往返、非零帧率或非零速率时刷新远端活性，避免本地 0 kB/s 定时统计掩盖失联。
        if quality.delay.is_some()
            || quality.fps.values().any(|&fps| fps > 0)
            || speed_kb.is_some_and(|kb| kb > 0.0)
        {
            self.note_peer_activity();
        }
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
        if let Some(speed) = speed_kb {
            data.bitrate_kbps = speed * 8.192;
        }
        let quality = data.json(
            self.last_frame_age_ms(),
            self.last_peer_activity_age_ms(),
            self.measured_rx_fps(),
            self.measured_decode_fps(),
        );
        drop(data);
        self.emit_quality(quality);
    }

    fn set_cursor_data(&self, data: CursorData) {
        self.note_peer_activity();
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

    fn image_clipboard_received(&self, png: &[u8]) {
        if png.is_empty() {
            return;
        }
        self.events.emit(json!({
            "type": "clipboard_image",
            "session_handle": self.handle,
            "png_base64": STANDARD.encode(png),
        }));
    }

    fn transfer_progress(&self, id: i32, finished: u64, total: u64) {
        self.rustdesk_transfer_progress(id, finished, total);
    }
    fn job_done(&self, id: i32, file_num: i32) {
        self.rustdesk_job_done(id, file_num);
    }
    fn job_error(&self, id: i32, error: String, file_num: i32) {
        self.rustdesk_job_error(id, error, file_num);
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
        self.rustdesk_update_folder_files(id, files, path, is_local, only_count);
    }
    fn override_file_confirm(
        &self,
        id: i32,
        file_num: i32,
        path: String,
        is_upload: bool,
        is_identical: bool,
    ) {
        self.rustdesk_override_file_confirm(id, file_num, path, is_upload, is_identical);
    }
    fn job_progress(&self, id: i32, file_num: i32, speed: f64, finished: f64) {
        self.rustdesk_job_progress(id, file_num, speed, finished);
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
    fn update_privacy_mode(&self) {
        self.events.emit(json!({
            "type": "privacy_mode",
            "session_handle": self.handle,
        }));
    }
    fn set_permission(&self, name: &str, enabled: bool) {
        self.events.emit(json!({
            "type": "permission_changed",
            "session_handle": self.handle,
            "name": name,
            "enabled": enabled,
        }));
    }
    fn close_success(&self) {}
    fn set_fingerprint(&self, _: String) {}
    fn clear_all_jobs(&self) {
        self.transfers.lock().unwrap().clear();
    }
    fn new_message(&self, _: String) {}
    fn update_transfer_list(&self) {}
    fn load_last_job(&self, _: i32, _: &str, _: bool) {}
    fn confirm_delete_files(&self, _: i32, _: i32, _: String) {}
    fn update_block_input_state(&self, on: bool) {
        self.events.emit(json!({
            "type": "block_input_state",
            "session_handle": self.handle,
            "enabled": on,
        }));
    }
    fn adapt_size(&self) {
        self.events.emit(json!({
            "type": "adapt_size",
            "session_handle": self.handle,
        }));
    }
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
