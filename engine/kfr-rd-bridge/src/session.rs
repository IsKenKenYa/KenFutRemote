use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use base::fs::JobType;
use hbb_common::{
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
    assembly::PreferredEngine,
    config::{LIFECYCLE, STATE},
    ffi::{INVALID, UNAVAILABLE, VideoCallback, boundary},
    input::{BinaryInput, Input, KfrRdInputEvent},
    multiproto::settings::StreamSettings,
    rpc::validate_peer,
    session_ui::{MAX_RECONNECT_ATTEMPTS, SessionUi},
};

#[path = "session_commands.rs"]
mod commands;
mod moonlight;
mod settings;
#[cfg(test)]
pub(crate) use moonlight::{StartError, next_recovery_attempt, rustdesk_after_moonlight_failure, stream_config as moonlight_stream_config};
pub(crate) use settings::{set_preferred_codec, set_stream_preset, update_stream_settings};

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

type Command = Result<(), i32>;

pub(crate) struct Connection {
    session: Session<SessionUi>,
    mode: Mode,
    task: Mutex<Option<JoinHandle<()>>>,
    video: Mutex<Option<VideoEgressRegistration>>,
    commands: Mutex<()>,
    binary_input: Mutex<BinaryInput>,
    moonlight: moonlight::SharedSession,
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
    let moonlight = moonlight::SharedSession::default();
    let moonlight_worker = moonlight.clone();
    let assembly = bridge.assembly.clone();
    let engine = PreferredEngine::get();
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
                runtime.block_on(async {
                    if matches!(mode, Mode::Control | Mode::ViewOnly) && engine != PreferredEngine::Rustdesk {
                        const MAX_MOONLIGHT_RECOVERIES: u32 = 2;
                        let moonlight_muted = Arc::new(AtomicBool::new(
                            active.get_toggle_option("disable-audio".to_owned()),
                        ));
                        let mut attempt = 0u32;
                        let mut recovering = false;
                        let mut fallback_to_rustdesk = false;
                        loop {
                            let Err(error) = moonlight::run(
                                &active,
                                &id,
                                assembly.clone(),
                                &moonlight_worker,
                                moonlight_muted.clone(),
                                &stop_connect,
                            )
                            .await else {
                                return;
                            };
                            if stop_connect.is_cancelled() || ui.ended() {
                                return;
                            }
                            if let Some(next_attempt) = moonlight::next_recovery_attempt(
                                error.midstream,
                                recovering,
                                attempt,
                                MAX_MOONLIGHT_RECOVERIES,
                            ) {
                                recovering = true;
                                attempt = next_attempt;
                                if !ui.reconnecting_with_max(attempt, MAX_MOONLIGHT_RECOVERIES, &error.detail) {
                                    return;
                                }
                                tokio::select! {
                                    biased;
                                    _ = stop_connect.cancelled() => return,
                                    _ = tokio::time::sleep(Duration::from_secs(u64::from(attempt))) => {}
                                }
                                continue;
                            }
                            if moonlight::rustdesk_after_moonlight_failure(&ui, engine, error) {
                                // 回退至 RustDesk 前把 Moonlight 会话内静音状态同步进 LoginConfig，避免解除静音。
                                let muted = moonlight_muted.load(Ordering::Relaxed);
                                sync_rustdesk_mute(&active, muted);
                                fallback_to_rustdesk = true;
                            }
                            break;
                        }
                        if !fallback_to_rustdesk {
                            return;
                        }
                    }
                    if !stop_connect.is_cancelled() {
                        run_connection(active, id, password, sender, receiver, stop_connect).await;
                    }
                });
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
            moonlight,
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

impl Connection {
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
            if self.session.ui_handler.begin_stop() || self.moonlight.lock().unwrap().is_some() {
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
        if let Some(active) = self.moonlight.lock().unwrap().as_ref() {
            self.require_video()?;
            active.set_audio_mute(muted);
            sync_rustdesk_mute(&self.session, muted);
            return Ok(());
        }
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
        let keyboard = self.session.server_keyboard_enabled.read().unwrap();
        if self.mode != Mode::Control || !self.session.ui_handler.connected() || !*keyboard {
            return Err(UNAVAILABLE);
        }
        if let Some(active) = self.moonlight.lock().unwrap().as_mut() {
            return active.send_events(events);
        }
        let mut input = self.binary_input.lock().unwrap();
        let sender = self.session.sender.read().unwrap();
        input.send(events, &self.session, sender.as_ref().ok_or(UNAVAILABLE)?)
    }

    pub(crate) fn set_clipboard(&self, text: String) -> Command {
        self.apply_input(Input::ClipboardText { text })
    }

    pub(crate) fn set_clipboard_image(&self, png_bytes: Vec<u8>) -> Command {
        self.apply_input(Input::ClipboardImage { png_bytes })
    }

    fn apply_input(&self, input: Input) -> Command {
        if let Some(active) = self.moonlight.lock().unwrap().as_mut() {
            self.require_control()?;
            return active.send_json(input);
        }
        self.command(|| {
            self.require_control()?;
            input.send(&self.session, &self.sender()?)
        })
    }

    fn command<T>(&self, work: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
        let _commands = self.commands.lock().unwrap();
        if self.session.ui_handler.ended() || self.moonlight.lock().unwrap().is_some() || self.sender()?.is_closed() {
            return Err(UNAVAILABLE);
        }
        work()
    }

    pub(crate) fn send_gamepad(&self, event: kfr_moonlight::GamepadEvent) -> Command {
        self.require_control()?;
        self.moonlight.lock().unwrap().as_ref().ok_or(UNAVAILABLE)?.send_gamepad(event)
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

pub(crate) fn sync_rustdesk_mute(session: &Session<SessionUi>, muted: bool) {
    const DISABLE_AUDIO: &str = "disable-audio";
    if session.get_toggle_option(DISABLE_AUDIO.to_owned()) != muted {
        let _ = session.lc.write().unwrap().toggle_option(DISABLE_AUDIO.to_owned());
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
