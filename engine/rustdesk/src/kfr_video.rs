use std::{
    future::{Future, pending},
    net::SocketAddr,
    pin::Pin,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use base::message_proto::{
    KfrStreamBitrate, KfrVideoTransport, Message, VideoFrame, kfr_video_transport::Phase,
};
use hbb_common::sodiumoxide;

static OPEN: OnceLock<fn(MediaRequest) -> Option<Box<dyn VideoMedia>>> = OnceLock::new();
static TCP_VIDEO_FRAMES_SENT: AtomicU64 = AtomicU64::new(0);
static UDP_VIDEO_FRAMES_SENT: AtomicU64 = AtomicU64::new(0);

pub struct MediaRequest {
    pub peer_id: String,
    pub session_id: String,
    pub mode: String,
    pub key: [u8; 32],
    pub controller: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MediaStats {
    pub fec_recovery_rate: f64,
    pub packets_received: u64,
    pub frames_received: u64,
    pub frames_recovered: u64,
    pub frames_dropped: u64,
    pub frame_sequence_gaps: u64,
}

pub struct VideoFramesSent {
    pub tcp_video_frames_sent: u64,
    pub udp_video_frames_sent: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct MediaRoute {
    pub peer: SocketAddr,
    pub tier: &'static str,
}

pub enum MediaEvent {
    Listening,
    Ready(MediaRoute),
    Frame(VideoFrame, MediaStats, usize),
    Refresh(MediaStats),
    Closed,
}

pub trait VideoMedia: Send + Sync {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = MediaEvent> + Send + '_>>;
    fn send_video(&mut self, frame: &VideoFrame, target_kbps: u32) -> bool;
}

pub fn register(open: fn(MediaRequest) -> Option<Box<dyn VideoMedia>>) {
    OPEN.get_or_init(|| open);
}

pub fn available() -> bool {
    OPEN.get().is_some()
}

pub fn video_frames_sent() -> VideoFramesSent {
    VideoFramesSent {
        tcp_video_frames_sent: TCP_VIDEO_FRAMES_SENT.load(Ordering::Relaxed),
        udp_video_frames_sent: UDP_VIDEO_FRAMES_SENT.load(Ordering::Relaxed),
    }
}

pub fn record_udp_frame_sent() {
    UDP_VIDEO_FRAMES_SENT.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_tcp_frame_sent() {
    TCP_VIDEO_FRAMES_SENT.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn control(control: KfrVideoTransport) -> Message {
    let mut message = Message::new();
    message.mut_misc().set_kfr_video_transport(control);
    message
}

pub(crate) fn refresh() -> Message {
    let mut message = Message::new();
    message.mut_misc().set_refresh_video(true);
    message
}

pub(crate) fn offer(mode: &str) -> Option<KfrVideoTransport> {
    if mode == "rustdesk_compat" || !available() {
        return None;
    }
    sodiumoxide::init().ok()?;
    Some(KfrVideoTransport {
        phase: Phase::OFFER.into(),
        session_id: uuid::Uuid::new_v4().to_string(),
        seed: sodiumoxide::randombytes::randombytes(32).into(),
        mode: mode.into(),
        ..Default::default()
    })
}

pub(crate) fn response(phase: Phase, session_id: &str) -> KfrVideoTransport {
    KfrVideoTransport {
        phase: phase.into(),
        session_id: session_id.into(),
        ..Default::default()
    }
}

pub(crate) fn open(
    offer: &KfrVideoTransport,
    peer_id: &str,
    controller: bool,
) -> Option<Box<dyn VideoMedia>> {
    use sodiumoxide::crypto::auth::hmacsha256;

    if peer_id.is_empty()
        || !matches!(
            offer.mode.as_str(),
            "auto" | "usb_wired" | "lan_direct" | "ipv6_direct" | "kfr_udp_fec"
        )
        || uuid::Uuid::parse_str(&offer.session_id).is_err()
    {
        return None;
    }
    sodiumoxide::init().ok()?;
    let seed = hmacsha256::Key::from_slice(&offer.seed)?;
    // 每次启用都通过已授权的加密连接交换新种子，信令服务无法获得媒体密钥。
    let context = format!("kfr-video-media-v1:{}", offer.session_id);
    OPEN.get()?(MediaRequest {
        peer_id: peer_id.into(),
        session_id: offer.session_id.clone(),
        mode: offer.mode.clone(),
        key: hmacsha256::authenticate(context.as_bytes(), &seed).0,
        controller,
    })
}

pub(crate) async fn next(media: &mut Option<Box<dyn VideoMedia>>) -> MediaEvent {
    match media {
        Some(media) => media.next().await,
        None => pending().await,
    }
}

#[derive(Default)]
pub struct HostVideo {
    pub(crate) session_id: String,
    pub(crate) media: Option<Box<dyn VideoMedia>>,
    pub(crate) started: bool,
    pub(crate) route: Option<MediaRoute>,
    pub(crate) profile: Option<KfrStreamBitrate>,
}

impl HostVideo {
    pub async fn next_media_event(&mut self) -> MediaEvent {
        next(&mut self.media).await
    }

    pub fn install(&mut self, session_id: String, media: Box<dyn VideoMedia>) {
        self.session_id = session_id;
        self.media = Some(media);
    }

    pub fn ready(&mut self, route: MediaRoute) {
        self.route = Some(route);
    }

    pub fn start(&mut self) {
        self.started = true;
    }

    pub fn stop(&mut self) -> String {
        self.media = None;
        self.route = None;
        self.started = false;
        std::mem::take(&mut self.session_id)
    }

    pub(crate) fn active_route(&self) -> Option<MediaRoute> {
        self.route.filter(|_| self.started)
    }

    pub(crate) fn divert(&mut self, frame: &VideoFrame, target_kbps: u32) -> bool {
        self.active_route().is_some()
            && self
                .media
                .as_mut()
                .is_some_and(|media| media.send_video(frame, target_kbps))
    }
}
