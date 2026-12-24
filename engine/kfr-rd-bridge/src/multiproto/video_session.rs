use std::{future::Future, io, pin::Pin, time::Duration};

use base::message_proto::{VideoFrame, video_frame};
use hbb_common::{
    protobuf::Message as _,
    tokio::{
        self,
        sync::mpsc,
        task::JoinHandle,
        time::{self, Instant},
    },
};
use librustdesk::kfr_video::{self, MediaEvent, MediaRequest, MediaRoute, MediaStats, VideoMedia};

use super::{
    udp_channel::{ReceiveEvent, UdpMediaChannel},
    udp_fec,
    ws_signal_client::{self, CandidateKind, SignalClient},
};

const FRAME_QUEUE: usize = 6;
const WIRE_MTU: usize = 1_200;
const CLEAN_FRAMES_PER_DECAY: u32 = 120;
const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_millis(16);
const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(500);
const MEDIA_TIMEOUT: Duration = Duration::from_secs(2);
const REFRESH_INTERVAL: Duration = Duration::from_millis(100);

pub(super) fn open(request: MediaRequest) -> Option<Box<dyn VideoMedia>> {
    let signal = ws_signal_client::process_client()?;
    Some(Box::new(VideoSession::open(signal, request)))
}

pub(super) struct VideoSession {
    events: mpsc::Receiver<MediaEvent>,
    frames: mpsc::Sender<OutgoingFrame>,
    frame_id: u64,
    awaiting_keyframe: bool,
    worker: JoinHandle<()>,
}

struct OutgoingFrame {
    id: u64,
    keyframe: bool,
    frame: VideoFrame,
    target_kbps: u32,
}

impl VideoSession {
    pub(super) fn open(signal: SignalClient, request: MediaRequest) -> Self {
        let mut incoming = signal.subscribe_incoming();
        let (events, event_rx) = mpsc::channel(FRAME_QUEUE);
        let (frames, frame_rx) = mpsc::channel(FRAME_QUEUE);
        let worker = tokio::spawn(async move {
            let result = async {
                let candidates = signal
                    .wait_for_candidates()
                    .await
                    .map_err(io::Error::other)?;
                let mut punch = if request.controller {
                    signal
                        .request_punch(&request.peer_id, &request.session_id, candidates)
                        .await
                } else {
                    publish(&events, MediaEvent::Listening).await?;
                    SignalClient::matching_punch(
                        &mut incoming,
                        &request.peer_id,
                        &request.session_id,
                    )
                    .await
                }
                .map_err(io::Error::other)?;
                if request.controller {
                    let preferred = match request.mode.as_str() {
                        "usb_wired" => Some(CandidateKind::Usb),
                        "lan_direct" => Some(CandidateKind::Lan),
                        "ipv6_direct" => Some(CandidateKind::Ipv6),
                        _ => None,
                    };
                    let candidates = &mut punch.start.candidates;
                    if let Some(kind) = preferred
                        && candidates.iter().any(|candidate| candidate.kind == kind)
                    {
                        candidates.retain(|candidate| candidate.kind == kind);
                    }
                }
                let mut channel = punch.open_media(&request.key).await?;
                publish_route(&channel, &events).await?;
                if request.controller {
                    receive_video(&mut channel, &events).await
                } else {
                    send_video(&mut channel, frame_rx, &events).await
                }
            }
            .await;
            if let Err(error) = result {
                hbb_common::log::trace!("UDP video session stopped: {}", error.kind());
            }
        });
        Self {
            events: event_rx,
            frames,
            frame_id: 0,
            awaiting_keyframe: false,
            worker,
        }
    }
}

impl Drop for VideoSession {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

impl VideoMedia for VideoSession {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = MediaEvent> + Send + '_>> {
        Box::pin(async { self.events.recv().await.unwrap_or(MediaEvent::Closed) })
    }

    fn send_video(&mut self, frame: &VideoFrame, target_kbps: u32) -> bool {
        let encoded = match &frame.union {
            Some(
                video_frame::Union::H264s(encoded)
                | video_frame::Union::H265s(encoded)
                | video_frame::Union::Av1s(encoded)
                | video_frame::Union::Vp9s(encoded)
                | video_frame::Union::Vp8s(encoded),
            ) => encoded,
            _ => return false,
        };
        let keyframe = encoded.frames.iter().any(|frame| frame.key);
        // 队列溢出丢弃非关键帧后，跳过后续受损 P 帧链，等待下一关键帧重新同步。
        if self.awaiting_keyframe && !keyframe {
            return true;
        }
        self.frame_id += 1;
        match self.frames.try_reserve() {
            Ok(slot) => {
                self.awaiting_keyframe = false;
                slot.send(OutgoingFrame {
                    id: self.frame_id,
                    keyframe,
                    frame: frame.clone(),
                    target_kbps,
                });
            }
            Err(mpsc::error::TrySendError::Full(())) => {
                self.awaiting_keyframe = true;
            }
            Err(mpsc::error::TrySendError::Closed(())) => return false,
        }
        true
    }
}

