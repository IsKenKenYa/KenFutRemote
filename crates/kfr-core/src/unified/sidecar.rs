//! Single-port (`:52888`) Sidecar (`kfr-sidecar-v1`) & PortForward (`kfr-portfwd-v1`)
//! host dispatchers and SPKI-pinned QUIC client dialers.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use kfr_protocol::extensions::media::SessionPermissions;
use kfr_protocol::extensions::sidecar::{
    PORT_FORWARD_ALPN, PortForwardOpen, PortForwardRule, PortForwardStatus, SIDECAR_ALPN,
    SidecarFsEntry, SidecarRequest, SidecarResponse, SidecarRootVolume, TerminalOpenRequest,
    TerminalResize, TerminalStreamFrame,
};
use quinn::{Connection, Endpoint, RecvStream, SendStream, crypto::rustls::QuicClientConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error as TlsError, SignatureScheme};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{self, AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::timeout;

use crate::extensions::clipboard::materializer;
use crate::extensions::file_transfer::browser;
use crate::extensions::port_forward::{PortForwardRegistry, validate_rule};
use crate::extensions::terminal::pty::{PtySession, PtySpawnConfig};
use crate::store::{decode_hex_fixed, spki_sha256};

use super::media::{MediaHostContext, media_runtime, media_transport_config};

const MAX_SIDECAR_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_READ_CHUNK_BYTES: u32 = 256 * 1024;
const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(15);

/// Per-host mutable state for Sidecar clipboard materialization (isolated per session).
pub(crate) struct SidecarHostState {
    materializers: Mutex<HashMap<String, materializer::ClipboardFileMaterializer>>,
    staging_root: PathBuf,
}

impl SidecarHostState {
    pub(crate) fn new(staging_root: PathBuf) -> Self {
        Self {
            materializers: Mutex::new(HashMap::new()),
            staging_root,
        }
    }

    pub(crate) fn remove_session(&self, session_id: &str) {
        if let Ok(mut map) = self.materializers.lock() {
            map.remove(session_id);
        }
    }
}

fn authorize_sidecar_session(
    media: &MediaHostContext,
    session_id: &str,
    required: SessionPermissions,
) -> std::result::Result<(), (&'static str, &'static str)> {
    if session_id.trim().is_empty() {
        return Err(("unauthorized", "missing session_id"));
    }
    let now = Instant::now();
    // 仅信任已完成身份认证的 sidecar_sessions，禁止回退到尚未完成验签的 media.authorized。
    let mut map = media
        .sidecar_sessions
        .lock()
        .map_err(|_| ("internal", "session map lock poisoned"))?;
    map.retain(|_, s| s.expires > now);
    let Some(entry) = map.get_mut(session_id) else {
        return Err(("unauthorized", "session_id not authorized or expired"));
    };
    let effective = entry.max_permissions.clamp_to(media.gate.snapshot());
    if !effective.grants(required) {
        return Err(("permission_denied", "required session permission not granted"));
    }
    // 授权通过后再滑动续期，且保留晚于 300 秒的原到期时间，避免缩短已签发的长会话有效期。
    entry.expires = entry.expires.max(now + Duration::from_secs(300));
    Ok(())
}

/// 拦截对本机 KenFutRemote 身份私钥目录（`identity/`）的远程文件读写访问。
fn is_forbidden_identity_path(path: &Path) -> bool {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| {
        path.parent()
            .and_then(|p| std::fs::canonicalize(p).ok())
            .map(|p| match path.file_name() {
                Some(name) => p.join(name),
                None => p,
            })
            .unwrap_or_else(|| path.to_path_buf())
    });
    let id_dir = crate::store::default_data_root().join("identity");
    let id_canon = std::fs::canonicalize(&id_dir).unwrap_or(id_dir);
    if resolved.starts_with(&id_canon) {
        return true;
    }
    let comps: Vec<String> = resolved
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    comps
        .windows(2)
        .any(|w| w[0] == "kenfutremote" && w[1] == "identity")
}

/// Host handler for `SIDECAR_ALPN` (`kfr-sidecar-v1`) on the unified `:52888` endpoint.
pub(crate) async fn handle_sidecar_connection(conn: Connection, media: Arc<MediaHostContext>) {
    loop {
        let stream = tokio::select! {
            _ = conn.closed() => break,
            bi = conn.accept_bi() => match bi {
                Ok(pair) => pair,
                Err(_) => break,
            },
        };
        let media = Arc::clone(&media);
        let conn_clone = conn.clone();
        tokio::spawn(async move {
            let _ = handle_sidecar_stream(conn_clone, stream.0, stream.1, &media).await;
        });
    }
}

