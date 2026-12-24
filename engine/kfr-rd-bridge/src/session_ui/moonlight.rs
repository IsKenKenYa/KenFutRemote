#[cfg(windows)]
use std::sync::Mutex;

#[cfg(windows)]
use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, video_frame};
use kfr_moonlight::VideoFrame;
use scrap::CodecFormat;
#[cfg(windows)]
use scrap::codec::{
    Decoder,
    egress::{FrameContext, Target, hook_for},
};

#[cfg(windows)]
use super::moonlight_av1::Av1Decoder;
use super::{DisplayInfo, InvokeUiSession, SessionUi, json};

#[cfg(windows)]
enum D3d11Decoder {
    H26x(Decoder),
    Av1(Av1Decoder),
}

impl SessionUi {
    #[cfg(not(windows))]
    pub(crate) fn moonlight_presenter(
        &self,
        _: u64,
    ) -> impl Fn(VideoFrame) -> Result<bool, String> + Send + Sync + use<> {
        let ui = self.clone();
        move |frame| ui.moonlight_frame(&frame)
    }

    #[cfg(windows)]
    pub(crate) fn moonlight_presenter(
        &self,
        session_id: u64,
    ) -> impl Fn(VideoFrame) -> Result<bool, String> + Send + Sync + use<> {
        let decoder = Mutex::new(None::<((CodecFormat, u64), Result<D3d11Decoder, String>)>);
        let ui = self.clone();
        move |frame| {
            let hook = hook_for(session_id).ok_or("Moonlight D3D11 视频钩子尚未注册")?;
            let Target::D3d11 { adapter_luid } = hook.target() else {
                return Err("Moonlight 需要 D3D11 视频钩子".into());
            };
            let format = video_codec(frame.codec).ok_or("Moonlight 视频格式不受支持")?;
            let key = (format, adapter_luid);
            let mut decoder = decoder.lock().unwrap();
            if decoder.as_ref().is_none_or(|(active, _)| *active != key) {
                *decoder = None;
                let next = if format == CodecFormat::AV1 {
                    Av1Decoder::new(adapter_luid).map(D3d11Decoder::Av1)
                } else {
                    Ok(D3d11Decoder::H26x(Decoder::new_for_d3d11(
                        format,
                        adapter_luid as i64,
                    )))
                };
                *decoder = Some((key, next));
            }
            let context = FrameContext {
                session_id,
                display: 0,
            };
            let (_, decoder) = decoder.as_mut().ok_or("Moonlight D3D11 解码器尚未初始化")?;
            let (produced, handled) = match decoder.as_mut().map_err(|error| error.clone())? {
                D3d11Decoder::Av1(decoder) => match decoder.decode(&frame, adapter_luid)? {
                    Some(shared) => (true, hook.d3d11(context, &shared)),
                    None => (false, false),
                },
                D3d11Decoder::H26x(decoder) => {
                    let frames = EncodedVideoFrames {
                        frames: vec![EncodedVideoFrame {
                            data: frame.annex_b.into(),
                            key: frame.keyframe,
                            pts: (frame.pts_us / 1000) as i64,
                            ..Default::default()
                        }],
                        ..Default::default()
                    };
                    let encoded = if format == CodecFormat::H264 {
                        video_frame::Union::H264s(frames)
                    } else {
                        video_frame::Union::H265s(frames)
                    };
                    decoder
                        .handle_d3d11_egress(&encoded, &mut Default::default(), &hook, context)
                        .map_err(|error| error.to_string())?
                        .ok_or_else(|| format!("D3D11 显存解码器不支持 {format:?}"))?
                }
            };
            if produced && !handled && ui.video.read().unwrap().is_some() {
                return Err("Moonlight D3D11 共享纹理无法交给播放窗口".into());
            }
            if produced && handled {
                ui.note_video_frame();
            }
            Ok(produced && handled)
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
        self.note_peer_activity();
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
    fn moonlight_frame(&self, frame: &VideoFrame) -> Result<bool, String> {
        let kind = match video_codec(frame.codec) {
            Some(CodecFormat::H264) => 0,
            Some(CodecFormat::H265) => 1,
            _ => return Err("macOS Moonlight 视频回调需要 H.264 或 HEVC".into()),
        };
        self.note_video_frame();
        let callback = self.video.read().unwrap();
        let Some((callback, user_data)) = *callback else {
            return Err("Moonlight 视频回调尚未注册".into());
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
        Ok(true)
    }

    pub(crate) fn moonlight_quality(
        &self,
        fps: f64,
        kbps: f64,
        format: i32,
        rtt: Option<u32>,
        control_silence_ms: Option<u32>,
    ) {
        // Moonlight 的 estimated_rtt_ms 读取的是 ENet 缓存值，严禁据此刷新活性；
        // 仅依据实际收到视频流量或真实 ENet 收包静默时长更新远端活跃时间戳。
        if fps > 0.0 || kbps > 0.0 {
            self.note_peer_activity();
        } else if let Some(silence) = control_silence_ms {
            self.note_peer_activity_with_age(u64::from(silence));
        }
        let quality = {
            let mut telemetry = self.telemetry.write().unwrap();
            telemetry.fps = fps.round() as i32;
            telemetry.bitrate_kbps = kbps;
            if let Some(codec) = video_codec(format) {
                telemetry.codec = format!("{codec:?}");
            }
            if let Some(rtt) = rtt {
                telemetry.rtt_ms = rtt as i32;
            }
            telemetry.json(
                self.last_frame_age_ms(),
                self.last_peer_activity_age_ms(),
                self.measured_rx_fps(),
                self.measured_decode_fps(),
            )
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

fn video_codec(format: i32) -> Option<CodecFormat> {
    match format {
        kfr_moonlight::H264 | kfr_moonlight::H264_444 => Some(CodecFormat::H264),
        kfr_moonlight::H265
        | kfr_moonlight::H265_MAIN10
        | kfr_moonlight::H265_444
        | kfr_moonlight::H265_MAIN10_444 => Some(CodecFormat::H265),
        kfr_moonlight::AV1_MAIN8
        | kfr_moonlight::AV1_MAIN10
        | kfr_moonlight::AV1_HIGH8_444
        | kfr_moonlight::AV1_HIGH10_444 => Some(CodecFormat::AV1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_negotiated_moonlight_formats_to_decoder_families() {
        use kfr_moonlight::*;

        for (formats, family) in [
            (&[H264, H264_444][..], scrap::CodecFormat::H264),
            (
                &[H265, H265_MAIN10, H265_444, H265_MAIN10_444][..],
                scrap::CodecFormat::H265,
            ),
            (
                &[AV1_MAIN8, AV1_MAIN10, AV1_HIGH8_444, AV1_HIGH10_444][..],
                CodecFormat::AV1,
            ),
        ] {
            for &format in formats {
                assert_eq!(video_codec(format), Some(family));
            }
        }
        assert_eq!(video_codec(0), None);
    }

    #[cfg(windows)]
    #[test]
    fn moonlight_uses_hooks_registered_after_the_presenter_is_created() {
        use librustdesk::{VideoEgressTarget, register_video_egress};

        let ui = SessionUi::new(17, "example.test".into(), crate::config::Events::default());
        let session_id = 91;
        let present = ui.moonlight_presenter(session_id);
        let invalid_frame = || VideoFrame {
            codec: 0,
            width: 1920,
            height: 1080,
            pts_us: 0,
            keyframe: true,
            annex_b: Vec::new(),
        };
        assert_eq!(
            present(invalid_frame()),
            Err("Moonlight D3D11 视频钩子尚未注册".into())
        );
        let _registration = register_video_egress(
            Some(session_id),
            VideoEgressTarget::D3d11 { adapter_luid: 1 },
            |_, _| unreachable!("无效格式不能交给视频钩子"),
        );
        assert_eq!(
            present(invalid_frame()),
            Err("Moonlight 视频格式不受支持".into())
        );
    }
}
