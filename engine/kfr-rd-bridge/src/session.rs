use std::{
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

use base::fs::JobType;
use hbb_common::{
    rendezvous_proto::ConnType, tokio::sync::mpsc, tokio_util::sync::CancellationToken,
};
use librustdesk::{
    Data, Session, VideoEgressRegistration, VideoEgressTarget, register_video_egress,
    run_embedded_session,
};
use serde_json::Value;

use crate::{
    config::{LIFECYCLE, STATE},
    ffi::{INVALID, UNAVAILABLE, VideoCallback, boundary},
    input::Input,
    rpc::validate_peer,
    session_ui::SessionUi,
};

#[path = "session_commands.rs"]
mod commands;

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

type Command = Result<(), i32>;

pub(crate) struct Connection {
    session: Session<SessionUi>,
    mode: Mode,
    sender: mpsc::UnboundedSender<Data>,
    task: Mutex<Option<JoinHandle<()>>>,
    video: Mutex<Option<VideoEgressRegistration>>,
    commands: Mutex<()>,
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
    let effective_password = if password.is_empty() {
        crate::api::same_account_secret().unwrap_or_default()
    } else {
        password.to_owned()
    };
    let session = Session {
        ui_handler: ui.clone(),
        password: effective_password,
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
        if mode == Mode::ViewOnly {
            login.set_session_view_only();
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
    let round = session.connection_round_state.lock().unwrap().new_round();
    let active = session.clone();
    let tx = sender.clone();
    let pending_connect = CancellationToken::new();
    let stop_connect = pending_connect.clone();
    // 开源 hbbs (rustdesk-server) 不实现 Pro 专属的 TCP KeyExchange，传入 HTTP API token 会触发
    // client.rs 的 legacy_secure 等待 18 秒超时；此处置空，端到端仍由 signed_id_pk + key 加密。
    let token = String::new();
    crate::diagnostics::record_event(
        hbb_common::log::Level::Info,
        "kfr_rd_bridge::session",
        format!(
            "session_connect handle={handle} peer={id} mode={mode:?} explicit_pwd={} same_account_auth={}",
            !password.is_empty(),
            password.is_empty() && !session.password.is_empty(),
        ),
    );
    ui.state("connecting");
    let task = thread::Builder::new()
        .name(format!("kfr-rd-session-{handle}"))
        .spawn(move || {
            boundary((), || {
                run_embedded_session(active, round, tx, receiver, token, stop_connect)
            });
            ui.finished();
        })
        .map_err(|_| UNAVAILABLE)?;
    bridge.sessions.insert(
        handle,
        Arc::new(Connection {
            session,
            mode,
            sender,
            task: Mutex::new(Some(task)),
            video: Mutex::new(video),
            commands: Mutex::new(()),
            pending_connect,
        }),
    );
    Ok(handle)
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
            if self.session.ui_handler.begin_stop() {
                self.pending_connect.cancel();
            }
            self.session.ui_handler.clear_video();
            drop(self.video.lock().unwrap().take());
            // 网络已经关闭时，接收方已经完成退出。
            self.sender.send(Data::Close).ok();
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
        let input = Input::parse(input)?;
        self.command(|| {
            self.require_control()?;
            input.send(&self.session)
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
        if self.sender.is_closed() || self.session.ui_handler.ended() {
            return Err(UNAVAILABLE);
        }
        work()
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
        if self.sender.send(command).is_err() {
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
