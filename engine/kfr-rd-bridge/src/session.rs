use std::{
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use base::{
    config::{
        keys::{
            OPTION_CODEC_PREFERENCE, OPTION_CUSTOM_FPS, OPTION_KFR_CODEC_OVERRIDE,
            OPTION_KFR_STREAM_PRESET,
            OPTION_KFR_TRANSPORT_MODE,
        },
        stream_preset,
    },
    fs::JobType,
};
use hbb_common::{
    config::{Config, PeerConfig},
    rendezvous_proto::ConnType,
    tokio::{self, sync::mpsc},
    tokio_util::sync::CancellationToken,
};
use librustdesk::{
    Data, Session, VideoEgressRegistration, VideoEgressTarget, register_video_egress,
    run_embedded_session,
};
use serde_json::Value;

use crate::{
    api::{self, SessionCredentialError},
    config::{LIFECYCLE, STATE},
    ffi::{INVALID, UNAVAILABLE, VideoCallback, boundary},
    input::{BinaryInput, Input, KfrRdInputEvent},
    multiproto::settings::StreamSettings,
    rpc::validate_peer,
    session_ui::{MAX_RECONNECT_ATTEMPTS, SessionUi},
};

#[path = "session_commands.rs"]
mod commands;

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);
const STREAM_UNAVAILABLE: &str = "Video session is unavailable";

type Command = Result<(), i32>;

pub(crate) struct Connection {
    session: Session<SessionUi>,
    mode: Mode,
    task: Mutex<Option<JoinHandle<()>>>,
    video: Mutex<Option<VideoEgressRegistration>>,
    commands: Mutex<()>,
    binary_input: Mutex<BinaryInput>,
    pending_connect: CancellationToken,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Control,
    ViewOnly,
    Files,
    Terminal,
    PortForward,
}

pub(crate) fn connect(id: &str, password: &str, mode: i32) -> Result<u64, i32> {
    let id = id.trim();
    if (validate_peer(id).is_err() && id.parse::<SocketAddr>().is_err()) || password.len() > 1024 {
        return Err(INVALID);
    }
    let (mode, conn_type) = match mode {
        0 => (Mode::Control, ConnType::DEFAULT_CONN),
        1 => (Mode::ViewOnly, ConnType::DEFAULT_CONN),
        2 => (Mode::Files, ConnType::FILE_TRANSFER),
        3 => (Mode::Terminal, ConnType::TERMINAL),
        4 => (Mode::PortForward, ConnType::PORT_FORWARD),
        _ => return Err(INVALID),
    };
    let _lifecycle = LIFECYCLE.lock().unwrap();
    let _rpc = crate::config::RPC.lock().unwrap();
    let mut state = STATE.lock().unwrap();
    let bridge = state.as_mut().ok_or(UNAVAILABLE)?;
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    let ui = SessionUi::new(handle, id.to_owned(), bridge.events.clone());
    let (sender, receiver) = mpsc::unbounded_channel();
    let session = Session {
        ui_handler: ui.clone(),
        sender: Arc::new(std::sync::RwLock::new(Some(sender.clone()))),
        server_keyboard_enabled: Arc::new(std::sync::RwLock::new(true)),
        server_file_transfer_enabled: Arc::new(std::sync::RwLock::new(true)),
        server_clipboard_enabled: Arc::new(std::sync::RwLock::new(true)),
        ..Session::default()
    };
    let video_target = if matches!(mode, Mode::Control | Mode::ViewOnly) {
        Some(video_target()?)
    } else {
        None
    };
    let session_id = {
        let mut login = session.lc.write().unwrap();
        let adapter = match video_target {
            Some(VideoEgressTarget::D3d11 { adapter_luid }) => Some(adapter_luid as i64),
            _ => None,
        };
        login.initialize(
            id.to_owned(),
            conn_type,
            None,
            false,
            adapter,
            None,
            None,
            "",
        );
        if video_target.is_some() {
            let settings = StreamSettings::read(|key| login.get_option(key)).map_err(|_| INVALID)?;
            ui.configure_stream(|current| *current = settings);
        }
        if mode == Mode::ViewOnly {
            login.set_session_view_only();
        }
        if video_target.is_some() {
            login.show_session_remote_cursor();
        }
        if mode == Mode::PortForward && login.port_forwards.is_empty() {
            return Err(INVALID);
        }
        login.session_id
    };
    let video = video_target.map(|target| {
        let ui = ui.clone();
        register_video_egress(Some(session_id), target, move |context, frame| {
            boundary(false, || ui.video_frame(context.display, frame))
        })
    });
    let active = session.clone();
    let pending_connect = CancellationToken::new();
    let stop_connect = pending_connect.clone();
    let runtime = bridge.runtime.handle().clone();
    crate::diagnostics::record_event(
        hbb_common::log::Level::Info,
        "kfr_rd_bridge::session",
        format!(
            "session_connect handle={handle} peer={id} mode={mode:?} explicit_pwd={}",
            !password.is_empty(),
        ),
    );
    let (id, password) = (id.to_owned(), password.to_owned());
    ui.state("connecting");
    let task = thread::Builder::new()
        .name(format!("kfr-rd-session-{handle}"))
        .spawn(move || {
            boundary((), || {
                runtime.block_on(run_connection(
                    active, id, password, sender, receiver, stop_connect,
                ));
            });
            ui.finished();
        })
        .map_err(|_| UNAVAILABLE)?;
    bridge.sessions.insert(
        handle,
        Arc::new(Connection {
            session,
            mode,
            task: Mutex::new(Some(task)),
            video: Mutex::new(video),
            commands: Mutex::new(()),
            binary_input: Mutex::new(BinaryInput::default()),
            pending_connect,
        }),
    );
    Ok(handle)
}