async fn handle_sidecar_stream(
    conn: Connection,
    mut send: SendStream,
    recv: RecvStream,
    media: &MediaHostContext,
) -> Result<()> {
    let mut reader = BufReader::new(recv);
    let req: SidecarRequest = timeout(
        STREAM_IO_TIMEOUT,
        read_json_line(&mut reader, MAX_SIDECAR_LINE_BYTES),
    )
    .await
    .context("sidecar request timed out")??;

    match req {
        SidecarRequest::FsListRoots { session_id } => {
            if let Err((code, msg)) =
                authorize_sidecar_session(media, &session_id, SessionPermissions::FILE_TRANSFER)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            let volumes = tokio::task::spawn_blocking(browser::list_root_volumes)
                .await
                .context("list_root_volumes panicked")?
                .into_iter()
                .map(|v| SidecarRootVolume {
                    label: v.label,
                    path: v.path,
                })
                .collect();
            write_json_line(&mut send, &SidecarResponse::Roots { volumes }).await?;
            let _ = send.finish();
        }
        SidecarRequest::FsListDir {
            session_id,
            path,
            include_hidden,
        } => {
            if let Err((code, msg)) =
                authorize_sidecar_session(media, &session_id, SessionPermissions::FILE_TRANSFER)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            let dir_path = PathBuf::from(&path);
            let res = tokio::task::spawn_blocking(move || -> std::result::Result<Vec<SidecarFsEntry>, (&'static str, String)> {
                if is_forbidden_identity_path(&dir_path) {
                    return Err((
                        "permission_denied",
                        "listing KenFutRemote identity key directory is forbidden".to_owned(),
                    ));
                }
                let entries = browser::list_directory(&dir_path, include_hidden)
                    .map_err(|err| ("io_error", err.to_string()))?;
                Ok(entries
                    .into_iter()
                    .filter(|e| !is_forbidden_identity_path(Path::new(&e.path)))
                    .map(|e| SidecarFsEntry {
                        name: e.name,
                        path: e.path,
                        is_dir: e.is_dir,
                        is_symlink: e.is_symlink,
                        size_bytes: e.size_bytes,
                        modified_unix_secs: e.modified_unix_secs,
                    })
                    .collect())
            })
            .await
            .context("list_directory panicked")?;
            match res {
                Ok(wire) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::DirEntries {
                            path,
                            entries: wire,
                        },
                    )
                    .await?;
                }
                Err((code, message)) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::Error {
                            code: code.to_owned(),
                            message,
                        },
                    )
                    .await?;
                }
            }
            let _ = send.finish();
        }
        SidecarRequest::FsReadChunk {
            session_id,
            path,
            offset,
            length,
        } => {
            if let Err((code, msg)) =
                authorize_sidecar_session(media, &session_id, SessionPermissions::FILE_TRANSFER)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            let chunk_len = length.clamp(1, MAX_READ_CHUNK_BYTES);
            let file_path = PathBuf::from(&path);
            if is_forbidden_identity_path(&file_path) {
                return send_error_and_finish(
                    &mut send,
                    "permission_denied",
                    "access to KenFutRemote identity key directory is forbidden",
                )
                .await;
            }
            let res = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
                let total_bytes = std::fs::metadata(&file_path)?.len();
                let chunk = browser::read_file_chunk(&file_path, offset, chunk_len)?;
                let eof = offset.saturating_add(chunk.data.len() as u64) >= total_bytes
                    || chunk.data.is_empty();
                Ok((chunk, total_bytes, eof))
            })
            .await
            .context("read_file_chunk panicked")?;
            match res {
                Ok((chunk, total_bytes, eof)) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::FileChunk {
                            chunk,
                            total_bytes,
                            eof,
                        },
                    )
                    .await?;
                }
                Err(err) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::Error {
                            code: "io_error".to_owned(),
                            message: err.to_string(),
                        },
                    )
                    .await?;
                }
            }
            let _ = send.finish();
        }
        SidecarRequest::FsWriteChunk {
            session_id,
            path,
            offset,
            data,
            truncate,
        } => {
            if let Err((code, msg)) =
                authorize_sidecar_session(media, &session_id, SessionPermissions::FILE_TRANSFER)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            let file_path = PathBuf::from(&path);
            if is_forbidden_identity_path(&file_path) {
                return send_error_and_finish(
                    &mut send,
                    "permission_denied",
                    "writing to KenFutRemote identity key directory is forbidden",
                )
                .await;
            }
            let res = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
                if let Some(parent) = file_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)?;
                }
                let mut opts = OpenOptions::new();
                opts.create(true).write(true);
                if truncate && offset == 0 {
                    opts.truncate(true);
                }
                let mut file = opts.open(&file_path)?;
                file.seek(SeekFrom::Start(offset))?;
                file.write_all(&data)?;
                file.flush()?;
                Ok(data.len() as u64)
            })
            .await
            .context("write_file_chunk panicked")?;
            match res {
                Ok(bytes_written) => {
                    write_json_line(&mut send, &SidecarResponse::WriteAck { bytes_written })
                        .await?;
                }
                Err(err) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::Error {
                            code: "io_error".to_owned(),
                            message: err.to_string(),
                        },
                    )
                    .await?;
                }
            }
            let _ = send.finish();
        }
        SidecarRequest::ClipboardStage { session_id, offer } => {
            if let Err((code, msg)) =
                authorize_sidecar_session(media, &session_id, SessionPermissions::CLIPBOARD)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            let state = Arc::clone(&media.sidecar_state);
            let sid = session_id.clone();
            let res = tokio::task::spawn_blocking(move || {
                let mut guard = state
                    .materializers
                    .lock()
                    .map_err(|_| anyhow!("materializer lock poisoned"))?;
                let mat = guard.entry(sid.clone()).or_insert_with(|| {
                    materializer::ClipboardFileMaterializer::new(
                        sid,
                        state.staging_root.clone(),
                    )
                });
                let marker = mat.publish_remote_offer(offer)?;
                Ok::<_, anyhow::Error>(marker.map(|m| (m.revision, m.marker_path)))
            })
            .await
            .context("clipboard stage panicked")?;
            match res {
                Ok(Some((revision, marker_path))) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::ClipboardStaged {
                            revision,
                            marker_path: Some(marker_path.to_string_lossy().into_owned()),
                        },
                    )
                    .await?;
                }
                Ok(None) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::ClipboardStaged {
                            revision: 0,
                            marker_path: None,
                        },
                    )
                    .await?;
                }
                Err(err) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::Error {
                            code: "clipboard_error".to_owned(),
                            message: err.to_string(),
                        },
                    )
                    .await?;
                }
            }
            let _ = send.finish();
        }
        SidecarRequest::ClipboardMaterialize {
            session_id,
            pull,
            data,
            target_dir,
        } => {
            if let Err((code, msg)) =
                authorize_sidecar_session(media, &session_id, SessionPermissions::CLIPBOARD)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            let state = Arc::clone(&media.sidecar_state);
            let sid = session_id.clone();
            let _ignored_remote_dir = target_dir;
            let res = tokio::task::spawn_blocking(move || {
                let mut guard = state
                    .materializers
                    .lock()
                    .map_err(|_| anyhow!("materializer lock poisoned"))?;
                let mat = guard
                    .get_mut(&sid)
                    .ok_or_else(|| anyhow!("no active clipboard offer staged for session"))?;
                let relative_path = mat
                    .active_marker()
                    .and_then(|m| m.files.iter().find(|f| f.file_id == pull.file_id))
                    .map(|f| f.relative_path.clone())
                    .ok_or_else(|| anyhow!("file_id not found in active clipboard offer"))?;
                // 严禁信任远端传入的任意写入目录，统一落入被控端受控的会话暂存子目录。
                let safe_dest = state.staging_root.join(format!("received-{sid}"));
                let active_pull = match mat.clipboard_mut().request_file(pull.file_id)? {
                    Some(req) => req,
                    None => pull,
                };
                let final_path = mat.materialize_file(
                    &active_pull,
                    &safe_dest,
                    &relative_path,
                    &data,
                )?;
                Ok::<_, anyhow::Error>(final_path)
            })
            .await
            .context("clipboard materialize panicked")?;
            match res {
                Ok(final_path) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::ClipboardMaterialized {
                            final_path: final_path.to_string_lossy().into_owned(),
                        },
                    )
                    .await?;
                }
                Err(err) => {
                    write_json_line(
                        &mut send,
                        &SidecarResponse::Error {
                            code: "clipboard_error".to_owned(),
                            message: err.to_string(),
                        },
                    )
                    .await?;
                }
            }
            let _ = send.finish();
        }
        SidecarRequest::TerminalOpen {
            session_id,
            request,
        } => {
            if let Err((code, msg)) =
                authorize_sidecar_session(media, &session_id, SessionPermissions::INPUT)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            serve_remote_pty(conn, send, reader, request, media, &session_id).await?;
        }
    }
    Ok(())
}

