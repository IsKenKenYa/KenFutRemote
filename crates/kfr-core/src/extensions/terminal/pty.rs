// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0)
// Adapted from RustDesk (src/server/terminal_service.rs, commit e78e6ab, AGPL-3.0).

//! 跨平台真实 PTY（Unix `openpty` / Windows `ConPTY`）与持久化会话保活管理。

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::{Duration, Instant};

use kfr_protocol::extensions::sidecar::{TerminalExit, TerminalOpenRequest, TerminalResize};

use super::{KFR_IN_MUX_ENV, TerminalError, TerminalSession, TerminalState};

/// 断线重连后默认回放的历史输出缓冲上限（8 KiB，与 RustDesk `DEFAULT_RECONNECT_BUFFER_BYTES` 一致）。
pub const DEFAULT_RECONNECT_BUFFER_BYTES: usize = 8 * 1024;
/// 单个持久终端允许缓存的最大输出字节数（1 MiB）。
const MAX_OUTPUT_BUFFER_BYTES: usize = 1024 * 1024;
/// 同时保活的持久终端上限。
const MAX_PERSISTENT_SESSIONS: usize = 64;
/// 默认空闲回收时间（1 小时）。
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(3600);

/// 解析当前平台默认交互式 Shell 路径。
pub fn default_shell() -> String {
    #[cfg(windows)]
    {
        if let Ok(comspec) = std::env::var("COMSPEC")
            && !comspec.trim().is_empty()
        {
            return comspec;
        }
        "cmd.exe".to_owned()
    }
    #[cfg(unix)]
    {
        if let Ok(shell) = std::env::var("SHELL")
            && !shell.trim().is_empty()
            && std::path::Path::new(&shell).exists()
        {
            return shell;
        }
        for candidate in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
            if std::path::Path::new(candidate).exists() {
                return candidate.to_owned();
            }
        }
        "/bin/sh".to_owned()
    }
}

/// 终端回放环形缓冲，支持客户端断线重连后恢复上下文。
#[derive(Debug)]
struct ReplayRingBuffer {
    buf: VecDeque<u8>,
    capacity: usize,
}

impl ReplayRingBuffer {
    fn new(capacity: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(capacity.min(DEFAULT_RECONNECT_BUFFER_BYTES)),
            capacity: capacity.clamp(1024, MAX_OUTPUT_BUFFER_BYTES),
        }
    }

    fn push(&mut self, data: &[u8]) {
        if data.len() >= self.capacity {
            self.buf.clear();
            self.buf
                .extend(&data[data.len().saturating_sub(self.capacity)..]);
            return;
        }
        let overflow = self.buf.len().saturating_add(data.len()).saturating_sub(self.capacity);
        if overflow > 0 {
            self.buf.drain(..overflow);
        }
        self.buf.extend(data);
    }

    fn snapshot_tail(&self, max_bytes: usize) -> Vec<u8> {
        let len = self.buf.len();
        let take = len.min(max_bytes);
        let skip = len - take;
        self.buf.iter().skip(skip).copied().collect()
    }
}

/// 启动真 PTY 的可选配置。
#[derive(Clone, Debug)]
pub struct PtySpawnConfig {
    pub request: TerminalOpenRequest,
    /// 可选指定程序；为空时使用当前平台默认 Shell。
    pub program: Option<String>,
    /// 传递给程序的参数。
    pub args: Vec<String>,
    /// 供测试或调用方覆盖的 `KFR_IN_MUX` 环境变量值。
    pub inherited_mux_env: Option<String>,
}

impl PtySpawnConfig {
    pub fn default_shell(session_id: impl Into<String>, cols: u16, rows: u16) -> Self {
        Self {
            request: TerminalOpenRequest {
                session_id: session_id.into(),
                cols,
                rows,
                allow_nested: false,
            },
            program: None,
            args: Vec::new(),
            inherited_mux_env: std::env::var(KFR_IN_MUX_ENV).ok(),
        }
    }
}