async fn run_connection(
    session: Session<SessionUi>,
    id: String,
    password: String,
    mut sender: mpsc::UnboundedSender<Data>,
    mut receiver: mpsc::UnboundedReceiver<Data>,
    cancel: CancellationToken,
) {
    let ui = &session.ui_handler;
    let mut attempt = 0;
    loop {
        let credential = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            result = api::session_credential(&id, password.clone()) => result,
        };
        let credential_error = match credential {
            Ok(credential) => {
                let round = session.connection_round_state.lock().unwrap().new_round();
                // 开源 hbbs 不支持 HTTP API token 触发的 TCP KeyExchange。
                run_embedded_session(
                    session.clone(),
                    round,
                    sender,
                    receiver,
                    String::new(),
                    cancel.clone(),
                    credential,
                )
                .await;
                None
            }
            Err(SessionCredentialError::Transient(error)) if attempt > 0 => Some(error),
            Err(SessionCredentialError::Transient(error) | SessionCredentialError::Fatal(error)) => {
                ui.connection_error("Connection Error", &error);
                break;
            }
        };
        session.sender.write().unwrap().take();
        if ui.ended() || cancel.is_cancelled() {
            break;
        }
        let Some(reason) = credential_error.or_else(|| ui.take_reconnect_reason()) else {
            break;
        };
        if ui.connected() {
            attempt = 0;
        }
        if attempt == MAX_RECONNECT_ATTEMPTS {
            ui.reconnect_exhausted(&reason);
            break;
        }
        attempt += 1;
        if !ui.reconnecting(attempt, &reason) {
            break;
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))) => {}
        }
        session.lc.write().unwrap().clear_restarting_remote_device();
        (sender, receiver) = mpsc::unbounded_channel();
        *session.sender.write().unwrap() = Some(sender.clone());
    }
}

pub(crate) fn get(handle: u64) -> Result<Arc<Connection>, i32> {
    STATE
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|bridge| bridge.sessions.get(&handle))
        .cloned()
        .ok_or(UNAVAILABLE)
}

pub(crate) fn disconnect(handle: u64) {
    let _lifecycle = LIFECYCLE.lock().unwrap();
    let session = STATE
        .lock()
        .unwrap()
        .as_mut()
        .and_then(|bridge| bridge.sessions.remove(&handle));
    if let Some(session) = session {
        session.stop();
    }
}

