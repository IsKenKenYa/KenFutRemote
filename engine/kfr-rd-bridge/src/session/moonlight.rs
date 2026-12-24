use std::{
    io,
    net::{Ipv4Addr, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc as std_mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use base::{
    config::keys::{OPTION_CODEC_PREFERENCE, OPTION_CUSTOM_FPS},
    message_proto::{AudioFormat, AudioFrame},
};
use hbb_common::{
    bytes::Bytes,
    config::{Config, LanPeers, PeerConfig},
    rendezvous_proto::ConnType,
    tokio::{self, net, task::spawn_blocking},
    tokio_util::sync::CancellationToken,
};
use kfr_moonlight::{
    AudioEvent, ClientIdentity, HostCertificate, MoonlightSession, SessionCallbacks, SessionSlot,
    StreamConfig, VideoFrame,
};
use librustdesk::{AudioHandler, InvokeUiSession, Session, StreamBitrate};

use crate::{
    assembly::{
        Assembly, PreferredEngine,
        apollo_host::{HTTP_PORT, HTTPS_PORT, PIN_REJECTED},
    },
    multiproto::{
        settings::StreamSettings,
        ws_signal_client::{AssemblyCaps, SignalClient, process_client},
    },
    rpc::validate_peer,
    session_ui::SessionUi,
};

mod input;
use input::ActiveSession;

pub(super) type SharedSession = Arc<Mutex<Option<ActiveSession>>>;
const PIN_WAIT: Duration = Duration::from_secs(5);
const PIN_RETRY_DELAY: Duration = Duration::from_millis(150);
const LAN_PROBE_TIMEOUT: Duration = Duration::from_millis(300);
const FORWARD_READY_TIMEOUT: Duration = Duration::from_secs(3);
const QUALITY_PERIOD: Duration = Duration::from_secs(1);
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const CLIENT_NAME: &str = "KenFutRemote";
const DEFAULT_DIMENSIONS: (i32, i32) = (1920, 1080);
const DEFAULT_FPS: i32 = 60;
const AUDIO_QUEUE_CAPACITY: usize = 64;

pub(crate) struct StartError {
    pub(crate) reason: &'static str,
    pub(crate) detail: String,
    pub(crate) midstream: bool,
}

impl StartError {
    pub(crate) fn peer_unavailable() -> Self {
        Self {
            reason: "peer_apollo_unavailable",
            detail: "Apollo is unavailable for this peer".into(),
            midstream: false,
        }
    }

    fn route(detail: impl Into<String>) -> Self {
        Self {
            reason: "route_unreachable",
            detail: detail.into(),
            midstream: false,
        }
    }

    fn midstream_lost(detail: impl Into<String>) -> Self {
        Self {
            reason: "moonlight_disconnected",
            detail: detail.into(),
            midstream: true,
        }
    }
}

impl From<String> for StartError {
    fn from(detail: String) -> Self {
        Self {
            reason: "moonlight_connection_failed",
            detail,
            midstream: false,
        }
    }
}

impl From<&str> for StartError {
    fn from(detail: &str) -> Self {
        detail.to_owned().into()
    }
}

#[derive(Default)]
struct Frames {
    dimensions: (i16, i16),
    codec: i32,
    bytes: usize,
    count: usize,
    decode_error: Option<String>,
}

pub(crate) fn next_recovery_attempt(
    midstream: bool,
    already_recovering: bool,
    attempt: u32,
    max_attempts: u32,
) -> Option<u32> {
    if (midstream || already_recovering) && attempt < max_attempts {
        Some(attempt + 1)
    } else {
        None
    }
}

pub(crate) fn rustdesk_after_moonlight_failure(
    ui: &SessionUi,
    engine: PreferredEngine,
    error: StartError,
) -> bool {
    if engine == PreferredEngine::ApolloMoonlight {
        ui.connection_error("Apollo/Moonlight", &error.detail);
        return false;
    }
    hbb_common::log::trace!("Apollo/Moonlight unavailable: {}", error.detail);
    ui.engine_fallback(error.reason);
    true
}

struct Target {
    address: Ipv4Addr,
    route: &'static str,
    forward_offset: u16,
    identity: ClientIdentity,
    cert_file: PathBuf,
    needs_pairing: bool,
}

pub(super) async fn run(
    session: &Session<SessionUi>,
    id: &str,
    assembly: Arc<Mutex<Assembly>>,
    active: &SharedSession,
    audio_muted: Arc<AtomicBool>,
    cancel: &CancellationToken,
) -> Result<(), StartError> {
    let signal = process_client().ok_or("Assembly signaling is unavailable")?;
    validate_peer(id)?;
    let caps = signal
        .peer_caps()
        .get(id)
        .copied()
        .filter(|caps| caps.apollo_ready)
        .ok_or_else(StartError::peer_unavailable)?;
    let slot = SessionSlot::acquire().map_err(|error| error.to_string())?;
    let peer = id.to_owned();
    let target = spawn_blocking(move || prepare(assembly, &peer, caps))
        .await
        .map_err(|_| "Could not prepare Apollo route")??;
    let config = stream_config(session, caps, target.route == "direct")?;
    let ui = &session.ui_handler;
    let frames = Arc::new(Mutex::new(Frames::default()));
    let session_id = session.lc.read().unwrap().session_id;
    let callbacks = callbacks(ui, session_id, frames.clone(), audio_muted.clone());
    if cancel.is_cancelled() {
        return Ok(());
    }
    let launch = launch(&signal, id, &config, target, cancel).await?;
    if cancel.is_cancelled() {
        return Ok(());
    }
    let route = launch.1;
    let stream = match MoonlightSession::start(slot, launch.0, callbacks, cancel.cancelled()).await
    {
        Ok(stream) => stream,
        Err(kfr_moonlight::Error::Cancelled) => return Ok(()),
        Err(error) => return Err(error.to_string().into()),
    };
    let started = Instant::now();
    let mut interval = tokio::time::interval(QUALITY_PERIOD);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                stop(ActiveSession::new(stream, (0, 0), audio_muted.clone())).await;
                return Ok(());
            }
            _ = interval.tick() => {}
        }
        if stream.terminated() || started.elapsed() >= FIRST_FRAME_TIMEOUT {
            let error = frames.lock().unwrap().decode_error.take()
                .unwrap_or_else(|| "Moonlight did not receive video from the Apollo host".into());
            stop(ActiveSession::new(stream, (0, 0), audio_muted.clone())).await;
            return Err(error.into());
        }
        let frame = frames.lock().unwrap();
        if frame.count != 0 {
            let size = frame.dimensions;
            drop(frame);
            *active.lock().unwrap() = Some(ActiveSession::new(stream, size, audio_muted.clone()));
            ui.moonlight_started(
                route,
                size,
                config.fps,
                config.bitrate_kbps,
                config.virtual_display,
            );
            ui.on_connected(ConnType::DEFAULT_CONN);
            break;
        }
    }

    let mut sampled = started;
    let mut lost_error: Option<String> = None;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            _ = interval.tick() => {}
        }
        let now = Instant::now();
        let elapsed = now.duration_since(sampled).as_secs_f64();
        sampled = now;
        let (frames, bytes, codec, rtt, control_silence_ms) = {
            let mut active = active.lock().unwrap();
            let Some(active) = active.as_mut() else { break };
            if active.stream.terminated() {
                let error = frames.lock().unwrap().decode_error.take();
                lost_error = Some(error.unwrap_or_else(|| "The Apollo host ended the stream".into()));
                break;
            }
            let mut video = frames.lock().unwrap();
            active.dimensions = video.dimensions;
            (
                std::mem::take(&mut video.count),
                std::mem::take(&mut video.bytes),
                video.codec,
                active.stream.estimated_rtt_ms(),
                active.stream.control_silence_ms(),
            )
        };
        ui.moonlight_quality(
            frames as f64 / elapsed,
            bytes as f64 * 8.0 / elapsed / 1000.0,
            codec,
            rtt,
            control_silence_ms,
        );
    }
    let ended = active.lock().unwrap().take();
    if let Some(ended) = ended {
        stop(ended).await;
    }
    if let Some(error) = lost_error
        && !cancel.is_cancelled()
        && !ui.ended()
    {
        ui.clear_moonlight_state();
        return Err(StartError::midstream_lost(error));
    }
    ui.begin_stop();
    Ok(())
}

