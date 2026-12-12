use base::message_proto::{kfr_video_transport::Phase, *};
use hbb_common::{ResultType, log};

use crate::{
    kfr_video::{self, MediaEvent},
    server::sunshine_bitrate::StreamBitrate,
};

use super::{Connection, video_service};

impl Connection {
    pub(super) async fn send_video_service_message(&mut self, message: &Message) -> ResultType<()> {
        if self
            .kfr_video
            .send_service_message(message, &mut self.stream)
            .await?
        {
            self.reset_kfr_video_profile();
        }
        Ok(())
    }

    pub(super) async fn handle_kfr_video_control(
        &mut self,
        control: KfrVideoTransport,
    ) -> ResultType<()> {
        if !self.is_authed_remote_conn() || !self.stream.is_secured() {
            return Ok(());
        }
        match control.phase.enum_value() {
            Ok(Phase::OFFER) if self.kfr_video.media.is_none() => {
                if let Some(media) = kfr_video::open(&control, &self.lr.my_id, false) {
                    self.kfr_video.install(control.session_id, media);
                } else {
                    self.send_kfr_video_phase(Phase::STOP, &control.session_id)
                        .await?;
                }
            }
            Ok(Phase::START)
                if self.kfr_video.session_id == control.session_id
                    && self.kfr_video.media.is_some()
                    && !self.kfr_video.started =>
            {
                self.kfr_video.start();
                self.activate_kfr_video().await?;
            }
            Ok(Phase::STOP) if self.kfr_video.session_id == control.session_id => {
                self.stop_kfr_video(false).await?;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) async fn handle_kfr_video_event(&mut self, event: MediaEvent) -> ResultType<()> {
        match event {
            MediaEvent::Listening => {
                let response = kfr_video::response(Phase::ACCEPT, &self.kfr_video.session_id);
                self.stream.send(&kfr_video::control(response)).await
            }
            MediaEvent::Ready(route) => {
                let was_active = self.kfr_video.active_route().is_some();
                self.kfr_video.ready(route);
                if was_active {
                    self.apply_kfr_video_profile();
                    return Ok(());
                }
                self.activate_kfr_video().await
            }
            MediaEvent::Closed => self.stop_kfr_video(true).await,
            _ => Ok(()),
        }
    }

    async fn send_kfr_video_phase(&mut self, phase: Phase, session_id: &str) -> ResultType<()> {
        self.stream
            .send(&kfr_video::control(kfr_video::response(phase, session_id)))
            .await
    }

    async fn stop_kfr_video(&mut self, notify: bool) -> ResultType<()> {
        let active = self.kfr_video.active_route().is_some();
        let session_id = self.kfr_video.stop();
        if active {
            self.reset_kfr_video_profile();
        }
        if notify && !session_id.is_empty() {
            self.send_kfr_video_phase(Phase::STOP, &session_id).await?;
        }
        Ok(())
    }

    fn reset_kfr_video_profile(&mut self) {
        if let Some(profile) = self.kfr_video.profile.as_mut() {
            profile.lan_direct = false;
            profile.usb_wired = false;
        }
        self.apply_kfr_video_profile();
        self.refresh_video_display(None);
    }

    async fn activate_kfr_video(&mut self) -> ResultType<()> {
        if self.kfr_video.active_route().is_some() {
            // 控制端收到确认后才取 UDP 帧，保证先处理此前走可靠连接的视频。
            let ready = kfr_video::response(Phase::START, &self.kfr_video.session_id);
            self.stream.send(&kfr_video::control(ready)).await?;
            self.apply_kfr_video_profile();
            self.refresh_video_display(None);
        }
        Ok(())
    }

    pub(super) fn apply_kfr_video_profile(&self) {
        let Some(profile) = &self.kfr_video.profile else {
            return;
        };
        let Some(bitrate) = StreamBitrate::new(profile.bitrate_mbps, profile.chroma_444) else {
            log::trace!("Invalid stream bitrate option");
            return;
        };
        let (lan, usb) = self.kfr_video.active_route().map_or(
            (
                !self.relayed && profile.lan_direct,
                !self.relayed && profile.usb_wired,
            ),
            |route| (route.tier == "lan_direct", route.tier == "usb_wired"),
        );
        video_service::VIDEO_QOS.lock().unwrap().set_stream_bitrate(
            self.inner.id,
            bitrate,
            lan,
            usb,
        );
    }
}