pub(crate) fn set_stream_preset(
    preset: &str,
    peer_id: Option<&str>,
    session_handle: Option<u64>,
) -> Result<i32, &'static str> {
    let (fps, quality) = stream_preset(preset).ok_or("Unknown stream preset")?;
    let session = video_session(peer_id, session_handle)?;
    let fps_option = fps.to_string();
    let options = [
        (OPTION_KFR_STREAM_PRESET, preset),
        (OPTION_CUSTOM_FPS, fps_option.as_str()),
    ];
    if let Some(peer_id) = peer_id {
        PeerConfig::update_stream_options(peer_id, &options, Some(quality))
            .map_err(|_| "Could not save peer stream preset")?;
    } else {
        Config::update_options(&options).map_err(|_| "Could not save stream preset")?;
    }
    if let Some(session) = session {
        session
            .command(|| {
                let mut login = session.session.lc.write().map_err(|_| UNAVAILABLE)?;
                let message = login
                    .set_embedded_stream_profile(fps, quality)
                    .ok_or(INVALID)?;
                session.send_command(Data::Message(message))
            })
            .map_err(|_| STREAM_UNAVAILABLE)?;
    }
    Ok(fps)
}

pub(crate) fn set_preferred_codec(
    codec: &str,
    peer_id: Option<&str>,
    session_handle: Option<u64>,
) -> Result<(), &'static str> {
    if !matches!(codec, "auto" | "h265" | "h264" | "av1") {
        return Err("Unknown preferred codec");
    }
    let session = video_session(peer_id, session_handle)?;
    let session_peer = session
        .as_ref()
        .map(|session| session.peer_id())
        .transpose()?;
    let options = [(OPTION_CODEC_PREFERENCE, codec)];
    if let Some(peer_id) = peer_id.or(session_peer.as_deref()) {
        let peer_options = [options[0], (OPTION_KFR_CODEC_OVERRIDE, "Y")];
        PeerConfig::update_stream_options(peer_id, &peer_options, None)
            .map_err(|_| "Could not save peer codec preference")?;
    }
    Config::update_options(&options).map_err(|_| "Could not save codec preference")?;
    if let Some(session) = session {
        session
            .command(|| {
                let message = session
                    .session
                    .lc
                    .read()
                    .map_err(|_| UNAVAILABLE)?
                    .update_supported_decodings();
                session.send_command(Data::Message(message))
            })
            .map_err(|_| STREAM_UNAVAILABLE)?;
    }
    Ok(())
}

pub(crate) fn update_stream_settings(
    peer_id: Option<&str>,
    session_handle: Option<u64>,
    options: &[(&str, &str)],
    apply: impl FnOnce(&mut StreamSettings),
) -> Result<(), &'static str> {
    let session = video_session(peer_id, session_handle)?;
    let session_peer = session.as_ref().map(|session| session.peer_id()).transpose()?;
    if let Some(peer) = peer_id.or(session_peer.as_deref()) {
        PeerConfig::update_stream_options(peer, options, None)
            .map_err(|_| "Could not save peer stream settings")?;
    } else {
        let locked = hbb_common::config::OVERWRITE_SETTINGS.read().unwrap();
        if options.iter().any(|(key, value)| locked.get(*key).is_some_and(|v| v != value)) {
            return Err("Stream settings are locked");
        }
        drop(locked);
        Config::update_options(options).map_err(|_| "Could not save stream settings")?;
    }
    if let Some(session) = session {
        session.command(|| {
            let profile = session.session.ui_handler.configure_stream(apply);
            if options.iter().any(|(key, _)| *key == OPTION_KFR_TRANSPORT_MODE) {
                session.send_command(Data::KfrVideoModeChanged)
            } else {
                let message = session.session.lc.write().map_err(|_| UNAVAILABLE)?
                    .update_kfr_stream_bitrate(profile);
                session.send_command(Data::Message(message))
            }
        }).map_err(|_| STREAM_UNAVAILABLE)?;
    }
    Ok(())
}