async fn stop(mut active: ActiveSession) {
    if !active.stream.terminated() && active.release().is_err() {
        hbb_common::log::trace!("Moonlight input channel closed during disconnect");
    }
    if spawn_blocking(move || drop(active)).await.is_err() {
        hbb_common::log::warn!("Moonlight shutdown task failed");
    }
}

fn prepare(
    assembly: Arc<Mutex<Assembly>>,
    peer: &str,
    caps: AssemblyCaps,
) -> Result<Target, StartError> {
    let (address, route, forward_offset, directory) = {
        let lan = lan_address(peer).filter(|ip| {
            TcpStream::connect_timeout(&(*ip, HTTP_PORT).into(), LAN_PROBE_TIMEOUT).is_ok()
        });
        let mut assembly = assembly.lock().unwrap();
        let (address, route, forward_offset) = if let Some(address) = lan {
            (address, "direct", 0)
        } else if let Some(ip) = caps.mesh_ipv4.filter(valid_address) {
            let offset = assembly
                .forward_apollo(ip)
                .map_err(|error| StartError::route(error.to_string()))?;
            (Ipv4Addr::LOCALHOST, "easytier", offset)
        } else {
            return Err(StartError::route("Apollo has no LAN or EasyTier address"));
        };
        (address, route, forward_offset, assembly.config_dir.clone())
    };
    let mut identity =
        ClientIdentity::load_or_create(&directory).map_err(|error| error.to_string())?;
    let cert_file = directory.join("moonlight").join(format!("host-{peer}.pem"));
    let needs_pairing = match HostCertificate::load(&cert_file) {
        Ok(certificate) => {
            identity = identity.with_host_certificate(certificate);
            false
        }
        Err(kfr_moonlight::Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error.to_string().into()),
    };
    Ok(Target {
        address,
        route,
        forward_offset,
        identity,
        cert_file,
        needs_pairing,
    })
}