async fn serve_remote_pty(
    conn: Connection,
    mut send: SendStream,
    mut reader: BufReader<RecvStream>,
    request: TerminalOpenRequest,
    media: &MediaHostContext,
    auth_session_id: &str,
) -> Result<()> {
    let cols = request.cols;
    let rows = request.rows;
    let session_id = request.session_id.clone();
    let pty = tokio::task::spawn_blocking(move || {
        PtySession::spawn(PtySpawnConfig {
            request,
            program: None,
            args: Vec::new(),
            inherited_mux_env: None,
        })
    })
    .await
    .context("pty spawn panicked")?;

    let mut pty = match pty {
        Ok(p) => p,
        Err(err) => {
            return send_error_and_finish(&mut send, "pty_spawn_failed", &err.to_string()).await;
        }
    };

    write_json_line(
        &mut send,
        &SidecarResponse::TerminalReady {
            session_id,
            cols,
            rows,
        },
    )
    .await?;

    let (in_tx, mut in_rx) = mpsc::channel::<TerminalStreamFrame>(64);
    let (out_tx, mut out_rx) = mpsc::channel::<TerminalStreamFrame>(128);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_pty = Arc::clone(&stop_flag);

    let pty_thread = std::thread::spawn(move || {
        while !stop_pty.load(Ordering::Acquire) {
            while let Ok(frame) = in_rx.try_recv() {
                match frame {
                    TerminalStreamFrame::Input { data } => {
                        let _ = pty.write_input(&data);
                    }
                    TerminalStreamFrame::Resize(dims) => {
                        let _ = pty.resize(dims);
                    }
                    TerminalStreamFrame::Close => {
                        stop_pty.store(true, Ordering::Release);
                        break;
                    }
                    _ => {}
                }
            }
            let out = pty.read_output_timeout(Duration::from_millis(25));
            if !out.is_empty()
                && out_tx
                    .blocking_send(TerminalStreamFrame::Output(
                        kfr_protocol::extensions::sidecar::TerminalOutput { data: out },
                    ))
                    .is_err()
            {
                break;
            }
            if let Ok(Some(exit)) = pty.poll_exit() {
                let tail = pty.drain_output();
                if !tail.is_empty() {
                    let _ = out_tx.blocking_send(TerminalStreamFrame::Output(
                        kfr_protocol::extensions::sidecar::TerminalOutput { data: tail },
                    ));
                }
                let _ = out_tx.blocking_send(TerminalStreamFrame::Exit(exit));
                break;
            }
        }
        let _ = pty.close();
    });

    let read_task = tokio::spawn(async move {
        loop {
            match read_json_line::<_, TerminalStreamFrame>(&mut reader, MAX_SIDECAR_LINE_BYTES)
                .await
            {
                Ok(frame) => {
                    let is_close = matches!(frame, TerminalStreamFrame::Close);
                    if in_tx.send(frame).await.is_err() || is_close {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut perm_tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            _ = conn.closed() => break,
            _ = perm_tick.tick() => {
                if authorize_sidecar_session(media, auth_session_id, SessionPermissions::INPUT).is_err() {
                    let _ = write_json_line(
                        &mut send,
                        &TerminalStreamFrame::Error {
                            message: "permission_revoked".to_owned(),
                        },
                    )
                    .await;
                    break;
                }
            }
            maybe = out_rx.recv() => {
                let Some(frame) = maybe else { break };
                let is_exit = matches!(frame, TerminalStreamFrame::Exit(_));
                if write_json_line(&mut send, &frame).await.is_err() || is_exit {
                    break;
                }
            }
        }
    }

    stop_flag.store(true, Ordering::Release);
    read_task.abort();
    let _ = read_task.await;
    let _ = tokio::task::spawn_blocking(move || {
        let _ = pty_thread.join();
    })
    .await;
    let _ = send.finish();
    Ok(())
}

/// Host handler for `PORT_FORWARD_ALPN` (`kfr-portfwd-v1`) on the unified `:52888` endpoint.
pub(crate) async fn handle_port_forward_connection(conn: Connection, media: Arc<MediaHostContext>) {
    loop {
        let stream = tokio::select! {
            _ = conn.closed() => break,
            bi = conn.accept_bi() => match bi {
                Ok(pair) => pair,
                Err(_) => break,
            },
        };
        let media = Arc::clone(&media);
        let conn_clone = conn.clone();
        tokio::spawn(async move {
            let _ = handle_port_forward_stream(conn_clone, stream.0, stream.1, &media).await;
        });
    }
}

async fn handle_port_forward_stream(
    conn: Connection,
    mut send: SendStream,
    recv: RecvStream,
    media: &MediaHostContext,
) -> Result<()> {
    let mut reader = BufReader::new(recv);
    let open: PortForwardOpen = timeout(
        STREAM_IO_TIMEOUT,
        read_json_line(&mut reader, 8 * 1024),
    )
    .await
    .context("port forward open timed out")??;

    if let Err((_, msg)) =
        authorize_sidecar_session(media, &open.session_id, SessionPermissions::PORT_FORWARD)
    {
        let status = PortForwardStatus {
            id: open.rule.id,
            active: false,
            bytes_tx: 0,
            bytes_rx: 0,
            error: Some(msg.to_owned()),
        };
        write_json_line(&mut send, &status).await?;
        let _ = send.finish();
        return Ok(());
    }

    let mut registry = PortForwardRegistry::default();
    let id = open.rule.id.clone();
    let mut tcp = match open_loopback_target(&mut registry, open.rule).await {
        Ok(tcp) => tcp,
        Err(err) => {
            let status = PortForwardStatus {
                id,
                active: false,
                bytes_tx: 0,
                bytes_rx: 0,
                error: Some(err.to_string()),
            };
            write_json_line(&mut send, &status).await?;
            let _ = send.finish();
            return Err(err);
        }
    };

    registry.activate(&id)?;
    let status = registry
        .status(&id)
        .cloned()
        .context("missing port forward status")?;
    write_json_line(&mut send, &status).await?;

    let mut tunnel = io::join(reader, send);
    let mut perm_tick = tokio::time::interval(Duration::from_millis(100));
    let session_id = open.session_id;
    tokio::select! {
        res = io::copy_bidirectional(&mut tunnel, &mut tcp) => { let _ = res; }
        _ = conn.closed() => {}
        _ = async {
            loop {
                perm_tick.tick().await;
                if authorize_sidecar_session(media, &session_id, SessionPermissions::PORT_FORWARD).is_err() {
                    break;
                }
            }
        } => {}
    }
    Ok(())
}

async fn open_loopback_target(
    registry: &mut PortForwardRegistry,
    rule: PortForwardRule,
) -> Result<TcpStream> {
    let host = rule.remote_host.clone();
    let port = rule.remote_port;
    registry.register(rule)?;
    let resolved: Vec<SocketAddr> = lookup_host((host.as_str(), port))
        .await
        .with_context(|| format!("failed to resolve target {host}:{port}"))?
        .collect();
    ensure!(!resolved.is_empty(), "target resolved to no addresses");
    for addr in &resolved {
        ensure!(
            addr.ip().is_loopback(),
            "remote port forward target must resolve to loopback: {addr}"
        );
    }
    TcpStream::connect(&resolved[..])
        .await
        .with_context(|| format!("failed to connect target {host}:{port}"))
}

// ============================================================================
// Client-side SPKI-pinned QUIC dialers & live handles
// ============================================================================

#[derive(Debug)]
struct PinnedSpkiVerifier {
    expected_spki: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedSpkiVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        let presented = spki_sha256(end_entity)
            .map_err(|_| TlsError::InvalidCertificate(CertificateError::BadEncoding))?;
        if presented != self.expected_spki {
            return Err(TlsError::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.3 required".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

async fn dial_alpn(endpoint_str: &str, spki_hex: &str, alpn: &[u8]) -> Result<(Endpoint, Connection)> {
    let addr: SocketAddr = endpoint_str
        .parse()
        .with_context(|| format!("invalid target endpoint: {endpoint_str}"))?;
    let expected_spki = decode_hex_fixed(spki_hex).context("invalid expected SPKI hex")?;
    let verifier = Arc::new(PinnedSpkiVerifier {
        expected_spki,
        provider: Arc::new(rustls::crypto::ring::default_provider()),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .dangerous()
    .with_custom_certificate_verifier(verifier)
    .with_no_client_auth();
    tls.alpn_protocols = vec![alpn.to_vec()];
    let mut quic_cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    quic_cfg.transport_config(media_transport_config());

    let bind_addr = match addr {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    };
    let mut ep = Endpoint::client(bind_addr)?;
    ep.set_default_client_config(quic_cfg);
    let conn = timeout(STREAM_IO_TIMEOUT, ep.connect(addr, &addr.ip().to_string())?)
        .await
        .context("sidecar QUIC connect timed out")??;
    Ok((ep, conn))
}

async fn sidecar_round_trip(
    endpoint_str: &str,
    spki_hex: &str,
    request: &SidecarRequest,
) -> Result<SidecarResponse> {
    let (ep, conn) = dial_alpn(endpoint_str, spki_hex, SIDECAR_ALPN).await?;
    let (mut send, recv) = conn.open_bi().await?;
    write_json_line(&mut send, request).await?;
    let _ = send.finish();
    let mut reader = BufReader::new(recv);
    let resp: SidecarResponse = timeout(
        STREAM_IO_TIMEOUT,
        read_json_line(&mut reader, MAX_SIDECAR_LINE_BYTES),
    )
    .await
    .context("sidecar response timed out")??;
    conn.close(0u8.into(), b"done");
    ep.wait_idle().await;
    Ok(resp)
}

pub fn sidecar_list_roots(
    endpoint: &str,
    spki_hex: &str,
    session_id: &str,
) -> Result<Vec<SidecarRootVolume>> {
    let rt = media_runtime()?;
    let resp = rt.block_on(sidecar_round_trip(
        endpoint,
        spki_hex,
        &SidecarRequest::FsListRoots {
            session_id: session_id.to_owned(),
        },
    ))?;
    match resp {
        SidecarResponse::Roots { volumes } => Ok(volumes),
        SidecarResponse::Error { code, message } => bail!("{code}: {message}"),
        other => bail!("unexpected sidecar response: {other:?}"),
    }
}

pub fn sidecar_list_dir(
    endpoint: &str,
    spki_hex: &str,
    session_id: &str,
    path: &str,
    include_hidden: bool,
) -> Result<Vec<SidecarFsEntry>> {
    let rt = media_runtime()?;
    let resp = rt.block_on(sidecar_round_trip(
        endpoint,
        spki_hex,
        &SidecarRequest::FsListDir {
            session_id: session_id.to_owned(),
            path: path.to_owned(),
            include_hidden,
        },
    ))?;
    match resp {
        SidecarResponse::DirEntries { entries, .. } => Ok(entries),
        SidecarResponse::Error { code, message } => bail!("{code}: {message}"),
        other => bail!("unexpected sidecar response: {other:?}"),
    }
}

pub fn sidecar_download_file(
    endpoint: &str,
    spki_hex: &str,
    session_id: &str,
    remote_path: &str,
    local_path: &Path,
) -> Result<u64> {
    let rt = media_runtime()?;
    rt.block_on(async {
        let (ep, conn) = dial_alpn(endpoint, spki_hex, SIDECAR_ALPN).await?;
        if let Some(parent) = local_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        // 先写入同目录临时文件，全部数据块成功后再原子替换目标，避免远端报错时清空已有文件。
        static DL_SEQ: AtomicU64 = AtomicU64::new(1);
        let tmp_name = format!(
            ".kfr-dl-{}-{}.tmp",
            std::process::id(),
            DL_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let tmp_path = local_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(tmp_name);
        let mut out = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        let mut offset = 0u64;
        let transfer_res: Result<u64> = async {
            loop {
                let (mut send, recv) = conn.open_bi().await?;
                write_json_line(
                    &mut send,
                    &SidecarRequest::FsReadChunk {
                        session_id: session_id.to_owned(),
                        path: remote_path.to_owned(),
                        offset,
                        length: MAX_READ_CHUNK_BYTES,
                    },
                )
                .await?;
                let _ = send.finish();
                let mut reader = BufReader::new(recv);
                let resp: SidecarResponse = timeout(
                    STREAM_IO_TIMEOUT,
                    read_json_line(&mut reader, MAX_SIDECAR_LINE_BYTES),
                )
                .await
                .context("file download chunk timed out")??;
                match resp {
                    SidecarResponse::FileChunk { chunk, eof, .. } => {
                        out.write_all(&chunk.data)?;
                        offset = offset.saturating_add(chunk.data.len() as u64);
                        if eof {
                            break;
                        }
                    }
                    SidecarResponse::Error { code, message } => {
                        bail!("{code}: {message}");
                    }
                    other => {
                        bail!("unexpected response: {other:?}");
                    }
                }
            }
            out.flush()?;
            out.sync_all()?;
            Ok(offset)
        }
        .await;
        drop(out);
        conn.close(0u8.into(), b"done");
        ep.wait_idle().await;
        match transfer_res {
            Ok(total) => {
                std::fs::rename(&tmp_path, local_path)?;
                Ok(total)
            }
            Err(err) => {
                let _ = std::fs::remove_file(&tmp_path);
                Err(err)
            }
        }
    })
}

pub fn sidecar_upload_file(
    endpoint: &str,
    spki_hex: &str,
    session_id: &str,
    local_path: &Path,
    remote_path: &str,
) -> Result<u64> {
    let rt = media_runtime()?;
    rt.block_on(async {
        let (ep, conn) = dial_alpn(endpoint, spki_hex, SIDECAR_ALPN).await?;
        let mut file = std::fs::File::open(local_path)?;
        let mut buf = vec![0u8; MAX_READ_CHUNK_BYTES as usize];
        let mut offset = 0u64;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 && offset > 0 {
                break;
            }
            let (mut send, recv) = conn.open_bi().await?;
            write_json_line(
                &mut send,
                &SidecarRequest::FsWriteChunk {
                    session_id: session_id.to_owned(),
                    path: remote_path.to_owned(),
                    offset,
                    data: buf[..n].to_vec(),
                    truncate: offset == 0,
                },
            )
            .await?;
            let _ = send.finish();
            let mut reader = BufReader::new(recv);
            let resp: SidecarResponse = timeout(
                STREAM_IO_TIMEOUT,
                read_json_line(&mut reader, MAX_SIDECAR_LINE_BYTES),
            )
            .await
            .context("file upload ack timed out")??;
            match resp {
                SidecarResponse::WriteAck { bytes_written } => {
                    offset = offset.saturating_add(bytes_written);
                    if n == 0 {
                        break;
                    }
                }
                SidecarResponse::Error { code, message } => {
                    conn.close(1u8.into(), b"err");
                    ep.wait_idle().await;
                    bail!("{code}: {message}");
                }
                other => {
                    conn.close(1u8.into(), b"unexpected");
                    ep.wait_idle().await;
                    bail!("unexpected response: {other:?}");
                }
            }
        }
        conn.close(0u8.into(), b"done");
        ep.wait_idle().await;
        Ok(offset)
    })
}

/// Stages a remote clipboard file offer on the peer via `kfr-sidecar-v1`.
pub fn sidecar_clipboard_stage(
    endpoint: &str,
    spki_hex: &str,
    session_id: &str,
    offer: kfr_protocol::extensions::sidecar::FileOfferList,
) -> Result<(u64, Option<String>)> {
    let rt = media_runtime().map_err(|e| anyhow!(e))?;
    let ep_str = endpoint.to_owned();
    let spki = spki_hex.to_owned();
    let sid = session_id.to_owned();
    rt.block_on(async move {
        let (ep, conn) = dial_alpn(&ep_str, &spki, SIDECAR_ALPN).await?;
        let (mut send, recv) = conn.open_bi().await.context("open clipboard_stage stream")?;
        let mut reader = BufReader::new(recv);
        write_json_line(
            &mut send,
            &SidecarRequest::ClipboardStage {
                session_id: sid,
                offer,
            },
        )
        .await?;
        let _ = send.finish();
        let resp: SidecarResponse = timeout(
            STREAM_IO_TIMEOUT,
            read_json_line(&mut reader, MAX_SIDECAR_LINE_BYTES),
        )
        .await
        .context("clipboard_stage timed out")??;
        conn.close(0u8.into(), b"done");
        ep.wait_idle().await;
        match resp {
            SidecarResponse::ClipboardStaged {
                revision,
                marker_path,
            } => Ok((revision, marker_path)),
            SidecarResponse::Error { code, message } => bail!("{code}: {message}"),
            other => bail!("unexpected clipboard_stage response: {other:?}"),
        }
    })
}

/// Interactive remote PTY client handle over `kfr-sidecar-v1`.
pub struct RemotePtyClient {
    in_tx: mpsc::Sender<TerminalStreamFrame>,
    out_rx: tokio::sync::Mutex<mpsc::Receiver<TerminalStreamFrame>>,
    shutdown: Arc<Notify>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl RemotePtyClient {
    pub fn open(
        endpoint: &str,
        spki_hex: &str,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<Self> {
        let rt = media_runtime()?;
        let (ep, conn, mut send, mut reader) = rt.block_on(async {
            let (ep, conn) = dial_alpn(endpoint, spki_hex, SIDECAR_ALPN).await?;
            let (mut send, recv) = conn.open_bi().await?;
            write_json_line(
                &mut send,
                &SidecarRequest::TerminalOpen {
                    session_id: session_id.to_owned(),
                    request: TerminalOpenRequest {
                        session_id: session_id.to_owned(),
                        cols: cols.max(20),
                        rows: rows.max(5),
                        allow_nested: false,
                    },
                },
            )
            .await?;
            let mut reader = BufReader::new(recv);
            let resp: SidecarResponse = timeout(
                STREAM_IO_TIMEOUT,
                read_json_line(&mut reader, MAX_SIDECAR_LINE_BYTES),
            )
            .await
            .context("remote PTY open timed out")??;
            match resp {
                SidecarResponse::TerminalReady { .. } => Ok((ep, conn, send, reader)),
                SidecarResponse::Error { code, message } => {
                    conn.close(1u8.into(), b"err");
                    ep.wait_idle().await;
                    bail!("{code}: {message}");
                }
                other => {
                    conn.close(1u8.into(), b"unexpected");
                    ep.wait_idle().await;
                    bail!("unexpected PTY open response: {other:?}");
                }
            }
        })?;

        let (in_tx, mut in_rx) = mpsc::channel::<TerminalStreamFrame>(64);
        let (out_tx, out_rx) = mpsc::channel::<TerminalStreamFrame>(256);
        let shutdown = Arc::new(Notify::new());
        let shut_clone = Arc::clone(&shutdown);

        let worker = rt.spawn(async move {
            let write_task = tokio::spawn(async move {
                while let Some(frame) = in_rx.recv().await {
                    let is_close = matches!(frame, TerminalStreamFrame::Close);
                    if write_json_line(&mut send, &frame).await.is_err() || is_close {
                        break;
                    }
                }
                let _ = send.finish();
            });
            loop {
                tokio::select! {
                    _ = shut_clone.notified() => break,
                    res = read_json_line::<_, TerminalStreamFrame>(&mut reader, MAX_SIDECAR_LINE_BYTES) => {
                        match res {
                            Ok(frame) => {
                                let is_exit = matches!(frame, TerminalStreamFrame::Exit(_));
                                if out_tx.send(frame).await.is_err() || is_exit {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
            write_task.abort();
            let _ = write_task.await;
            conn.close(0u8.into(), b"pty closed");
            ep.wait_idle().await;
        });

        Ok(Self {
            in_tx,
            out_rx: tokio::sync::Mutex::new(out_rx),
            shutdown,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub fn write(&self, data: &[u8]) -> Result<()> {
        self.in_tx
            .blocking_send(TerminalStreamFrame::Input {
                data: data.to_vec(),
            })
            .map_err(|_| anyhow!("remote PTY input channel closed"))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        self.in_tx
            .blocking_send(TerminalStreamFrame::Resize(TerminalResize { cols, rows }))
            .map_err(|_| anyhow!("remote PTY input channel closed"))
    }

    /// Polls available PTY output bytes and exit status within `timeout_ms`.
    pub fn poll_output(&self, timeout_ms: u64) -> (Vec<u8>, bool, Option<i32>) {
        fn apply(
            frame: TerminalStreamFrame,
            bytes: &mut Vec<u8>,
            exited: &mut bool,
            exit_code: &mut Option<i32>,
        ) {
            match frame {
                TerminalStreamFrame::Output(out) => bytes.extend_from_slice(&out.data),
                TerminalStreamFrame::Exit(exit) => {
                    *exited = true;
                    *exit_code = Some(exit.code);
                }
                TerminalStreamFrame::Error { message } => {
                    bytes.extend_from_slice(message.as_bytes());
                    *exited = true;
                }
                TerminalStreamFrame::Close => {
                    *exited = true;
                }
                _ => {}
            }
        }
        let mut bytes = Vec::new();
        let mut exited = false;
        let mut exit_code = None;
        if let Ok(mut rx) = self.out_rx.try_lock() {
            while let Ok(frame) = rx.try_recv() {
                apply(frame, &mut bytes, &mut exited, &mut exit_code);
            }
            if !bytes.is_empty() || exited || timeout_ms == 0 {
                return (bytes, exited, exit_code);
            }
        }
        if timeout_ms > 0
            && let Ok(rt) = media_runtime()
        {
            rt.block_on(async {
                let mut rx = self.out_rx.lock().await;
                while let Ok(frame) = rx.try_recv() {
                    apply(frame, &mut bytes, &mut exited, &mut exit_code);
                }
                if bytes.is_empty() && !exited {
                    match timeout(Duration::from_millis(timeout_ms), rx.recv()).await {
                        Ok(Some(frame)) => apply(frame, &mut bytes, &mut exited, &mut exit_code),
                        Ok(None) => exited = true,
                        Err(_) => {}
                    }
                    while let Ok(frame) = rx.try_recv() {
                        apply(frame, &mut bytes, &mut exited, &mut exit_code);
                    }
                }
            });
        }
        (bytes, exited, exit_code)
    }

    pub fn close(self) {
        let _ = self.in_tx.try_send(TerminalStreamFrame::Close);
        self.shutdown.notify_waiters();
        if let Ok(rt) = media_runtime()
            && let Ok(mut g) = self.worker.lock()
            && let Some(h) = g.take()
        {
            let _ = rt.block_on(h);
        }
    }
}

/// Live client-side TCP port-forward listener forwarding over `kfr-portfwd-v1`.
pub struct RemotePortForwardClient {
    rule_id: String,
    active: Arc<AtomicBool>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
    last_error: Arc<Mutex<Option<String>>>,
    shutdown_tx: watch::Sender<bool>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl RemotePortForwardClient {
    pub fn start(
        endpoint: &str,
        spki_hex: &str,
        session_id: &str,
        rule: PortForwardRule,
    ) -> Result<Self> {
        let bind_addr = validate_rule(&rule)?;
        let rt = media_runtime()?;
        let (ep, conn, listener) = rt.block_on(async {
            let (ep, conn) = dial_alpn(endpoint, spki_hex, PORT_FORWARD_ALPN).await?;
            let listener = TcpListener::bind(bind_addr)
                .await
                .with_context(|| format!("failed to bind local port forward listener {bind_addr}"))?;
            Ok::<_, anyhow::Error>((ep, conn, listener))
        })?;

        let rule_id = rule.id.clone();
        let active = Arc::new(AtomicBool::new(true));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));
        let last_error = Arc::new(Mutex::new(None));
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let active_c = Arc::clone(&active);
        let tx_c = Arc::clone(&bytes_tx);
        let rx_c = Arc::clone(&bytes_rx);
        let err_c = Arc::clone(&last_error);
        let session_owned = session_id.to_owned();

        let worker = rt.spawn(async move {
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = conn.closed() => break,
                    accepted = listener.accept() => {
                        let Ok((mut tcp, _)) = accepted else { break };
                        let conn_t = conn.clone();
                        let open = PortForwardOpen {
                            session_id: session_owned.clone(),
                            rule: rule.clone(),
                        };
                        let tx_t = Arc::clone(&tx_c);
                        let rx_t = Arc::clone(&rx_c);
                        let err_t = Arc::clone(&err_c);
                        tokio::spawn(async move {
                            let res: Result<()> = async {
                                let (mut send, recv) = conn_t.open_bi().await?;
                                let mut reader = BufReader::new(recv);
                                write_json_line(&mut send, &open).await?;
                                let status: PortForwardStatus = timeout(
                                    STREAM_IO_TIMEOUT,
                                    read_json_line(&mut reader, 8 * 1024),
                                )
                                .await
                                .context("port forward status timed out")??;
                                if let Some(err) = status.error {
                                    bail!("{err}");
                                }
                                ensure!(status.active, "remote port forward inactive");
                                let mut tunnel = io::join(reader, send);
                                let (sent, recvd) = io::copy_bidirectional(&mut tcp, &mut tunnel).await?;
                                tx_t.fetch_add(sent, Ordering::Relaxed);
                                rx_t.fetch_add(recvd, Ordering::Relaxed);
                                Ok(())
                            }
                            .await;
                            if let Err(e) = res
                                && let Ok(mut g) = err_t.lock()
                            {
                                *g = Some(e.to_string());
                            }
                        });
                    }
                }
            }
            active_c.store(false, Ordering::Release);
            conn.close(0u8.into(), b"port forward stopped");
            ep.wait_idle().await;
        });

        Ok(Self {
            rule_id,
            active,
            bytes_tx,
            bytes_rx,
            last_error,
            shutdown_tx,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub fn status(&self) -> PortForwardStatus {
        PortForwardStatus {
            id: self.rule_id.clone(),
            active: self.active.load(Ordering::Acquire),
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
            error: self.last_error.lock().ok().and_then(|g| g.clone()),
        }
    }

    pub fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        if let Ok(rt) = media_runtime()
            && let Ok(mut g) = self.worker.lock()
            && let Some(h) = g.take()
        {
            let _ = rt.block_on(h);
        }
    }
}

async fn send_error_and_finish(send: &mut SendStream, code: &str, message: &str) -> Result<()> {
    write_json_line(
        send,
        &SidecarResponse::Error {
            code: code.to_owned(),
            message: message.to_owned(),
        },
    )
    .await?;
    let _ = send.finish();
    Ok(())
}

async fn write_json_line<T: Serialize>(send: &mut SendStream, value: &T) -> Result<()> {
    let mut encoded = serde_json::to_vec(value)?;
    encoded.push(b'\n');
    send.write_all(&encoded).await?;
    Ok(())
}

async fn read_json_line<R: tokio::io::AsyncRead + Unpin, T: DeserializeOwned>(
    reader: &mut BufReader<R>,
    max_bytes: usize,
) -> Result<T> {
    let mut line = Vec::new();
    let mut limited = reader.take((max_bytes + 1) as u64);
    let n = limited.read_until(b'\n', &mut line).await?;
    ensure!(n > 0, "unexpected EOF reading sidecar frame");
    ensure!(line.len() <= max_bytes, "sidecar frame exceeds limit");
    ensure!(line.ends_with(b"\n"), "sidecar frame missing newline delimiter");
    line.pop();
    Ok(serde_json::from_slice(&line)?)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener as StdTcpListener;

    use kfr_protocol::auth::DevicePlatform;
    use kfr_protocol::extensions::media::SessionPermissions;
    use kfr_protocol::extensions::sidecar::{FileOfferDescriptor, FileOfferList, FilePullRequest};

    use super::*;
    use crate::store::KfrStateStore;
    use crate::unified::client::direct_connect;
    use crate::unified::host::KfrCoreHostHandle;

    #[test]
    fn unified_port_sidecar_serves_files_clipboard_pty_and_port_forward() {
        let root = std::env::temp_dir().join(format!(
            "kfr-sidecar-e2e-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let host_store = Arc::new(KfrStateStore::open(Some(&root.join("host"))).unwrap());
        let client_store = KfrStateStore::open(Some(&root.join("client"))).unwrap();
        let host = KfrCoreHostHandle::start_without_capture(
            host_store,
            "127.0.0.1:0".parse().unwrap(),
            "sidecar-host".into(),
            DevicePlatform::Macos,
            "123456",
            true,
        )
        .unwrap();
        host.set_permissions(SessionPermissions::ALL);
        let addr = host.local_addr().to_string();

        // 1) Authenticate on :52888 kfr-lan-direct-v1
        let conn = direct_connect(
            &client_store,
            &addr,
            Some("123456"),
            false,
            "sidecar-client",
            DevicePlatform::Macos,
            3_000,
        );
        assert!(conn.accepted, "direct_connect failed: {conn:?}");
        let sid = conn.session_id.expect("session_id");
        let spki = conn.spki_sha256_hex;

        // 2) File roots, list dir, upload & download via kfr-sidecar-v1
        let roots = sidecar_list_roots(&addr, &spki, &sid).unwrap();
        assert!(!roots.is_empty());

        let work_dir = root.join("fs-work");
        std::fs::create_dir_all(&work_dir).unwrap();
        let local_src = work_dir.join("upload.txt");
        let remote_dst = work_dir.join("uploaded.txt");
        let local_dl = work_dir.join("downloaded.txt");
        std::fs::write(&local_src, b"hello-kfr-sidecar-payload").unwrap();

        let up_bytes = sidecar_upload_file(&addr, &spki, &sid, &local_src, remote_dst.to_str().unwrap()).unwrap();
        assert_eq!(up_bytes, 25);
        let entries = sidecar_list_dir(&addr, &spki, &sid, work_dir.to_str().unwrap(), false).unwrap();
        assert!(entries.iter().any(|e| e.name == "uploaded.txt"));
        let dl_bytes = sidecar_download_file(&addr, &spki, &sid, remote_dst.to_str().unwrap(), &local_dl).unwrap();
        assert_eq!(dl_bytes, 25);
        assert_eq!(std::fs::read(&local_dl).unwrap(), b"hello-kfr-sidecar-payload");

        // 3) Clipboard stage & materialize via kfr-sidecar-v1
        let rt = media_runtime().unwrap();
        let offer = FileOfferList {
            session_token: sid.clone(),
            revision: 1,
            files: vec![FileOfferDescriptor {
                file_id: 7,
                relative_path: "clip.txt".into(),
                size_bytes: 9,
                mime: Some("text/plain".into()),
            }],
        };
        let staged = rt
            .block_on(sidecar_round_trip(
                &addr,
                &spki,
                &SidecarRequest::ClipboardStage {
                    session_id: sid.clone(),
                    offer,
                },
            ))
            .unwrap();
        assert!(matches!(staged, SidecarResponse::ClipboardStaged { revision: 1, .. }));

        let clip_out = root.join("clip-dest");
        std::fs::create_dir_all(&clip_out).unwrap();
        let materialized = rt
            .block_on(sidecar_round_trip(
                &addr,
                &spki,
                &SidecarRequest::ClipboardMaterialize {
                    session_id: sid.clone(),
                    pull: FilePullRequest {
                        session_token: sid.clone(),
                        revision: 1,
                        file_id: 7,
                        attempt_id: 1,
                    },
                    data: b"clip-data".to_vec(),
                    target_dir: clip_out.to_str().unwrap().to_owned(),
                },
            ))
            .unwrap();
        let SidecarResponse::ClipboardMaterialized { final_path } = materialized else {
            panic!("expected ClipboardMaterialized, got {materialized:?}");
        };
        assert_eq!(std::fs::read(&final_path).unwrap(), b"clip-data");
        // 确认文件被写入宿主受控暂存目录，而非远端任意指定的 clip_out。
        assert!(!clip_out.join("clip.txt").exists());

        // 4) Remote PTY via kfr-sidecar-v1
        let pty = RemotePtyClient::open(&addr, &spki, &sid, 100, 30).unwrap();
        pty.write(b"echo KFR_REMOTE_PTY_OK\r\nexit\r\n").unwrap();
        let mut collected = String::new();
        for _ in 0..40 {
            let (chunk, exited, _) = pty.poll_output(100);
            collected.push_str(&String::from_utf8_lossy(&chunk));
            if collected.contains("KFR_REMOTE_PTY_OK") || exited {
                break;
            }
        }
        assert!(
            collected.contains("KFR_REMOTE_PTY_OK"),
            "unexpected remote PTY output: {collected:?}"
        );
        pty.close();

        // 5) Port forward via kfr-portfwd-v1 on same :52888 port
        let echo_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        let echo_thread = std::thread::spawn(move || {
            if let Ok((mut s, _)) = echo_listener.accept() {
                let mut buf = [0u8; 32];
                if let Ok(n) = s.read(&mut buf) {
                    let _ = s.write_all(&buf[..n]);
                }
            }
        });
        let probe_local = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let local_fwd_addr = probe_local.local_addr().unwrap().to_string();
        drop(probe_local);

        let fwd = RemotePortForwardClient::start(
            &addr,
            &spki,
            &sid,
            PortForwardRule {
                id: "echo-test".into(),
                local_bind: local_fwd_addr.clone(),
                remote_host: "127.0.0.1".into(),
                remote_port: echo_port,
            },
        )
        .unwrap();
        let mut client_tcp = std::net::TcpStream::connect(&local_fwd_addr).unwrap();
        client_tcp.write_all(b"ping-kfr").unwrap();
        let mut reply = [0u8; 8];
        client_tcp.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"ping-kfr");
        drop(client_tcp);
        fwd.stop();
        let _ = echo_thread.join();

        // 6) Permission enforcement: revoking FILE_TRANSFER denies FsListRoots
        host.set_permissions(SessionPermissions::VIEW);
        let denied = sidecar_list_roots(&addr, &spki, &sid);
        assert!(denied.is_err(), "expected permission_denied after revoking FILE_TRANSFER");

        host.stop();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sidecar_rejects_unauthenticated_session_id() {
        let root = std::env::temp_dir().join(format!(
            "kfr-sidecar-unauth-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let host_store = Arc::new(KfrStateStore::open(Some(&root)).unwrap());
        let spki = host_store.info().spki_sha256_hex;
        let host = KfrCoreHostHandle::start_without_capture(
            host_store,
            "127.0.0.1:0".parse().unwrap(),
            "unauth-host".into(),
            DevicePlatform::Macos,
            "123456",
            true,
        )
        .unwrap();
        let addr = host.local_addr().to_string();

        let err = sidecar_list_roots(&addr, &spki, "forged-session-id").unwrap_err();
        assert!(err.to_string().contains("unauthorized"), "unexpected err: {err}");

        host.stop();
        let _ = std::fs::remove_dir_all(&root);
    }
}