fn video_session(
    peer_id: Option<&str>,
    handle: Option<u64>,
) -> Result<Option<Arc<Connection>>, &'static str> {
    if let Some(peer_id) = peer_id {
        validate_peer(peer_id)?;
    }
    let Some(handle) = handle else {
        return Ok(None);
    };
    let session = get(handle).map_err(|_| STREAM_UNAVAILABLE)?;
    if !session.session.ui_handler.connected() {
        return Err(STREAM_UNAVAILABLE);
    }
    session
        .command(|| session.require_video())
        .map_err(|_| STREAM_UNAVAILABLE)?;
    if let Some(peer_id) = peer_id {
        if peer_id != session.peer_id()? {
            return Err("Video session belongs to a different peer");
        }
    }
    Ok(Some(session))
}

impl Connection {
    fn peer_id(&self) -> Result<String, &'static str> {
        let login = self.session.lc.read().map_err(|_| STREAM_UNAVAILABLE)?;
        Ok(login.get_id().to_owned())
    }

    pub(crate) fn stop(&self) {
        {
            let _commands = self.commands.lock().unwrap();
            let mut input = self.binary_input.lock().unwrap();
            if self.session.ui_handler.connected() && let Ok(sender) = self.sender() {
                // 通道关闭时，远端会按会话释放输入。
                if input.release(&sender).is_err() {
                    hbb_common::log::trace!("Input channel closed during disconnect");
                }
            }
            if self.session.ui_handler.begin_stop() {
                self.pending_connect.cancel();
            }
            self.session.ui_handler.clear_video();
            drop(self.video.lock().unwrap().take());
            // 网络已经关闭时，接收方已经完成退出。
            self.send_command(Data::Close).ok();
        }
        if let Some(task) = self.task.lock().unwrap().take() {
            if task.join().is_err() {
                self.session.ui_handler.finished();
            }
        }
    }

    pub(crate) fn stats(&self) -> Value {
        self.session.ui_handler.stats()
    }

    pub(crate) fn set_video_callback(&self, callback: Option<VideoCallback>, data: usize) {
        let _commands = self.commands.lock().unwrap();
        if self.video.lock().unwrap().is_some() {
            self.session.ui_handler.set_video(callback, data);
        }
    }

    pub(crate) fn set_fps(&self, fps: u32) -> Command {
        let fps = i32::try_from(fps).map_err(|_| INVALID)?;
        if fps <= 0 {
            return Err(INVALID);
        }
        self.command(|| {
            self.require_video()?;
            self.session.set_custom_fps(fps);
            Ok(())
        })
    }

    pub(crate) fn switch_display(&self, index: u32) -> Command {
        let index = usize::try_from(index).map_err(|_| INVALID)?;
        self.command(|| {
            self.require_video()?;
            self.session.ui_handler.check_display(index)?;
            self.session.switch_display(index as i32);
            Ok(())
        })
    }

    pub(crate) fn set_privacy_mode(&self, enabled: bool) -> Command {
        self.command(|| {
            self.require_control()?;
            if !self.session.is_privacy_mode_supported() {
                return Err(UNAVAILABLE);
            }
            self.session.toggle_privacy_mode(String::new(), enabled);
            Ok(())
        })
    }

    pub(crate) fn set_audio_mute(&self, muted: bool) -> Command {
        self.command(|| {
            self.require_video()?;
            const DISABLE_AUDIO: &str = "disable-audio";
            if self.session.get_toggle_option(DISABLE_AUDIO.to_owned()) != muted {
                self.session.toggle_option(DISABLE_AUDIO.to_owned());
            }
            Ok(())
        })
    }

    pub(crate) fn send_sas(&self) -> Command {
        self.command(|| {
            self.require_control()?;
            if !self
                .session
                .lc
                .read()
                .unwrap()
                .peer_info
                .as_ref()
                .is_some_and(|info| info.sas_enabled)
            {
                return Err(UNAVAILABLE);
            }
            self.session.ctrl_alt_del();
            Ok(())
        })
    }

    pub(crate) fn send_input(&self, input: &str) -> Command {
        self.apply_input(Input::parse(input)?)
    }

    pub(crate) fn send_input_events(&self, events: &[KfrRdInputEvent]) -> Command {
        let mut input = self.binary_input.lock().unwrap();
        let keyboard = self.session.server_keyboard_enabled.read().unwrap();
        if self.mode != Mode::Control || !self.session.ui_handler.connected() || !*keyboard {
            return Err(UNAVAILABLE);
        }
        let sender = self.session.sender.read().unwrap();
        input.send(events, &self.session, sender.as_ref().ok_or(UNAVAILABLE)?)
    }

    pub(crate) fn set_clipboard(&self, text: String) -> Command {
        self.apply_input(Input::ClipboardText { text })
    }

    fn apply_input(&self, input: Input) -> Command {
        self.command(|| {
            self.require_control()?;
            input.send(&self.session, &self.sender()?)
        })
    }

    pub(crate) fn send_files(&self, paths: &str) -> Command {
        if paths.len() > 64 * 1024 {
            return Err(INVALID);
        }
        let paths: Vec<String> = serde_json::from_str(paths).map_err(|_| INVALID)?;
        if paths.is_empty() || paths.len() > 64 {
            return Err(INVALID);
        }
        self.command(|| {
            self.require_files()?;
            let directory = self.session.get_option("remote_dir".to_owned());
            let separator = self.session.get_path_sep(true);
            let jobs = paths
                .into_iter()
                .map(|path| {
                    let source = Path::new(&path);
                    if !source.is_absolute() || path.contains('\0') {
                        return Err(INVALID);
                    }
                    let name = source
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or(INVALID)?;
                    if name.contains(['/', '\\', ':']) {
                        return Err(INVALID);
                    }
                    let dest = if directory.is_empty() {
                        name.to_owned()
                    } else {
                        format!(
                            "{}{separator}{name}",
                            directory.trim_end_matches(['/', '\\'])
                        )
                    };
                    Ok((path, dest))
                })
                .collect::<Result<Vec<_>, i32>>()?;
            for (path, dest) in jobs {
                self.send_transfer(path, dest, false, false)?;
            }
            Ok(())
        })
    }

    fn command<T>(&self, work: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
        let _commands = self.commands.lock().unwrap();
        if self.session.ui_handler.ended() || self.sender()?.is_closed() {
            return Err(UNAVAILABLE);
        }
        work()
    }

    fn sender(&self) -> Result<mpsc::UnboundedSender<Data>, i32> {
        self.session.sender.read().unwrap().clone().ok_or(UNAVAILABLE)
    }

    fn require_files(&self) -> Command {
        if self.session.ui_handler.connected()
            && matches!(self.mode, Mode::Control | Mode::Files)
            && (self.mode == Mode::Files
                || *self.session.server_file_transfer_enabled.read().unwrap())
        {
            Ok(())
        } else {
            Err(UNAVAILABLE)
        }
    }

    fn send_transfer(
        &self,
        path: String,
        to: String,
        include_hidden: bool,
        is_remote: bool,
    ) -> Result<i32, i32> {
        let id = self.session.ui_handler.next_transfer();
        let command =
            Data::SendFiles((id, JobType::Generic, path, to, 0, include_hidden, is_remote));
        if self.send_command(command).is_err() {
            self.session.ui_handler.forget_transfer(id);
            return Err(UNAVAILABLE);
        }
        Ok(id)
    }

    fn require_video(&self) -> Command {
        if matches!(self.mode, Mode::Control | Mode::ViewOnly) {
            Ok(())
        } else {
            Err(UNAVAILABLE)
        }
    }

    fn require_control(&self) -> Command {
        if self.mode == Mode::Control
            && self.session.ui_handler.connected()
            && *self.session.server_keyboard_enabled.read().unwrap()
        {
            Ok(())
        } else {
            Err(UNAVAILABLE)
        }
    }
}

#[cfg(not(windows))]
fn video_target() -> Result<VideoEgressTarget, i32> {
    Ok(VideoEgressTarget::AnnexB)
}

#[cfg(windows)]
fn video_target() -> Result<VideoEgressTarget, i32> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|_| UNAVAILABLE)?;
    let adapter = unsafe { factory.EnumAdapters1(0) }.map_err(|_| UNAVAILABLE)?;
    let luid = unsafe { adapter.GetDesc1() }
        .map_err(|_| UNAVAILABLE)?
        .AdapterLuid;
    let adapter_luid = ((luid.HighPart as u32 as u64) << 32) | u64::from(luid.LowPart);
    Ok(VideoEgressTarget::D3d11 { adapter_luid })
}