async fn send_video(
    channel: &mut UdpMediaChannel,
    mut frames: mpsc::Receiver<OutgoingFrame>,
    events: &mpsc::Sender<MediaEvent>,
) -> io::Result<()> {
    let mut heartbeat = time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    let mut last_frame = None;
    let mut direct_alive_until = None;
    let mut loss_level: u8 = 0;
    let mut clean_frames: u32 = 0;
    loop {
        let watch_direct = channel.can_fallback();
        let switch = tokio::select! {
            _ = heartbeat.tick() => {
                channel.heartbeat().await?;
                Ok(false)
            }
            event = channel.receive_event() => {
                match event {
                    Ok(ReceiveEvent::Heartbeat) => {
                        direct_alive_until = Some(Instant::now() + MEDIA_TIMEOUT);
                        Ok(false)
                    }
                    Ok(ReceiveEvent::RouteChanged) => {
                        publish_route(channel, events).await?;
                        direct_alive_until = None;
                        Ok(false)
                    }
                    Ok(ReceiveEvent::RelayRequested) => {
                        loss_level = loss_level.saturating_add(1).min(2);
                        clean_frames = 0;
                        Ok(true)
                    }
                    Ok(ReceiveEvent::Loss) => {
                        loss_level = loss_level.saturating_add(1).min(2);
                        clean_frames = 0;
                        Ok(false)
                    }
                    Ok(_) => Ok(false),
                    Err(error) => Err(error),
                }
            }
            _ = time::sleep_until(direct_alive_until.unwrap_or_else(Instant::now)), if watch_direct && direct_alive_until.is_some() => {
                loss_level = loss_level.saturating_add(1).min(2);
                clean_frames = 0;
                Ok(true)
            }
            frame = frames.recv() => {
                let Some(frame) = frame else { return Ok(()) };
                let payload = frame.frame.write_to_bytes().map_err(io::Error::other)?;
                let now = Instant::now();
                let interval = last_frame.replace(now).map_or(DEFAULT_FRAME_INTERVAL, |last| {
                    (now - last).min(DEFAULT_FRAME_INTERVAL)
                });
                let parity = adaptive_parity_shards(payload.len(), WIRE_MTU, loss_level);
                if loss_level > 0 {
                    clean_frames = clean_frames.saturating_add(1);
                    if clean_frames >= CLEAN_FRAMES_PER_DECAY {
                        loss_level -= 1;
                        clean_frames = 0;
                    }
                }
                channel.send_frame(
                    &udp_fec::VideoFrame { frame_id: frame.id, keyframe: frame.keyframe, payload },
                    parity,
                    WIRE_MTU,
                    u64::from(frame.target_kbps) * 1_000,
                    interval,
                ).await.map(|()| {
                    kfr_video::record_udp_frame_sent();
                    false
                })
            }
        };
        match switch {
            Ok(false) => continue,
            Ok(true) => {}
            Err(error) if watch_direct && direct_path_error(&error) => {}
            Err(error) => return Err(error),
        }
        channel.fallback_to_relay(MEDIA_TIMEOUT).await?;
        publish_route(channel, events).await?;
    }
}

