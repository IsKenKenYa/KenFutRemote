//! Cross-platform OS-native local IPC server & client for `kfrd`:
//! - Windows: Named Pipe (`\\.\pipe\kfr-daemon`)
//! - macOS / Linux: Unix Domain Socket (`$XDG_RUNTIME_DIR/kfr-daemon.sock` or `$TMPDIR/kfr-daemon.sock`)
//!
//! Wire framing: 4-byte big-endian length prefix (`<= 64 KiB`) + UTF-8 JSON-RPC request/response.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use kfr_core::unified::{auth::AssistCodePolicy, host::KfrCoreHostHandle};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;

use super::lan_direct::BootstrapVerifier;

pub mod host_controls;
pub use host_controls::DaemonHostControls;

pub const MAX_IPC_FRAME_BYTES: usize = 64 * 1024;

#[cfg(windows)]
pub const DEFAULT_IPC_ENDPOINT: &str = kfr_core::local_ipc_client::DEFAULT_IPC_ENDPOINT;

pub fn default_ipc_endpoint() -> String {
    kfr_core::local_ipc_client::default_ipc_endpoint()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DaemonIpcRequest {
    Status,
    SetPasscode { passcode: String },
    SetIncomingEnabled { enabled: bool },
    PollAuthorizedSessions,
    DesktopStatus,
    SendSas,
    VirtualDisplayCapability,
    AttachVirtualDisplay {
        width: u32,
        height: u32,
        refresh_hz: u16,
        #[serde(default)]
        hidpi: bool,
    },
    DetachVirtualDisplay { id: u32 },
    SetPrivacyScreen {
        enabled: bool,
        #[serde(default)]
        block_local_input: bool,
    },
    SessionDisconnected,
    DesktopLocked,
    EmergencyHotkey,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonIpcStatus {
    pub running: bool,
    pub pid: u32,
    pub platform: String,
    pub bind_addr: String,
    pub spki_sha256_hex: String,
    pub incoming_enabled: bool,
    pub passcode_configured: bool,
    #[serde(default)]
    pub cert_path: String,
    #[serde(default)]
    pub key_path: String,
    #[serde(default)]
    pub unified_host_ready: bool,
    #[serde(default)]
    pub port_owned_by_desktop: bool,
    #[serde(default)]
    pub no_capture_source: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonIpcResponse {
    pub ok: bool,
    pub status: Option<DaemonIpcStatus>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authorized_sessions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
}

pub struct DaemonIpcState {
    pub bind_addr: SocketAddr,
    pub spki_sha256_hex: String,
    pub platform: String,
    pub cert_path: String,
    pub key_path: String,
    pub host: DaemonHost,
    pub authorized_sessions: Arc<Mutex<VecDeque<String>>>,
    pub controls: Arc<DaemonHostControls>,
    pub shutdown: Arc<Notify>,
}

pub enum DaemonHost {
    Bootstrap(Arc<Mutex<BootstrapVerifier>>),
    Unified(Box<Mutex<Option<KfrCoreHostHandle>>>),
    PortOwnedByDesktop,
}

impl DaemonHost {
    fn update(&self, passcode: Option<&str>, enabled: Option<bool>) -> Result<()> {
        match self {
            Self::Bootstrap(verifier) => {
                let mut v = verifier.lock().map_err(|_| anyhow::anyhow!("passcode verifier unavailable"))?;
                if let Some(code) = passcode {
                    v.rotate_passcode(code)?;
                }
                if let Some(enabled) = enabled {
                    v.set_incoming_enabled(enabled);
                }
                Ok(())
            }
            Self::Unified(host) => {
                if let Some(code) = passcode {
                    ensure!(kfr_core::unified::auth::is_valid_six_digits(code), "passcode must contain exactly six ASCII digits");
                }
                let guard = host.lock().map_err(|_| anyhow::anyhow!("host lock poisoned"))?;
                let host = guard.as_ref().context("unified host stopped")?;
                let status = host.status();
                host.set_assist_config(enabled.unwrap_or(status.allow_remote_assist), status.allow_unattended_paired, AssistCodePolicy::TempOnly, passcode, None)
            }
            Self::PortOwnedByDesktop => anyhow::bail!("port_owned_by_desktop"),
        }
    }
}

impl DaemonIpcState {
    pub fn snapshot(&self) -> DaemonIpcStatus {
        let (incoming_enabled, unified_host_ready) = match &self.host {
            DaemonHost::Bootstrap(v) => (v.lock().map(|v| v.is_incoming_enabled()).unwrap_or(false), false),
            DaemonHost::Unified(host) => host.lock().ok().and_then(|h| h.as_ref().map(|h| (h.status().allow_remote_assist, true))).unwrap_or((false, false)),
            DaemonHost::PortOwnedByDesktop => (false, false),
        };
        DaemonIpcStatus {
            running: true,
            pid: std::process::id(),
            platform: self.platform.clone(),
            bind_addr: self.bind_addr.to_string(),
            spki_sha256_hex: self.spki_sha256_hex.clone(),
            incoming_enabled,
            passcode_configured: !matches!(&self.host, DaemonHost::PortOwnedByDesktop),
            cert_path: self.cert_path.clone(),
            key_path: self.key_path.clone(),
            unified_host_ready,
            port_owned_by_desktop: matches!(&self.host, DaemonHost::PortOwnedByDesktop),
            no_capture_source: unified_host_ready,
        }
    }

    pub fn handle(&self, req: DaemonIpcRequest) -> DaemonIpcResponse {
        match req {
            DaemonIpcRequest::Status => DaemonIpcResponse {
                ok: true,
                status: Some(self.snapshot()),
                error: None,
                authorized_sessions: Vec::new(),
                payload: None,
            },
            DaemonIpcRequest::SetPasscode { passcode } => {
                let result = self.host.update(Some(&passcode), None);
                match result {
                    Ok(()) => DaemonIpcResponse {
                        ok: true,
                        status: Some(self.snapshot()),
                        error: None,
                        authorized_sessions: Vec::new(),
                        payload: None,
                    },
                    Err(err) => DaemonIpcResponse {
                        ok: false,
                        status: Some(self.snapshot()),
                        error: Some(err.to_string()),
                        authorized_sessions: Vec::new(),
                        payload: None,
                    },
                }
            }
            DaemonIpcRequest::SetIncomingEnabled { enabled } => {
                let result = self.host.update(None, Some(enabled));
                match result {
                    Ok(()) => DaemonIpcResponse {
                        ok: true,
                        status: Some(self.snapshot()),
                        error: None,
                        authorized_sessions: Vec::new(),
                        payload: None,
                    },
                    Err(err) => DaemonIpcResponse {
                        ok: false,
                        status: None,
                        error: Some(err.to_string()),
                        authorized_sessions: Vec::new(),
                        payload: None,
                    },
                }
            }
            DaemonIpcRequest::PollAuthorizedSessions => {
                let drained = self
                    .authorized_sessions
                    .lock()
                    .map(|mut q| q.drain(..).collect::<Vec<_>>())
                    .unwrap_or_default();
                DaemonIpcResponse {
                    ok: true,
                    status: Some(self.snapshot()),
                    error: None,
                    authorized_sessions: drained,
                    payload: None,
                }
            }
            DaemonIpcRequest::DesktopStatus => self.payload_response(self.controls.desktop_status()),
            DaemonIpcRequest::SendSas => self.payload_response(self.controls.send_sas()),
            DaemonIpcRequest::VirtualDisplayCapability => {
                self.payload_response(self.controls.virtual_display_capability())
            }
            DaemonIpcRequest::AttachVirtualDisplay {
                width,
                height,
                refresh_hz,
                hidpi,
            } => self.payload_response(
                self.controls
                    .attach_virtual_display(width, height, refresh_hz, hidpi),
            ),
            DaemonIpcRequest::DetachVirtualDisplay { id } => {
                self.payload_response(self.controls.detach_virtual_display(id))
            }
            DaemonIpcRequest::SetPrivacyScreen {
                enabled,
                block_local_input,
            } => self.payload_response(
                self.controls.set_privacy_screen(enabled, block_local_input),
            ),
            DaemonIpcRequest::SessionDisconnected => {
                self.payload_response(self.controls.on_session_disconnect())
            }
            DaemonIpcRequest::DesktopLocked => {
                self.payload_response(self.controls.on_desktop_locked())
            }
            DaemonIpcRequest::EmergencyHotkey => {
                self.payload_response(self.controls.on_emergency_hotkey())
            }
            DaemonIpcRequest::Shutdown => {
                self.controls.recover_all_on_shutdown();
                let snap = self.snapshot();
                self.shutdown.notify_waiters();
                DaemonIpcResponse {
                    ok: true,
                    status: Some(snap),
                    error: None,
                    authorized_sessions: Vec::new(),
                    payload: None,
                }
            }
        }
    }

    fn payload_response(&self, result: std::result::Result<serde_json::Value, String>) -> DaemonIpcResponse {
        match result {
            Ok(payload) => DaemonIpcResponse {
                ok: true,
                status: Some(self.snapshot()),
                error: None,
                authorized_sessions: Vec::new(),
                payload: Some(payload),
            },
            Err(err) => DaemonIpcResponse {
                ok: false,
                status: Some(self.snapshot()),
                error: Some(err),
                authorized_sessions: Vec::new(),
                payload: None,
            },
        }
    }
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    ensure!(
        len > 0 && len <= MAX_IPC_FRAME_BYTES,
        "IPC frame length {len} out of bounds"
    );
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    Ok(payload)
}

async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, payload: &[u8]) -> Result<()> {
    ensure!(
        payload.len() <= MAX_IPC_FRAME_BYTES,
        "IPC response exceeds maximum size"
    );
    let len = (payload.len() as u32).to_be_bytes();
    writer.write_all(&len).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

async fn handle_stream<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S, state: Arc<DaemonIpcState>) {
    let response = match read_frame(&mut stream).await {
        Ok(bytes) => match serde_json::from_slice::<DaemonIpcRequest>(&bytes) {
            Ok(req) => {
                // 虚拟显示器退场等待与 Windows 隐私屏线程同步可能阻塞，移至 blocking 线程池避免阻塞 Tokio 工作线程。
                let state_for_blocking = Arc::clone(&state);
                match tokio::task::spawn_blocking(move || state_for_blocking.handle(req)).await {
                    Ok(resp) => resp,
                    Err(err) => DaemonIpcResponse {
                        ok: false,
                        status: None,
                        error: Some(format!("IPC worker task failed: {err}")),
                        authorized_sessions: Vec::new(),
                        payload: None,
                    },
                }
            }
            Err(err) => DaemonIpcResponse {
                ok: false,
                status: None,
                error: Some(format!("invalid IPC request JSON: {err}")),
                authorized_sessions: Vec::new(),
                payload: None,
            },
        },
        Err(err) => DaemonIpcResponse {
            ok: false,
            status: None,
            error: Some(format!("failed reading IPC frame: {err}")),
            authorized_sessions: Vec::new(),
            payload: None,
        },
    };
    if let Ok(encoded) = serde_json::to_vec(&response) {
        let _ = write_frame(&mut stream, &encoded).await;
    }
}

/// Serves OS-native local IPC requests until `state.shutdown` is notified.
/// Sets an explicit Windows SDDL security descriptor (`SY` + `BA` + `IU` GRGW) so when
/// running as an elevated SYSTEM service, the interactive desktop user UI can still connect.
#[cfg(windows)]
pub async fn serve_local_ipc(endpoint: String, state: Arc<DaemonIpcState>) -> Result<()> {
    use std::ffi::c_void;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_sd: *const u16,
            sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
        fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    }

    fn create_secured_pipe(endpoint: &str, first: bool) -> Result<NamedPipeServer> {
        let mut opts = ServerOptions::new();
        opts.first_pipe_instance(first).reject_remote_clients(true);

        // Allow SYSTEM, Builtin Administrators, and Interactive local user Read/Write (blocks remote/network).
        let sddl: Vec<u16> = "D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)(A;;GRGW;;;IU)\0"
            .encode_utf16()
            .collect();
        let mut sd_ptr: *mut c_void = std::ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1, // SDDL_REVISION_1
                &mut sd_ptr,
                std::ptr::null_mut(),
            )
        };
        if ok != 0 && !sd_ptr.is_null() {
            let mut sa = SecurityAttributes {
                n_length: std::mem::size_of::<SecurityAttributes>() as u32,
                lp_security_descriptor: sd_ptr,
                b_inherit_handle: 0,
            };
            let res = unsafe {
                opts.create_with_security_attributes_raw(endpoint, (&mut sa as *mut SecurityAttributes).cast())
            };
            unsafe { LocalFree(sd_ptr) };
            return res.with_context(|| format!("creating secured Windows Named Pipe {endpoint}"));
        }

        opts.create(endpoint)
            .with_context(|| format!("creating Windows Named Pipe {endpoint}"))
    }

    let mut server = create_secured_pipe(&endpoint, true)?;

    tracing::info!(pipe = %endpoint, "local IPC Named Pipe listening");
    let shutdown = Arc::clone(&state.shutdown);

    loop {
        tokio::select! {
            _ = shutdown.notified() => break,
            res = server.connect() => {
                if let Err(err) = res {
                    tracing::warn!(%err, "Named Pipe connect error");
                    continue;
                }
                let connected = server;
                server = create_secured_pipe(&endpoint, false)?;
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    if !verify_windows_pipe_client(&connected) {
                        tracing::warn!("rejected unauthorized Windows Named Pipe IPC client");
                        return;
                    }
                    handle_stream(connected, st).await;
                });
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn verify_windows_pipe_client(server: &tokio::net::windows::named_pipe::NamedPipeServer) -> bool {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetNamedPipeClientProcessId(pipe: *mut std::ffi::c_void, client_pid: *mut u32) -> i32;
        fn ProcessIdToSessionId(dw_process_id: u32, p_session_id: *mut u32) -> i32;
        fn WTSGetActiveConsoleSessionId() -> u32;
    }
    let mut pid: u32 = 0;
    if unsafe { GetNamedPipeClientProcessId(server.as_raw_handle(), &mut pid) } == 0 || pid == 0 {
        return false;
    }
    let mut client_session: u32 = u32::MAX;
    if unsafe { ProcessIdToSessionId(pid, &mut client_session) } == 0 {
        return false;
    }
    let console_session = unsafe { WTSGetActiveConsoleSessionId() };
    // 仅允许当前物理控制台交互会话或 Session 0 系统服务进程调用本地 IPC，拦截其他多用户/RDP 会话。
    client_session == 0 || (console_session != u32::MAX && client_session == console_session)
}