/// 真 PTY 后端句柄抽象（Unix `openpty` / Windows `ConPTY`）。
trait PtyBackend: Send {
    fn write_input(&mut self, data: &[u8]) -> io::Result<usize>;
    fn resize(&mut self, dims: TerminalResize) -> io::Result<()>;
    fn try_wait(&mut self) -> io::Result<Option<i32>>;
    fn terminate(&mut self) -> io::Result<()>;
}

/// 绑定真实操作系统 PTY 的交互式终端会话。
pub struct PtySession {
    state_machine: TerminalSession,
    backend: Box<dyn PtyBackend>,
    output_rx: Receiver<Vec<u8>>,
    replay: Arc<Mutex<ReplayRingBuffer>>,
    alive: Arc<AtomicBool>,
    last_activity: Instant,
}

impl PtySession {
    /// 启动真实 PTY 子进程并开始异步采集输出。
    pub fn spawn(config: PtySpawnConfig) -> Result<Self, PtyError> {
        let state_machine = TerminalSession::open(
            config.request.clone(),
            config.inherited_mux_env.as_deref(),
        )?;
        let program = config
            .program
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(default_shell);
        let replay = Arc::new(Mutex::new(ReplayRingBuffer::new(
            DEFAULT_RECONNECT_BUFFER_BYTES * 8,
        )));
        let alive = Arc::new(AtomicBool::new(true));
        let (output_tx, output_rx) = mpsc::sync_channel::<Vec<u8>>(256);

        let backend = platform::spawn_backend(
            &program,
            &config.args,
            state_machine.dimensions(),
            output_tx,
            Arc::clone(&replay),
            Arc::clone(&alive),
        )?;

        Ok(Self {
            state_machine,
            backend,
            output_rx,
            replay,
            alive,
            last_activity: Instant::now(),
        })
    }

    pub fn session_id(&self) -> &str {
        self.state_machine.session_id()
    }

    pub fn dimensions(&self) -> TerminalResize {
        self.state_machine.dimensions()
    }

    pub fn state(&self) -> TerminalState {
        self.state_machine.state()
    }

    pub fn write_input(&mut self, data: &[u8]) -> Result<usize, PtyError> {
        if self.state_machine.state() != TerminalState::Open {
            return Err(PtyError::State(TerminalError::NotOpen));
        }
        self.last_activity = Instant::now();
        Ok(self.backend.write_input(data)?)
    }

    /// 调整 PTY 尺寸；重连恢复时可调用 `trigger_redraw_resize` 触发两阶段 SIGWINCH 重绘。
    pub fn resize(&mut self, dims: TerminalResize) -> Result<(), PtyError> {
        self.state_machine.resize(dims)?;
        self.backend.resize(dims)?;
        self.last_activity = Instant::now();
        Ok(())
    }

    /// 两阶段尺寸微调，触发远端 TUI 程序重绘（源自 RustDesk `SigwinchPhase` 思路）。
    pub fn trigger_redraw_resize(&mut self) -> Result<(), PtyError> {
        let current = self.dimensions();
        let temp_rows = if current.rows > 1 {
            current.rows - 1
        } else {
            current.rows + 1
        };
        let temp = TerminalResize {
            cols: current.cols,
            rows: temp_rows,
        };
        self.backend.resize(temp)?;
        self.backend.resize(current)?;
        Ok(())
    }

