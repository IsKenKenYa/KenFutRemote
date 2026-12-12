use std::sync::atomic::Ordering;

use base::message_proto::{kfr_video_transport::Phase, *};
use hbb_common::{ResultType, Stream};
use scrap::CodecFormat;

use crate::{
    client::MediaData,
    kfr_video::{self, MediaEvent, MediaRoute, VideoMedia},
    ui_session_interface::InvokeUiSession,
};

use super::Remote;

#[derive(Default)]
pub(super) struct ControllerVideo {
    pub peer_id: String,
    pub media: Option<Box<dyn VideoMedia>>,
    offer: Option<KfrVideoTransport>,
    awaiting_start: bool,
    active: bool,
}

impl ControllerVideo {
    pub fn has_route(&self) -> bool {
        self.active || self.awaiting_start
    }

    pub fn can_poll_media(&self) -> bool {
        !self.awaiting_start
    }
}

pub(super) fn is_display_change(message: &Message) -> bool {
    matches!(
        message.union.as_ref(),
        Some(message::Union::Misc(misc)) if misc.has_switch_display() || misc.has_capture_displays()
    )
}

impl<T: InvokeUiSession> Remote<T> {
    pub(super) async fn offer_kfr_video(&mut self, peer: &mut Stream) -> ResultType<()> {
        if !self.is_connected
            || !self.handler.is_default()
            || !peer.is_secured()
            || self.kfr_video.peer_id.is_empty()
            || self.kfr_video.offer.is_some()
        {
            return Ok(());
        }
        let Some(offer) = self
            .handler
            .ui_handler
            .kfr_video_mode()
            .and_then(kfr_video::offer)
        else {
            return Ok(());
        };
        peer.send(&kfr_video::control(offer.clone())).await?;
        self.kfr_video.offer = Some(offer);
        Ok(())
    }

    pub(super) async fn reconfigure_kfr_video(&mut self, peer: &mut Stream) -> ResultType<()> {
        let had_route = self.kfr_video.has_route();
        self.stop_kfr_video(peer, true).await?;
        if self.is_connected && !had_route {
            self.update_kfr_video_profile(peer, None).await?;
        }
        self.offer_kfr_video(peer).await
    }

    pub(super) async fn switch_kfr_video_display(
        &mut self,
        peer: &mut Stream,
        message: &Message,
    ) -> ResultType<()> {
        self.stop_kfr_video(peer, true).await?;
        peer.send(message).await?;
        self.offer_kfr_video(peer).await
    }

    pub(super) async fn handle_kfr_video_control(
        &mut self,
        control: KfrVideoTransport,
        peer: &mut Stream,
    ) -> ResultType<()> {
        let Some(offer) = self
            .kfr_video
            .offer
            .as_mut()
            .filter(|offer| offer.session_id == control.session_id)
        else {
            return Ok(());
        };
        match control.phase.enum_value() {
            Ok(Phase::ACCEPT) if self.kfr_video.media.is_none() => {
                self.kfr_video.media = kfr_video::open(offer, &self.kfr_video.peer_id, true);
                offer.seed.clear();
                if self.kfr_video.media.is_none() {
                    self.stop_kfr_video(peer, true).await?;
                }
            }
            Ok(Phase::START) if self.kfr_video.awaiting_start => {
                self.kfr_video.awaiting_start = false;
                self.kfr_video.active = true;
            }
            Ok(Phase::STOP) => self.stop_kfr_video(peer, false).await?,
            _ => {}
        }
        Ok(())
    }

    pub(super) async fn handle_kfr_video_event(
        &mut self,
        event: MediaEvent,
        peer: &mut Stream,
    ) -> ResultType<()> {
        match event {
            MediaEvent::Ready(route) => {
                if self.kfr_video.active {
                    self.update_kfr_video_profile(peer, Some(route)).await?;
                    return peer.send(&kfr_video::refresh()).await;
                }
                let Some(offer) = &self.kfr_video.offer else {
                    return Ok(());
                };
                let start = kfr_video::response(Phase::START, &offer.session_id);
                self.update_kfr_video_profile(peer, Some(route)).await?;
                peer.send(&kfr_video::control(start)).await?;
                self.kfr_video.awaiting_start = true;
            }
            MediaEvent::Refresh(stats) if self.kfr_video.active => {
                self.handler.ui_handler.kfr_video_stats(stats, false);
                peer.send(&kfr_video::refresh()).await?;
            }
            MediaEvent::Frame(frame, stats, bytes) if self.kfr_video.active => {
                self.handler.ui_handler.kfr_video_stats(stats, true);
                self.data_count.fetch_add(bytes, Ordering::Relaxed);
                self.handle_video_frame(frame, peer).await;
            }
            MediaEvent::Closed => self.stop_kfr_video(peer, true).await?,
            _ => {}
        }
        Ok(())
    }

    async fn stop_kfr_video(&mut self, peer: &mut Stream, notify: bool) -> ResultType<()> {
        self.kfr_video.media = None;
        let awaiting_start = std::mem::take(&mut self.kfr_video.awaiting_start);
        if let Some(offer) = self.kfr_video.offer.take() {
            if notify {
                let stop = kfr_video::response(Phase::STOP, &offer.session_id);
                peer.send(&kfr_video::control(stop)).await?;
            }
        }
        if std::mem::take(&mut self.kfr_video.active) || awaiting_start {
            self.update_kfr_video_profile(peer, None).await?;
        }
        Ok(())
    }

    async fn update_kfr_video_profile(
        &mut self,
        peer: &mut Stream,
        route: Option<MediaRoute>,
    ) -> ResultType<()> {
        if let Some(profile) = self.handler.ui_handler.kfr_video_route(route) {
            let message = self
                .handler
                .lc
                .write()
                .unwrap()
                .update_kfr_stream_bitrate(profile);
            peer.send(&message).await?;
        }
        Ok(())
    }

    pub(super) async fn handle_video_frame(&mut self, vf: VideoFrame, peer: &mut Stream) {
        if !self.first_frame {
            self.first_frame = true;
            self.handler.close_success();
            self.handler.adapt_size();
            self.send_toggle_virtual_display_msg(peer).await;
            self.send_toggle_privacy_mode_msg(peer).await;
        }
        self.video_format = CodecFormat::from(&vf);

        let display = vf.display as usize;
        if !self.video_threads.contains_key(&display) {
            self.new_video_thread(display);
        }
        let Some(thread) = self.video_threads.get_mut(&display) else {
            return;
        };
        #[cfg(feature = "kfr-high-fps")]
        {
            let keyframe = Self::contains_key_frame(&vf);
            let (wake, refresh) = crate::client::queue_video_frame(
                &thread.video_queue,
                &thread.discard_queue,
                vf,
                keyframe,
            );
            if wake {
                thread.video_sender.send(MediaData::VideoQueue).ok();
            }
            if refresh {
                self.handler.refresh_video(display as _);
            }
        }
        #[cfg(not(feature = "kfr-high-fps"))]
        if Self::contains_key_frame(&vf) {
            thread
                .video_sender
                .send(MediaData::VideoFrame(Box::new(vf)))
                .ok();
        } else {
            let video_queue = thread.video_queue.read().unwrap();
            if video_queue.force_push(vf).is_some() {
                drop(video_queue);
                self.handler.refresh_video(display as _);
            } else {
                thread.video_sender.send(MediaData::VideoQueue).ok();
            }
        }
    }
}