/// Serves OS-native local IPC requests over a Unix Domain Socket until `state.shutdown` is notified.
#[cfg(unix)]
pub async fn serve_local_ipc(endpoint: String, state: Arc<DaemonIpcState>) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::{UnixListener, UnixStream};

    let path = std::path::Path::new(&endpoint);
    if path.exists() {
        // Refuse to unlink a socket owned by an actively listening daemon.
        if UnixStream::connect(path).await.is_ok() {
            anyhow::bail!("another kfrd local IPC listener is already active at {endpoint}");
        }
        let _ = std::fs::remove_file(path);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(path)
        .with_context(|| format!("binding Unix Domain Socket {endpoint}"))?;
    // macOS 共享路径允许控制台交互用户连接，再由连接级 `LOCAL_PEERCRED` 严格校验 UID。
    #[cfg(target_os = "macos")]
    let mode = 0o666;
    #[cfg(not(target_os = "macos"))]
    let mode = 0o600;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));

    tracing::info!(socket = %endpoint, "local IPC Unix Domain Socket listening");
    let shutdown = Arc::clone(&state.shutdown);

    loop {
        tokio::select! {
            _ = shutdown.notified() => break,
            res = listener.accept() => {
                match res {
                    Ok((stream, _)) => {
                        if !verify_unix_peer_uid(&stream) {
                            tracing::warn!("rejected unauthorized Unix IPC peer");
                            continue;
                        }
                        let st = Arc::clone(&state);
                        tokio::spawn(async move {
                            handle_stream(stream, st).await;
                        });
                    }
                    Err(err) => {
                        tracing::warn!(%err, "Unix socket accept error");
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(path);
    Ok(())
}

#[cfg(unix)]
fn verify_unix_peer_uid(stream: &tokio::net::UnixStream) -> bool {
    let Ok(cred) = stream.peer_cred() else {
        return false;
    };
    let peer_uid = cred.uid();
    let self_uid = unsafe {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        geteuid()
    };
    if peer_uid == 0 || peer_uid == self_uid {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata("/dev/console")
            && peer_uid == meta.uid()
        {
            return true;
        }
    }
    false
}

/// Sends a single length-prefixed JSON-RPC request to the local `kfrd` IPC endpoint.
#[cfg(windows)]
pub async fn call_local_ipc(endpoint: &str, request: &DaemonIpcRequest) -> Result<DaemonIpcResponse> {
    use tokio::net::windows::named_pipe::ClientOptions;

    let mut client = ClientOptions::new()
        .open(endpoint)
        .with_context(|| format!("connecting to Windows Named Pipe {endpoint}"))?;
    let bytes = serde_json::to_vec(request)?;
    write_frame(&mut client, &bytes).await?;
    let reply = read_frame(&mut client).await?;
    Ok(serde_json::from_slice(&reply)?)
}

#[cfg(unix)]
pub async fn call_local_ipc(endpoint: &str, request: &DaemonIpcRequest) -> Result<DaemonIpcResponse> {
    use tokio::net::UnixStream;

    let mut client = UnixStream::connect(endpoint)
        .await
        .with_context(|| format!("connecting to Unix Domain Socket {endpoint}"))?;
    let bytes = serde_json::to_vec(request)?;
    write_frame(&mut client, &bytes).await?;
    let reply = read_frame(&mut client).await?;
    Ok(serde_json::from_slice(&reply)?)
}

#[cfg(test)]
mod tests;