    /// 非阻塞读取当前已到达的所有 PTY 输出块。
    pub fn drain_output(&mut self) -> Vec<u8> {
        let mut combined = Vec::new();
        loop {
            match self.output_rx.try_recv() {
                Ok(chunk) => {
                    self.last_activity = Instant::now();
                    combined.extend_from_slice(&chunk);
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        combined
    }

    /// 阻塞等待一小段时间读取输出（供 CLI 与集成测试使用）。
    pub fn read_output_timeout(&mut self, timeout: Duration) -> Vec<u8> {
        let mut out = self.drain_output();
        if !out.is_empty() {
            return out;
        }
        if let Ok(chunk) = self.output_rx.recv_timeout(timeout) {
            self.last_activity = Instant::now();
            out.extend_from_slice(&chunk);
            out.extend_from_slice(&self.drain_output());
        }
        out
    }

    /// 获取断线重连历史回放缓冲。
    pub fn reconnect_replay(&self, max_bytes: usize) -> Vec<u8> {
        self.replay
            .lock()
            .expect("pty replay buffer lock poisoned")
            .snapshot_tail(max_bytes)
    }

    /// 轮询子进程是否已退出并同步更新状态机。
    pub fn poll_exit(&mut self) -> Result<Option<TerminalExit>, PtyError> {
        if let TerminalState::Exited(exit) = self.state_machine.state() {
            return Ok(Some(exit));
        }
        if let Some(code) = self.backend.try_wait()? {
            let exit = TerminalExit { code };
            self.state_machine.exit(exit);
            self.alive.store(false, Ordering::Relaxed);
            return Ok(Some(exit));
        }
        Ok(None)
    }

    pub fn close(&mut self) -> Result<(), PtyError> {
        self.state_machine.close();
        self.alive.store(false, Ordering::Relaxed);
        self.backend.terminate()?;
        let _ = self.poll_exit();
        Ok(())
    }

    pub fn idle_elapsed(&self) -> Duration {
        self.last_activity.elapsed()
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        let _ = self.backend.terminate();
    }
}

/// 持久化 PTY 会话管理器：支持按 `session_id` 重连回放与空闲清理。
pub struct PersistentPtyRegistry {
    sessions: HashMap<String, PtySession>,
    idle_timeout: Duration,
}

impl Default for PersistentPtyRegistry {
    fn default() -> Self {
        Self::new(DEFAULT_IDLE_TIMEOUT)
    }
}

impl PersistentPtyRegistry {
    pub fn new(idle_timeout: Duration) -> Self {
        Self {
            sessions: HashMap::new(),
            idle_timeout,
        }
    }

    pub fn open_or_attach(
        &mut self,
        config: PtySpawnConfig,
    ) -> Result<(&mut PtySession, Vec<u8>), PtyError> {
        self.reap_idle_and_exited();
        let id = config.request.session_id.clone();
        if self.sessions.contains_key(&id) {
            let session = self
                .sessions
                .get_mut(&id)
                .ok_or(PtyError::SessionNotFound)?;
            let replay = session.reconnect_replay(DEFAULT_RECONNECT_BUFFER_BYTES);
            let _ = session.trigger_redraw_resize();
            return Ok((session, replay));
        }
        if self.sessions.len() >= MAX_PERSISTENT_SESSIONS {
            return Err(PtyError::CapacityReached(MAX_PERSISTENT_SESSIONS));
        }
        let session = PtySession::spawn(config)?;
        self.sessions.insert(id.clone(), session);
        let session = self
            .sessions
            .get_mut(&id)
            .ok_or(PtyError::SessionNotFound)?;
        Ok((session, Vec::new()))
    }

    pub fn get_mut(&mut self, session_id: &str) -> Option<&mut PtySession> {
        self.sessions.get_mut(session_id)
    }

    pub fn close(&mut self, session_id: &str) -> bool {
        if let Some(mut session) = self.sessions.remove(session_id) {
            let _ = session.close();
            return true;
        }
        false
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn reap_idle_and_exited(&mut self) -> usize {
        let timeout = self.idle_timeout;
        let stale_ids: Vec<String> = self
            .sessions
            .iter_mut()
            .filter_map(|(id, session)| {
                let exited = matches!(session.poll_exit(), Ok(Some(_)));
                if exited || session.idle_elapsed() >= timeout {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect();
        let removed = stale_ids.len();
        for id in stale_ids {
            self.sessions.remove(&id);
        }
        removed
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    #[error(transparent)]
    State(#[from] TerminalError),
    #[error("PTY I/O 失败: {0}")]
    Io(#[from] io::Error),
    #[error("持久终端会话数量已达上限 ({0})")]
    CapacityReached(usize),
    #[error("终端会话不存在")]
    SessionNotFound,
}

#[cfg(unix)]
mod platform {
    use std::ffi::c_int;
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::fd::{FromRawFd, RawFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    };
    use std::thread;

    use kfr_protocol::extensions::sidecar::TerminalResize;

    use super::{KFR_IN_MUX_ENV, PtyBackend, ReplayRingBuffer};

    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }

    #[cfg(target_os = "macos")]
    const TIOCSWINSZ: std::ffi::c_ulong = 0x8008_7467;
    #[cfg(target_os = "macos")]
    const TIOCSCTTY: std::ffi::c_ulong = 0x2000_7461;

    #[cfg(target_os = "linux")]
    const TIOCSWINSZ: std::ffi::c_ulong = 0x5414;
    #[cfg(target_os = "linux")]
    const TIOCSCTTY: std::ffi::c_ulong = 0x540E;

    #[cfg_attr(target_os = "linux", link(name = "util"))]
    unsafe extern "C" {
        fn openpty(
            amaster: *mut c_int,
            aslave: *mut c_int,
            name: *mut std::ffi::c_char,
            termp: *const std::ffi::c_void,
            winp: *const Winsize,
        ) -> c_int;
        fn ioctl(fd: c_int, request: std::ffi::c_ulong, ...) -> c_int;
        fn setsid() -> c_int;
        fn dup(fd: c_int) -> c_int;
        fn close(fd: c_int) -> c_int;
    }

    pub(super) struct UnixPtyBackend {
        master_write: File,
        master_fd: RawFd,
        child: Child,
    }

    impl PtyBackend for UnixPtyBackend {
        fn write_input(&mut self, data: &[u8]) -> io::Result<usize> {
            self.master_write.write(data)
        }

        fn resize(&mut self, dims: TerminalResize) -> io::Result<()> {
            let ws = Winsize {
                ws_row: dims.rows,
                ws_col: dims.cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let rc = unsafe { ioctl(self.master_fd, TIOCSWINSZ, &ws) };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            Ok(self.child.try_wait()?.map(|status| status.code().unwrap_or(-1)))
        }

        fn terminate(&mut self) -> io::Result<()> {
            let _ = self.child.kill();
            let _ = self.child.try_wait();
            Ok(())
        }
    }

    pub(super) fn spawn_backend(
        program: &str,
        args: &[String],
        dims: TerminalResize,
        output_tx: SyncSender<Vec<u8>>,
        replay: Arc<Mutex<ReplayRingBuffer>>,
        alive: Arc<AtomicBool>,
    ) -> io::Result<Box<dyn PtyBackend>> {
        let ws = Winsize {
            ws_row: dims.rows,
            ws_col: dims.cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let mut master: c_int = -1;
        let mut slave: c_int = -1;
        let rc = unsafe {
            openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &ws,
            )
        };
        if rc != 0 || master < 0 || slave < 0 {
            return Err(io::Error::last_os_error());
        }

        let slave_in = unsafe { dup(slave) };
        let slave_out = unsafe { dup(slave) };
        let slave_err = unsafe { dup(slave) };
        if slave_in < 0 || slave_out < 0 || slave_err < 0 {
            unsafe {
                if slave_in >= 0 { close(slave_in); }
                if slave_out >= 0 { close(slave_out); }
                if slave_err >= 0 { close(slave_err); }
                close(master);
                close(slave);
            }
            return Err(io::Error::last_os_error());
        }

        let mut cmd = Command::new(program);
        cmd.args(args)
            .env("TERM", "xterm-256color")
            .env(KFR_IN_MUX_ENV, "1")
            .stdin(unsafe { Stdio::from_raw_fd(slave_in) })
            .stdout(unsafe { Stdio::from_raw_fd(slave_out) })
            .stderr(unsafe { Stdio::from_raw_fd(slave_err) });

        // 子进程建立新会话并把 slave 绑定为控制终端，确保 Ctrl+C、作业控制与 SIGWINCH 正常传递。
        let slave_for_child = slave;
        let master_for_child = master;
        unsafe {
            cmd.pre_exec(move || {
                close(master_for_child);
                if setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                let _ = ioctl(slave_for_child, TIOCSCTTY, 0 as c_int);
                close(slave_for_child);
                Ok(())
            });
        }

        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                unsafe {
                    close(master);
                    close(slave);
                }
                return Err(err);
            }
        };
        unsafe { close(slave) };

        let reader_fd = unsafe { dup(master) };
        if reader_fd < 0 {
            unsafe { close(master) };
            return Err(io::Error::last_os_error());
        }
        let mut master_read = unsafe { File::from_raw_fd(reader_fd) };
        let master_write = unsafe { File::from_raw_fd(master) };

        thread::Builder::new()
            .name("kfr-pty-reader".to_owned())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while alive.load(Ordering::Relaxed) {
                    match master_read.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = buf[..n].to_vec();
                            replay
                                .lock()
                                .expect("pty replay lock poisoned")
                                .push(&chunk);
                            let _ = output_tx.try_send(chunk);
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                alive.store(false, Ordering::Relaxed);
            })?;

        Ok(Box::new(UnixPtyBackend {
            master_write,
            master_fd: master,
            child,
        }))
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::ptr::{null, null_mut};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    };
    use std::thread;

    use kfr_protocol::extensions::sidecar::TerminalResize;

    use super::{PtyBackend, ReplayRingBuffer};

    type Handle = *mut c_void;
    type Hpcon = *mut c_void;
    type Hresult = i32;
    type Bool = i32;

    const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
    const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;
    const STILL_ACTIVE: u32 = 259;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Coord {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: Handle,
        h_std_output: Handle,
        h_std_error: Handle,
    }

    #[repr(C)]
    struct StartupInfoExW {
        startup_info: StartupInfoW,
        lp_attribute_list: *mut c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: Handle,
        h_thread: Handle,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreatePipe(
            h_read_pipe: *mut Handle,
            h_write_pipe: *mut Handle,
            lp_pipe_attributes: *const c_void,
            n_size: u32,
        ) -> Bool;
        fn CreatePseudoConsole(
            size: Coord,
            h_input: Handle,
            h_output: Handle,
            dw_flags: u32,
            ph_pc: *mut Hpcon,
        ) -> Hresult;
        fn ResizePseudoConsole(h_pc: Hpcon, size: Coord) -> Hresult;
        fn ClosePseudoConsole(h_pc: Hpcon);
        fn InitializeProcThreadAttributeList(
            lp_attribute_list: *mut c_void,
            dw_attribute_count: u32,
            dw_flags: u32,
            lp_size: *mut usize,
        ) -> Bool;
        fn UpdateProcThreadAttribute(
            lp_attribute_list: *mut c_void,
            dw_flags: u32,
            attribute: usize,
            lp_value: *mut c_void,
            cb_size: usize,
            lp_previous_value: *mut c_void,
            lp_return_size: *mut usize,
        ) -> Bool;
        fn DeleteProcThreadAttributeList(lp_attribute_list: *mut c_void);
        fn CreateProcessW(
            lp_application_name: *const u16,
            lp_command_line: *mut u16,
            lp_process_attributes: *const c_void,
            lp_thread_attributes: *const c_void,
            b_inherit_handles: Bool,
            dw_creation_flags: u32,
            lp_environment: *const c_void,
            lp_current_directory: *const u16,
            lp_startup_info: *const StartupInfoExW,
            lp_process_information: *mut ProcessInformation,
        ) -> Bool;
        fn GetExitCodeProcess(h_process: Handle, lp_exit_code: *mut u32) -> Bool;
        fn TerminateProcess(h_process: Handle, u_exit_code: u32) -> Bool;
        fn CloseHandle(h_object: Handle) -> Bool;
    }

    pub(super) struct WindowsConPtyBackend {
        hpcon: Hpcon,
        write_pipe: File,
        process_handle: Handle,
    }

    // SAFETY: Win32 ConPTY 句柄与进程句柄受外层独占 `&mut self` 访问保护。
    unsafe impl Send for WindowsConPtyBackend {}

    impl PtyBackend for WindowsConPtyBackend {
        fn write_input(&mut self, data: &[u8]) -> io::Result<usize> {
            self.write_pipe.write(data)
        }

        fn resize(&mut self, dims: TerminalResize) -> io::Result<()> {
            let coord = Coord {
                x: dims.cols as i16,
                y: dims.rows as i16,
            };
            let hr = unsafe { ResizePseudoConsole(self.hpcon, coord) };
            if hr < 0 {
                return Err(io::Error::from_raw_os_error(hr));
            }
            Ok(())
        }

        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            let mut code: u32 = 0;
            let ok = unsafe { GetExitCodeProcess(self.process_handle, &mut code) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if code == STILL_ACTIVE {
                Ok(None)
            } else {
                Ok(Some(code as i32))
            }
        }

        fn terminate(&mut self) -> io::Result<()> {
            unsafe {
                let _ = TerminateProcess(self.process_handle, 1);
            }
            Ok(())
        }
    }

    impl Drop for WindowsConPtyBackend {
        fn drop(&mut self) {
            unsafe {
                ClosePseudoConsole(self.hpcon);
                if !self.process_handle.is_null() {
                    CloseHandle(self.process_handle);
                    self.process_handle = null_mut();
                }
            }
        }
    }

    pub(super) fn spawn_backend(
        program: &str,
        args: &[String],
        dims: TerminalResize,
        output_tx: SyncSender<Vec<u8>>,
        replay: Arc<Mutex<ReplayRingBuffer>>,
        alive: Arc<AtomicBool>,
    ) -> io::Result<Box<dyn PtyBackend>> {
        let mut pty_in_read: Handle = null_mut();
        let mut pty_in_write: Handle = null_mut();
        let mut pty_out_read: Handle = null_mut();
        let mut pty_out_write: Handle = null_mut();

        if unsafe { CreatePipe(&mut pty_in_read, &mut pty_in_write, null(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { CreatePipe(&mut pty_out_read, &mut pty_out_write, null(), 0) } == 0 {
            unsafe {
                CloseHandle(pty_in_read);
                CloseHandle(pty_in_write);
            }
            return Err(io::Error::last_os_error());
        }

        let mut hpcon: Hpcon = null_mut();
        let coord = Coord {
            x: dims.cols as i16,
            y: dims.rows as i16,
        };
        let hr = unsafe { CreatePseudoConsole(coord, pty_in_read, pty_out_write, 0, &mut hpcon) };
        unsafe {
            CloseHandle(pty_in_read);
            CloseHandle(pty_out_write);
        }
        if hr < 0 || hpcon.is_null() {
            unsafe {
                CloseHandle(pty_in_write);
                CloseHandle(pty_out_read);
            }
            return Err(io::Error::from_raw_os_error(hr));
        }

        let mut attr_size: usize = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut attr_size);
        }
        let mut attr_buf = vec![0u8; attr_size.max(64)];
        if unsafe {
            InitializeProcThreadAttributeList(attr_buf.as_mut_ptr().cast(), 1, 0, &mut attr_size)
        } == 0
        {
            unsafe {
                ClosePseudoConsole(hpcon);
                CloseHandle(pty_in_write);
                CloseHandle(pty_out_read);
            }
            return Err(io::Error::last_os_error());
        }

        if unsafe {
            UpdateProcThreadAttribute(
                attr_buf.as_mut_ptr().cast(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                hpcon,
                std::mem::size_of::<Hpcon>(),
                null_mut(),
                null_mut(),
            )
        } == 0
        {
            unsafe {
                DeleteProcThreadAttributeList(attr_buf.as_mut_ptr().cast());
                ClosePseudoConsole(hpcon);
                CloseHandle(pty_in_write);
                CloseHandle(pty_out_read);
            }
            return Err(io::Error::last_os_error());
        }

        const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
        let mut si: StartupInfoExW = unsafe { std::mem::zeroed() };
        si.startup_info.cb = std::mem::size_of::<StartupInfoExW>() as u32;
        // 强制子进程绑定到 ConPTY 而非继承父进程的重定向管道句柄。
        si.startup_info.dw_flags = STARTF_USESTDHANDLES;
        si.lp_attribute_list = attr_buf.as_mut_ptr().cast();

        let mut cmdline = program.to_owned();
        for arg in args {
            cmdline.push(' ');
            cmdline.push_str(arg);
        }
        let mut wide_cmd: Vec<u16> = std::ffi::OsStr::new(&cmdline)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut pi: ProcessInformation = unsafe { std::mem::zeroed() };

        let ok = unsafe {
            CreateProcessW(
                null(),
                wide_cmd.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT,
                null(),
                null(),
                &si,
                &mut pi,
            )
        };
        unsafe {
            DeleteProcThreadAttributeList(attr_buf.as_mut_ptr().cast());
        }
        if ok == 0 {
            let err = io::Error::last_os_error();
            unsafe {
                ClosePseudoConsole(hpcon);
                CloseHandle(pty_in_write);
                CloseHandle(pty_out_read);
            }
            return Err(err);
        }
        unsafe {
            CloseHandle(pi.h_thread);
        }

        let mut read_pipe = unsafe { File::from_raw_handle(pty_out_read) };
        let write_pipe = unsafe { File::from_raw_handle(pty_in_write) };
        thread::Builder::new()
            .name("kfr-conpty-reader".to_owned())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while alive.load(Ordering::Relaxed) {
                    match read_pipe.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = buf[..n].to_vec();
                            replay
                                .lock()
                                .expect("pty replay lock poisoned")
                                .push(&chunk);
                            let _ = output_tx.try_send(chunk);
                        }
                        Err(_) => break,
                    }
                }
                alive.store(false, Ordering::Relaxed);
            })?;

        Ok(Box::new(WindowsConPtyBackend {
            hpcon,
            write_pipe,
            process_handle: pi.h_process,
        }))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn real_unix_pty_runs_command_resizes_and_replays_on_reconnect() {
        let mut registry = PersistentPtyRegistry::new(Duration::from_secs(60));
        let cfg = PtySpawnConfig {
            request: TerminalOpenRequest {
                session_id: "pty-test-1".to_owned(),
                cols: 80,
                rows: 24,
                allow_nested: true,
            },
            program: Some("/bin/sh".to_owned()),
            args: Vec::new(),
            inherited_mux_env: None,
        };

        let (session, initial_replay) = registry.open_or_attach(cfg.clone()).unwrap();
        assert!(initial_replay.is_empty());
        session.resize(TerminalResize { cols: 120, rows: 40 }).unwrap();
        assert_eq!(session.dimensions(), TerminalResize { cols: 120, rows: 40 });

        session.write_input(b"echo KFR_PTY_REAL_OK\n").unwrap();
        let mut captured = String::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !captured.contains("KFR_PTY_REAL_OK") {
            let chunk = session.read_output_timeout(Duration::from_millis(120));
            captured.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(
            captured.contains("KFR_PTY_REAL_OK"),
            "expected PTY output to contain marker, got: {captured:?}"
        );

        // 模拟断线重连：再次 open_or_attach 同一个 session_id 应回放历史输出。
        let (reattached, replay) = registry.open_or_attach(cfg).unwrap();
        let replay_text = String::from_utf8_lossy(&replay);
        assert!(
            replay_text.contains("KFR_PTY_REAL_OK"),
            "expected reconnect replay buffer to contain marker, got: {replay_text:?}"
        );
        reattached.write_input(b"exit 0\n").unwrap();
        assert!(registry.close("pty-test-1"));
        assert!(registry.is_empty());
    }
}