async fn launch(
    signal: &SignalClient,
    peer: &str,
    config: &StreamConfig,
    mut target: Target,
    cancel: &CancellationToken,
) -> Result<(kfr_moonlight::LaunchResult, &'static str), StartError> {
    let host = target.address.to_string();
    let http_port = HTTP_PORT + target.forward_offset;
    let https_port = HTTPS_PORT + target.forward_offset;
    if target.forward_offset != 0 {
        let ready = async {
            loop {
                match net::TcpStream::connect((target.address, http_port)).await {
                    Ok(_) => return Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                        tokio::time::sleep(PIN_RETRY_DELAY).await;
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => return Err("Moonlight connection cancelled".into()),
            result = tokio::time::timeout(FORWARD_READY_TIMEOUT, ready) => {
                result
                    .map_err(|_| StartError::route("EasyTier Apollo port forward did not start"))?
                    .map_err(|error| StartError::route(error.to_string()))?;
            }
        }
    }
    if target.needs_pairing {
        let cert = kfr_moonlight::pair_with_host(
            &host,
            http_port,
            https_port,
            CLIENT_NAME,
            &target.identity,
            |pin| async move {
                tokio::select! {
                    _ = cancel.cancelled() => Err("Moonlight pairing cancelled".into()),
                    result = submit_pin(signal, peer, pin) => result,
                }
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        let file = target.cert_file;
        let cert = spawn_blocking(move || {
            cert.save(&file)?;
            Ok::<_, kfr_moonlight::Error>(cert)
        })
        .await
        .map_err(|_| "Could not save Apollo host certificate")?
        .map_err(|error| error.to_string())?;
        target.identity = target.identity.with_host_certificate(cert);
    }
    let launch = tokio::select! {
        _ = cancel.cancelled() => return Err("Moonlight connection cancelled".into()),
        result = kfr_moonlight::launch_desktop(&host, https_port, &target.identity, config) => {
            result.and_then(|launch| launch.with_forwarded_ports(target.forward_offset)).map_err(|error| error.to_string())?
        }
    };
    Ok((launch, target.route))
}

async fn submit_pin(signal: &SignalClient, peer: &str, pin: String) -> Result<(), String> {
    let deadline = Instant::now() + PIN_WAIT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(PIN_REJECTED.into());
        }
        match signal
            .request_remote_apollo_pin(peer, &pin, CLIENT_NAME, remaining)
            .await
        {
            // /pair 挂起等待 PIN。主机尚未收到 /pair 时提交没有副作用。
            Err(error) if error == PIN_REJECTED => tokio::time::sleep(PIN_RETRY_DELAY).await,
            result => return result,
        }
    }
}

fn preferred_dimensions() -> (i32, i32) {
    let Ok(display) = scrap::Display::primary() else {
        return DEFAULT_DIMENSIONS;
    };
    let width = (display.width() as i32).clamp(1280, 3840) & !1;
    let height = (display.height() as i32).clamp(720, 2160) & !1;
    if width >= 1280 && height >= 720 {
        (width, height)
    } else {
        DEFAULT_DIMENSIONS
    }
}

fn read_fresh_stream_option(
    peer_config: &PeerConfig,
    fallback: impl Fn(&str) -> String,
    key: &str,
) -> String {
    if let Some(value) = peer_config.options.get(key).filter(|v| !v.is_empty()) {
        return value.clone();
    }
    let global = Config::get_option(key);
    if !global.is_empty() {
        return global;
    }
    fallback(key)
}

pub(crate) fn stream_config(
    session: &Session<SessionUi>,
    caps: AssemblyCaps,
    lan_direct: bool,
) -> Result<StreamConfig, String> {
    let login = session.lc.read().unwrap();
    // 每次启动或自动重连时重新读取持久化设备与全局配置，确保会话内调整的“重连生效”档位立即生效。
    let peer_config = PeerConfig::load(&login.get_id());
    let settings = StreamSettings::read(|key| {
        read_fresh_stream_option(&peer_config, |k| login.get_option(k), key)
    })?;
    let (width, height) = preferred_dimensions();
    let fps = read_fresh_stream_option(&peer_config, |k| login.get_option(k), OPTION_CUSTOM_FPS)
        .parse::<i32>()
        .ok()
        .filter(|fps| *fps > 0)
        .unwrap_or(DEFAULT_FPS);
    let route_limit = StreamBitrate::route_ceiling_mbps(lan_direct, false);
    let bitrate_kbps = (settings
        .bitrate
        .target_mbps(width as u32, height as u32, fps as u32, route_limit)
        * 1000.0)
        .round() as i32;
    let mut config = StreamConfig::new(width, height, fps, bitrate_kbps)
        .map_err(|error| error.to_string())?;
    config.chroma_444 = settings.bitrate.chroma_444;
    config.virtual_display = caps.supports_virtual_display;
    let codec = read_fresh_stream_option(&peer_config, |k| login.get_option(k), OPTION_CODEC_PREFERENCE);
    if codec == "av1" && !cfg!(windows) {
        return Err("The video callback supports H.264 and HEVC Moonlight streams".into());
    }
    // Windows 的 AV1 共享纹理入口使用 8 位 BGRA。
    config.hdr = caps.supports_hdr && codec != "h264" && codec != "av1";
    let h264 = kfr_moonlight::H264 | kfr_moonlight::H264_444;
    let h265 = kfr_moonlight::H265
        | kfr_moonlight::H265_MAIN10
        | kfr_moonlight::H265_444
        | kfr_moonlight::H265_MAIN10_444;
    config.video_format_mask = match codec.as_str() {
        "h264" => h264,
        "h265" => h265,
        "av1" => kfr_moonlight::AV1_MAIN8,
        _ => h264 | h265,
    };
    Ok(config)
}

fn spawn_audio_sink(muted: Arc<AtomicBool>) -> Box<dyn Fn(AudioEvent) + Send + Sync> {
    let (tx, rx) = std_mpsc::sync_channel::<AudioEvent>(AUDIO_QUEUE_CAPACITY);
    let _ = thread::Builder::new()
        .name("kfr-ml-audio".into())
        .spawn(move || {
            let mut handler = AudioHandler::default();
            while let Ok(event) = rx.recv() {
                match event {
                    AudioEvent::Init(cfg) => {
                        handler.handle_format(AudioFormat {
                            sample_rate: cfg.sample_rate,
                            channels: cfg.channels,
                            ..Default::default()
                        });
                    }
                    AudioEvent::Sample(data) => {
                        if !muted.load(Ordering::Relaxed) {
                            handler.handle_frame(AudioFrame {
                                data: Bytes::from(data),
                                ..Default::default()
                            });
                        }
                    }
                    AudioEvent::Cleanup => {
                        handler = AudioHandler::default();
                    }
                }
            }
        });
    let sender = Mutex::new(tx);
    Box::new(move |event| {
        if let Ok(tx) = sender.lock() {
            match event {
                AudioEvent::Sample(_) => {
                    let _ = tx.try_send(event);
                }
                AudioEvent::Init(_) | AudioEvent::Cleanup => {
                    let _ = tx.send(event);
                }
            }
        }
    })
}

fn callbacks(
    ui: &SessionUi,
    session_id: u64,
    frames: Arc<Mutex<Frames>>,
    audio_muted: Arc<AtomicBool>,
) -> SessionCallbacks {
    let video_ui = ui.clone();
    let rumble_ui = ui.clone();
    let present = ui.moonlight_presenter(session_id);
    SessionCallbacks {
        video: Box::new(move |frame: VideoFrame| {
            if video_ui.ended() {
                return true;
            }
            let (codec, width, height, bytes) = (
                frame.codec,
                frame.width as i16,
                frame.height as i16,
                frame.annex_b.len(),
            );
            video_ui.note_rx_frame();
            match present(frame) {
                Ok(true) => {
                    let mut frames = frames.lock().unwrap();
                    frames.codec = codec;
                    frames.dimensions = (width, height);
                    frames.bytes += bytes;
                    frames.count += 1;
                    frames.decode_error = None;
                    true
                }
                Ok(false) => true,
                Err(error) => {
                    hbb_common::log::trace!("Moonlight video requested an IDR: {error}");
                    frames.lock().unwrap().decode_error = Some(error);
                    false
                }
            }
        }),
        audio: Some(spawn_audio_sink(audio_muted)),
        rumble: Box::new(move |controller, low, high| {
            rumble_ui.moonlight_rumble(controller, low, high)
        }),
    }
}

fn valid_address(ip: &Ipv4Addr) -> bool {
    !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast()
}

fn lan_address(peer: &str) -> Option<Ipv4Addr> {
    let interfaces = if_addrs::get_if_addrs().ok()?;
    let mut addresses = LanPeers::load()
        .peers
        .iter()
        .filter(|entry| entry.id == peer)
        .flat_map(|entry| entry.ip_mac.keys())
        .filter_map(|key| key.parse::<Ipv4Addr>().ok())
        .filter(valid_address)
        .collect::<Vec<_>>();
    addresses.sort_unstable();
    addresses.into_iter().find(|peer_ip| {
        interfaces.iter().any(|interface| match &interface.addr {
            if_addrs::IfAddr::V4(interface) => {
                valid_address(&interface.ip)
                    && *peer_ip != interface.ip
                    && (u32::from(*peer_ip) ^ u32::from(interface.ip))
                        & u32::from(interface.netmask)
                        == 0
            }
            _ => false,
        })
    })
}