pub(super) async fn receive_video(
    channel: &mut UdpMediaChannel,
    events: &mpsc::Sender<MediaEvent>,
) -> io::Result<()> {
    let mut alive_until = Instant::now() + MEDIA_TIMEOUT;
    let mut refresh_at = Instant::now();
    let mut refresh_pending = false;
    let mut heartbeat = time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    loop {
        let can_fallback = channel.can_fallback();
        let event = tokio::select! {
            event = channel.receive_event() => event?,
            _ = heartbeat.tick(), if can_fallback => {
                if let Err(error) = channel.heartbeat().await {
                    if !direct_path_error(&error) {
                        return Err(error);
                    }
                    alive_until = Instant::now();
                }
                continue;
            }
            _ = time::sleep_until(alive_until) => {
                if can_fallback {
                    channel.request_relay().await;
                }
                channel.fallback_to_relay(MEDIA_TIMEOUT).await?;
                publish_route(channel, events).await?;
                alive_until = Instant::now() + MEDIA_TIMEOUT;
                continue;
            }
            _ = time::sleep_until(refresh_at), if refresh_pending => {
                channel.notify_loss().await;
                publish(events, MediaEvent::Refresh(stats(channel))).await?;
                refresh_pending = false;
                refresh_at = Instant::now() + REFRESH_INTERVAL;
                continue;
            }
        };
        let snapshot = stats(channel);
        match event {
            ReceiveEvent::Heartbeat => alive_until = Instant::now() + MEDIA_TIMEOUT,
            ReceiveEvent::RelayRequested => {},
            ReceiveEvent::RouteChanged => {
                alive_until = Instant::now() + MEDIA_TIMEOUT;
                publish_route(channel, events).await?;
            }
            ReceiveEvent::Loss => refresh_pending = true,
            ReceiveEvent::Frame(frame, skipped) => {
                alive_until = Instant::now() + MEDIA_TIMEOUT;
                if skipped {
                    refresh_pending = true;
                    if Instant::now() >= refresh_at {
                        channel.notify_loss().await;
                        publish(events, MediaEvent::Refresh(snapshot)).await?;
                        refresh_pending = false;
                        refresh_at = Instant::now() + REFRESH_INTERVAL;
                    }
                }
                let size = frame.payload.len();
                let frame =
                    VideoFrame::parse_from_bytes(&frame.payload).map_err(io::Error::other)?;
                publish(events, MediaEvent::Frame(frame, snapshot, size)).await?;
            }
        }
    }
}

fn direct_path_error(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable | io::ErrorKind::ConnectionRefused)
}

async fn publish_route(channel: &UdpMediaChannel, events: &mpsc::Sender<MediaEvent>) -> io::Result<()> {
    publish(events, MediaEvent::Ready(MediaRoute {
        peer: channel.destination(),
        tier: channel.tier().as_str(),
    })).await
}

fn stats(channel: &UdpMediaChannel) -> MediaStats {
    let stats = channel.stats();
    MediaStats {
        fec_recovery_rate: stats.fec_recovery_rate,
        packets_received: channel.packets_received(),
        frames_received: stats.frames_completed,
        frames_recovered: stats.frames_recovered,
        frames_dropped: stats.frames_dropped,
        frame_sequence_gaps: channel.frame_sequence_gaps(),
    }
}

/// 按帧分片规模与当前丢包等级动态分配 RS-FEC 冗余分片：
/// 极小帧仅附 1 校验分片，常规帧起底 2 校验分片以抗双包微突发，避免小帧固定 4 分片带来 50% 冗余开销。
pub(crate) fn adaptive_parity_shards(payload_len: usize, wire_mtu: usize, loss_level: u8) -> usize {
    let effective_mtu = wire_mtu.saturating_sub(128).max(256);
    let data_shards = payload_len.div_ceil(effective_mtu).clamp(1, 64);
    match loss_level {
        0 if data_shards <= 3 => 1,
        0 => (data_shards / 8).clamp(2, 4),
        1 => (data_shards / 5).clamp(2, 6),
        _ => (data_shards / 3).clamp(3, 8),
    }
}

async fn publish(events: &mpsc::Sender<MediaEvent>, event: MediaEvent) -> io::Result<()> {
    events
        .send(event)
        .await
        .map_err(|_| io::ErrorKind::BrokenPipe.into())
}

#[cfg(test)]
mod tests {
    use super::adaptive_parity_shards;

    #[test]
    fn adaptive_fec_scales_with_frame_size_and_loss_level() {
        // 极小帧（<=3 分片）仅 1 冗余分片；小帧（~8 分片）减半至 2 分片并保留双包突发恢复能力。
        assert_eq!(adaptive_parity_shards(2_400, 1_200, 0), 1);
        assert_eq!(adaptive_parity_shards(8_000, 1_200, 0), 2);
        assert_eq!(adaptive_parity_shards(16_000, 1_200, 0), 2);
        assert_eq!(adaptive_parity_shards(36_000, 1_200, 0), 4);
        // 弱网丢包升级时自动拉高冗余保护。
        assert!(adaptive_parity_shards(16_000, 1_200, 1) >= 3);
        assert!(adaptive_parity_shards(36_000, 1_200, 2) >= 6);
    }
}
