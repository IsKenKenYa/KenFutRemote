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

const FRAME_QUEUE: usize = 3;
const WIRE_MTU: usize = 1_200;
const PARITY_SHARDS: usize = 4;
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
                publish(
                    &events,
                    MediaEvent::Ready(MediaRoute {
                        peer: channel.destination(),
                        tier: channel.tier().as_str(),
                    }),
                )
                .await?;
                if request.controller {
                    receive_video(&mut channel, &events).await
                } else {
                    send_video(&mut channel, frame_rx).await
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
            Some(video_frame::Union::H264s(encoded) | video_frame::Union::H265s(encoded)) => encoded,
            _ => return false,
        };
        self.frame_id += 1;
        match self.frames.try_reserve() {
            Ok(slot) => slot.send(OutgoingFrame {
                id: self.frame_id,
                keyframe: encoded.frames.iter().any(|frame| frame.key),
                frame: frame.clone(),
                target_kbps,
            }),
            Err(mpsc::error::TrySendError::Full(())) => {}
            Err(mpsc::error::TrySendError::Closed(())) => return false,
        }
        true
    }
}

async fn send_video(
    channel: &mut UdpMediaChannel,
    mut frames: mpsc::Receiver<OutgoingFrame>,
) -> io::Result<()> {
    let mut heartbeat = time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    let mut last_frame = None;
    loop {
        tokio::select! {
            _ = heartbeat.tick() => channel.heartbeat().await?,
            frame = frames.recv() => {
                let Some(frame) = frame else { return Ok(()) };
                let payload = frame.frame.write_to_bytes().map_err(io::Error::other)?;
                let now = Instant::now();
                let interval = last_frame.replace(now).map_or(DEFAULT_FRAME_INTERVAL, |last| {
                    (now - last).min(DEFAULT_FRAME_INTERVAL)
                });
                channel.send_frame(
                    &udp_fec::VideoFrame { frame_id: frame.id, keyframe: frame.keyframe, payload },
                    PARITY_SHARDS,
                    WIRE_MTU,
                    u64::from(frame.target_kbps) * 1_000,
                    interval,
                ).await?;
                kfr_video::record_udp_frame_sent();
            }
        }
    }
}

pub(super) async fn receive_video(
    channel: &mut UdpMediaChannel,
    events: &mpsc::Sender<MediaEvent>,
) -> io::Result<()> {
    let mut alive_until = Instant::now() + MEDIA_TIMEOUT;
    let mut refresh_at = Instant::now();
    let mut refresh_pending = false;
    loop {
        let event = tokio::select! {
            event = time::timeout_at(alive_until, channel.receive_event()) => event??,
            _ = time::sleep_until(refresh_at), if refresh_pending => {
                publish(events, MediaEvent::Refresh(stats(channel))).await?;
                refresh_pending = false;
                refresh_at = Instant::now() + REFRESH_INTERVAL;
                continue;
            }
        };
        let snapshot = stats(channel);
        match event {
            ReceiveEvent::Heartbeat => alive_until = Instant::now() + MEDIA_TIMEOUT,
            ReceiveEvent::Loss => refresh_pending = true,
            ReceiveEvent::Frame(frame, skipped) => {
                alive_until = Instant::now() + MEDIA_TIMEOUT;
                if skipped {
                    refresh_pending = true;
                    if Instant::now() >= refresh_at {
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

async fn publish(events: &mpsc::Sender<MediaEvent>, event: MediaEvent) -> io::Result<()> {
    events
        .send(event)
        .await
        .map_err(|_| io::ErrorKind::BrokenPipe.into())
}
