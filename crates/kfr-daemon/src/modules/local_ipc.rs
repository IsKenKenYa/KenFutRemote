//! Cross-platform OS-native local IPC server & client for `kfrd`:
//! - Windows: Named Pipe (`\\.\pipe\kfr-daemon`)
//! - macOS / Linux: Unix Domain Socket (`$XDG_RUNTIME_DIR/kfr-daemon.sock` or `$TMPDIR/kfr-daemon.sock`)
//! Wire framing: 4-byte big-endian length prefix (`<= 64 KiB`) + UTF-8 JSON-RPC request/response.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;

use super::lan_direct::{BootstrapError, BootstrapVerifier};

pub const MAX_IPC_FRAME_BYTES: usize = 64 * 1024;

#[cfg(windows)]
pub const DEFAULT_IPC_ENDPOINT: &str = r"\\.\pipe\kfr-daemon";

#[cfg(unix)]
pub fn default_ipc_endpoint() -> String {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
        && !dir.trim().is_empty()
    {
        return format!("{}/kfr-daemon.sock", dir.trim_end_matches('/'));
    }
    let tmp = std::env::temp_dir();
    tmp.join("kfr-daemon.sock").to_string_lossy().into_owned()
}

#[cfg(windows)]
pub fn default_ipc_endpoint() -> String {
    DEFAULT_IPC_ENDPOINT.to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DaemonIpcRequest {
    Status,
    SetPasscode { passcode: String },
    SetIncomingEnabled { enabled: bool },
    PollAuthorizedSessions,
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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonIpcResponse {
    pub ok: bool,
    pub status: Option<DaemonIpcStatus>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authorized_sessions: Vec<String>,
}

pub struct DaemonIpcState {
    pub bind_addr: SocketAddr,
    pub spki_sha256_hex: String,
    pub platform: String,
    pub cert_path: String,
    pub key_path: String,
    pub verifier: Arc<Mutex<BootstrapVerifier>>,
    pub authorized_sessions: Arc<Mutex<VecDeque<String>>>,
    pub shutdown: Arc<Notify>,
}

impl DaemonIpcState {
    pub fn snapshot(&self) -> DaemonIpcStatus {
        let incoming_enabled = self
            .verifier
            .lock()
            .map(|v| v.is_incoming_enabled())
            .unwrap_or(false);
        DaemonIpcStatus {
            running: true,
            pid: std::process::id(),
            platform: self.platform.clone(),
            bind_addr: self.bind_addr.to_string(),
            spki_sha256_hex: self.spki_sha256_hex.clone(),
            incoming_enabled,
            passcode_configured: true,
            cert_path: self.cert_path.clone(),
            key_path: self.key_path.clone(),
        }
    }

    pub fn handle(&self, req: DaemonIpcRequest) -> DaemonIpcResponse {
        match req {
            DaemonIpcRequest::Status => DaemonIpcResponse {
                ok: true,
                status: Some(self.snapshot()),
                error: None,
                authorized_sessions: Vec::new(),
            },
            DaemonIpcRequest::SetPasscode { passcode } => {
                let result = self
                    .verifier
                    .lock()
                    .map_err(|_| "passcode verifier unavailable".to_owned())
                    .and_then(|mut v| {
                        v.rotate_passcode(&passcode).map_err(|e| match e {
                            BootstrapError::InvalidPasscode => {
                                "passcode must contain exactly six ASCII digits".to_owned()
                            }
                            other => other.to_string(),
                        })
                    });
                match result {
                    Ok(()) => DaemonIpcResponse {
                        ok: true,
                        status: Some(self.snapshot()),
                        error: None,
                        authorized_sessions: Vec::new(),
                    },
                    Err(err) => DaemonIpcResponse {
                        ok: false,
                        status: Some(self.snapshot()),
                        error: Some(err),
                        authorized_sessions: Vec::new(),
                    },
                }
            }
            DaemonIpcRequest::SetIncomingEnabled { enabled } => {
                let result = self
                    .verifier
                    .lock()
                    .map_err(|_| "passcode verifier unavailable".to_owned())
                    .map(|mut v| v.set_incoming_enabled(enabled));
                match result {
                    Ok(()) => DaemonIpcResponse {
                        ok: true,
                        status: Some(self.snapshot()),
                        error: None,
                        authorized_sessions: Vec::new(),
                    },
                    Err(err) => DaemonIpcResponse {
                        ok: false,
                        status: None,
                        error: Some(err),
                        authorized_sessions: Vec::new(),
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
                }
            }
            DaemonIpcRequest::Shutdown => {
                let snap = self.snapshot();
                self.shutdown.notify_waiters();
                DaemonIpcResponse {
                    ok: true,
                    status: Some(snap),
                    error: None,
                    authorized_sessions: Vec::new(),
                }
            }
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
            Ok(req) => state.handle(req),
            Err(err) => DaemonIpcResponse {
                ok: false,
                status: None,
                error: Some(format!("invalid IPC request JSON: {err}")),
                authorized_sessions: Vec::new(),
            },
        },
        Err(err) => DaemonIpcResponse {
            ok: false,
            status: None,
            error: Some(format!("failed reading IPC frame: {err}")),
            authorized_sessions: Vec::new(),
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
                    handle_stream(connected, st).await;
                });
            }
        }
    }
    Ok(())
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
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));

    tracing::info!(socket = %endpoint, "local IPC Unix Domain Socket listening");
    let shutdown = Arc::clone(&state.shutdown);

    loop {
        tokio::select! {
            _ = shutdown.notified() => break,
            res = listener.accept() => {
                match res {
                    Ok((stream, _)) => {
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
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};

    use super::*;

    #[tokio::test]
    async fn local_ipc_round_trips_status_passcode_toggle_and_shutdown() {
        let unique = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        #[cfg(windows)]
        let endpoint = format!(r"\\.\pipe\kfr-daemon-test-{unique}");
        #[cfg(unix)]
        let endpoint = std::env::temp_dir()
            .join(format!("kfr-daemon-test-{unique}.sock"))
            .to_string_lossy()
            .into_owned();

        let verifier = Arc::new(Mutex::new(BootstrapVerifier::new("111111").unwrap()));
        let shutdown = Arc::new(Notify::new());
        let state = Arc::new(DaemonIpcState {
            bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 52888)),
            spki_sha256_hex: "aa".repeat(32),
            platform: "windows".into(),
            cert_path: String::new(),
            key_path: String::new(),
            verifier: Arc::clone(&verifier),
            authorized_sessions: Arc::new(Mutex::new(VecDeque::new())),
            shutdown: Arc::clone(&shutdown),
        });

        let ep_clone = endpoint.clone();
        let st_clone = Arc::clone(&state);
        let server_task = tokio::spawn(async move { serve_local_ipc(ep_clone, st_clone).await });

        // Brief yield so listener creates pipe/socket
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;

        // 1. Status
        let resp = call_local_ipc(&endpoint, &DaemonIpcRequest::Status)
            .await
            .unwrap();
        assert!(resp.ok);
        assert!(resp.status.unwrap().incoming_enabled);

        // 2. Rotate passcode via IPC
        let rot = call_local_ipc(
            &endpoint,
            &DaemonIpcRequest::SetPasscode {
                passcode: "654321".into(),
            },
        )
        .await
        .unwrap();
        assert!(rot.ok);
        assert!(verifier.lock().unwrap().verify("654321").is_ok());

        // 3. Reject invalid passcode
        let bad = call_local_ipc(
            &endpoint,
            &DaemonIpcRequest::SetPasscode {
                passcode: "abc".into(),
            },
        )
        .await
        .unwrap();
        assert!(!bad.ok);

        // 4. Disable incoming via IPC
        let off = call_local_ipc(
            &endpoint,
            &DaemonIpcRequest::SetIncomingEnabled { enabled: false },
        )
        .await
        .unwrap();
        assert!(off.ok);
        assert!(!off.status.unwrap().incoming_enabled);
        assert_eq!(
            verifier.lock().unwrap().verify("654321"),
            Err(BootstrapError::IncomingDisabled)
        );

        // 5. Shutdown via IPC
        let bye = call_local_ipc(&endpoint, &DaemonIpcRequest::Shutdown)
            .await
            .unwrap();
        assert!(bye.ok);
        server_task.await.unwrap().unwrap();
    }
}
