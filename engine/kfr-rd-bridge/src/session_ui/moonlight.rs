use kfr_moonlight::VideoFrame;

use super::{DisplayInfo, InvokeUiSession, SessionUi, json};

impl SessionUi {
    #[cfg(not(windows))]
    pub(crate) fn moonlight_presenter(
        &self,
        _: u64,
    ) -> impl Fn(VideoFrame) -> Result<bool, ()> + Send + Sync + use<> {
        let ui = self.clone();
        move |frame| {
            if ui.moonlight_frame(&frame) {
                Ok(true)
            } else {
                Err(())
            }
        }
    }

    #[cfg(windows)]
    pub(crate) fn moonlight_presenter(
        &self,
        session_id: u64,
    ) -> impl Fn(VideoFrame) -> Result<bool, ()> + Send + Sync + use<> {
        use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, video_frame};
        use scrap::{
            CodecFormat,
            codec::{
                Decoder,
                egress::{FrameContext, Target, hook_for},
            },
        };
        use std::sync::Mutex;

        let decoder = Mutex::new(None::<Decoder>);
        let hook = hook_for(session_id);
        move |frame| {
            let hook = hook.as_ref().ok_or(())?;
            let Target::D3d11 { adapter_luid } = hook.target() else {
                return Err(());
            };
            let (kind, _) = codec(frame.codec).ok_or(())?;
            let format = if kind == 0 {
                CodecFormat::H264
            } else {
                CodecFormat::H265
            };
            let frames = EncodedVideoFrames {
                frames: vec![EncodedVideoFrame {
                    data: frame.annex_b.into(),
                    key: frame.keyframe,
                    pts: (frame.pts_us / 1000) as i64,
                    ..Default::default()
                }],
                ..Default::default()
            };
            let encoded = if kind == 0 {
                video_frame::Union::H264s(frames)
            } else {
                video_frame::Union::H265s(frames)
            };
            let mut decoder = decoder.lock().map_err(|_| ())?;
            let decoder =
                decoder.get_or_insert_with(|| Decoder::new_for_d3d11(format, adapter_luid as i64));
            // Moonlight 和 RustDesk 共用 Windows 解码器及 D3D11 共享纹理回调。
            match decoder.handle_d3d11_egress(
                &encoded,
                &mut Default::default(),
                hook,
                FrameContext {
                    session_id,
                    display: 0,
                },
            ) {
                Ok(Some((false, _))) => Ok(false),
                Ok(Some((true, true))) => Ok(true),
                _ => Err(()),
            }
        }
    }

    pub(crate) fn moonlight_started(
        &self,
        route: &'static str,
        size: (i16, i16),
        fps: i32,
        bitrate: i32,
        virtual_display: bool,
    ) {
        {
            let mut telemetry = self.telemetry.write().unwrap();
            telemetry.moonlight = true;
            telemetry.route = route;
            telemetry.target_bitrate_mbps = f64::from(bitrate) / 1000.0;
        }
        self.sync_displays(&vec![DisplayInfo {
            width: i32::from(size.0),
            height: i32::from(size.1),
            refresh_rate_hz: fps as _,
            is_virtual: virtual_display,
            ..Default::default()
        }]);
        self.events.emit(json!({"type":"route_changed", "session_handle":self.handle, "route_tag":route, "engine":"apollo_moonlight"}));
        self.emit_quality(self.stats());
    }

    #[cfg(not(windows))]
    fn moonlight_frame(&self, frame: &VideoFrame) -> bool {
        let Some((kind, _)) = codec(frame.codec) else {
            return false;
        };
        let callback = self.video.read().unwrap();
        let Some((callback, user_data)) = *callback else {
            return false;
        };
        // 与 RustDesk 的 Annex B 回调使用相同的 kind 和微秒时间戳。
        unsafe {
            callback(
                self.handle,
                kind,
                frame.annex_b.as_ptr(),
                frame.annex_b.len(),
                frame.width,
                frame.height,
                frame.pts_us,
                0,
                user_data as *mut _,
            );
        }
        true
    }

    pub(crate) fn moonlight_quality(&self, fps: f64, kbps: f64, format: i32, rtt: Option<u32>) {
        let quality = {
            let mut telemetry = self.telemetry.write().unwrap();
            telemetry.fps = fps.round() as i32;
            telemetry.bitrate_kbps = kbps;
            if let Some((_, name)) = codec(format) {
                name.clone_into(&mut telemetry.codec);
            }
            if let Some(rtt) = rtt {
                telemetry.rtt_ms = rtt as i32;
            }
            telemetry.json()
        };
        self.emit_quality(quality);
    }

    pub(crate) fn moonlight_rumble(&self, controller: u16, low: u16, high: u16) {
        if !self.ended() {
            self.events.emit(
                json!({"type":"gamepad_rumble", "session_handle":self.handle,
                "controller_number":controller, "low_freq_motor":low, "high_freq_motor":high}),
            );
        }
    }
}

fn codec(format: i32) -> Option<(i32, &'static str)> {
    match format {
        kfr_moonlight::H264 | kfr_moonlight::H264_444 => Some((0, "H264")),
        kfr_moonlight::H265
        | kfr_moonlight::H265_MAIN10
        | kfr_moonlight::H265_444
        | kfr_moonlight::H265_MAIN10_444 => Some((1, "H265")),
        _ => None,
    }
}
