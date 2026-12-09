//! Single-port (`:52888`) Sidecar and PortForward
//! host dispatchers and SPKI-pinned QUIC client dialers.

mod clipboard;
mod fs;
mod port_forward;
mod pty;
mod transport;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use kfr_protocol::extensions::media::SessionPermissions;
use kfr_protocol::extensions::sidecar::{SIDECAR_ALPN, SidecarRequest, SidecarResponse};
use quinn::{Connection, Endpoint, RecvStream, SendStream, crypto::rustls::QuicClientConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error as TlsError, SignatureScheme};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::{runtime::Runtime, time::timeout};

use crate::extensions::clipboard::materializer;
use crate::store::{decode_hex_fixed, spki_sha256};

use super::media::{MediaHostContext, media_transport_config};

pub use clipboard::{StagedClipboardFile, sidecar_clipboard_stage_files};
pub use fs::{sidecar_download_file, sidecar_list_dir, sidecar_list_roots, sidecar_upload_file};
pub(crate) use port_forward::handle_port_forward_connection;
pub use port_forward::RemotePortForwardClient;
pub use pty::RemotePtyClient;
pub(crate) use transport::{CONTROL_STREAM, MediaRegistration, MediaSidecar, PORT_FORWARD_STREAM, SIDECAR_STREAM};
use transport::SidecarTransport;

pub(super) const MAX_SIDECAR_LINE_BYTES: usize = 20 * 1024 * 1024;
pub(super) const MAX_READ_CHUNK_BYTES: u32 = 256 * 1024;
pub(super) const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn sidecar_runtime() -> Result<&'static Runtime> {
    static RT: OnceLock<std::io::Result<Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("kfr-sidecar")
            .build()
    })
    .as_ref()
    .map_err(|err| anyhow!("failed to start kfr-sidecar runtime: {err}"))
}

/// Per-host mutable state for Sidecar clipboard materialization (isolated per session).
pub(crate) struct SidecarHostState {
    pub(super) materializers: Mutex<HashMap<String, materializer::ClipboardFileMaterializer>>,
    pub(super) staging_root: PathBuf,
    offered_paths: Mutex<HashSet<PathBuf>>,
}

impl SidecarHostState {
    pub(crate) fn new(staging_root: PathBuf) -> Self {
        // 启动时清理上次异常退出可能遗留的 `received-*` 剪贴板暂存目录。
        if let Ok(entries) = std::fs::read_dir(&staging_root) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && name.starts_with("received-")
                {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        Self {
            materializers: Mutex::new(HashMap::new()),
            staging_root,
            offered_paths: Mutex::new(HashSet::new()),
        }
    }

    /// 登记被控端当前主动复制并下发给主控端的文件路径白名单（仅允许规范化后的非私钥文件）。
    pub(crate) fn set_offered_paths(&self, paths: Vec<PathBuf>) {
        let mut allowed = HashSet::new();
        for p in paths {
            if is_forbidden_identity_path(&p) {
                continue;
            }
            if let Ok(canon) = std::fs::canonicalize(&p)
                && !is_forbidden_identity_path(&canon)
                && canon.is_file()
            {
                allowed.insert(canon);
            }
        }
        if let Ok(mut guard) = self.offered_paths.lock() {
            *guard = allowed;
        }
    }

    pub(crate) fn is_offered_path(&self, canon: &Path) -> bool {
        self.offered_paths
            .lock()
            .map(|g| g.contains(canon))
            .unwrap_or(false)
    }

    pub(crate) async fn remove_session(self: &Arc<Self>, session_id: &str) -> Result<()> {
        let state = Arc::clone(self);
        let session_id = session_id.to_owned();
        sidecar_runtime()?.spawn_blocking(move || {
            state.materializers.lock().map_err(|_| anyhow!("materializer lock poisoned"))?
                .remove(&session_id);
            match std::fs::remove_dir_all(state.staging_root.join(format!("received-{session_id}"))) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err.into()),
            }
        }).await?
    }
}

pub(super) fn authorize_sidecar_session(
    media: &MediaHostContext,
    session_id: &str,
    required: SessionPermissions,
) -> std::result::Result<(), (&'static str, &'static str)> {
    authorize_sidecar_any(media, session_id, &[required])
}

pub(super) fn authorize_sidecar_any(
    media: &MediaHostContext,
    session_id: &str,
    any_of: &[SessionPermissions],
) -> std::result::Result<(), (&'static str, &'static str)> {
    check_sidecar_permissions(media, session_id, any_of, true)
}

fn check_sidecar_permissions(
    media: &MediaHostContext,
    session_id: &str,
    any_of: &[SessionPermissions],
    renew: bool,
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
    if !any_of.iter().any(|perm| effective.grants(*perm)) {
        return Err(("permission_denied", "required session permission not granted"));
    }
    // 授权通过后再滑动续期，且保留晚于 300 秒的原到期时间，避免缩短已签发的长会话有效期。
    if renew {
        entry.expires = entry.expires.max(now + Duration::from_secs(300));
    }
    Ok(())
}

/// 拦截对本机 KenFutRemote 身份私钥目录（`identity/`）的远程文件读写与枚举访问。
pub(super) fn is_forbidden_identity_path(path: &Path) -> bool {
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

/// 处理统一端口上的 Sidecar 连接。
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
            if let Err(err) = handle_sidecar_stream(conn_clone, stream.0, stream.1, &media, None).await {
                tracing::trace!(%err, "sidecar stream failed");
            }
        });
    }
}

pub(crate) async fn handle_media_stream(
    kind: [u8; 4],
    conn: Connection,
    stream: (SendStream, RecvStream),
    media: &MediaHostContext,
    session_id: &str,
) -> Result<()> {
    if &kind == SIDECAR_STREAM {
        handle_sidecar_stream(conn, stream.0, stream.1, media, Some(session_id)).await
    } else {
        port_forward::handle_port_forward_stream(conn, stream.0, stream.1, media, Some(session_id)).await
    }
}

async fn handle_sidecar_stream(
    conn: Connection,
    mut send: SendStream,
    recv: RecvStream,
    media: &MediaHostContext,
    bound_session: Option<&str>,
) -> Result<()> {
    let mut reader = BufReader::new(recv);
    let req: SidecarRequest = timeout(
        STREAM_IO_TIMEOUT,
        read_json_line(&mut reader, MAX_SIDECAR_LINE_BYTES),
    )
    .await
    .context("sidecar request timed out")??;

    if bound_session.is_some_and(|id| id != req.session_id()) {
        return send_error_and_finish(&mut send, "unauthorized", "sidecar session mismatch").await;
    }

    match req {
        SidecarRequest::FsListRoots { session_id } => {
            fs::handle_fs_list_roots(&mut send, media, &session_id).await
        }
        SidecarRequest::FsListDir {
            session_id,
            path,
            include_hidden,
        } => fs::handle_fs_list_dir(&mut send, media, &session_id, path, include_hidden).await,
        SidecarRequest::FsReadChunk {
            session_id,
            path,
            offset,
            length,
        } => fs::handle_fs_read_chunk(&mut send, media, &session_id, path, offset, length).await,
        SidecarRequest::FsWriteChunk {
            session_id,
            path,
            offset,
            byte_len,
            truncate,
        } => {
            if let Err((code, msg)) =
                check_sidecar_permissions(media, &session_id, &[SessionPermissions::FILE_TRANSFER], false)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            let data = match read_binary_payload(&mut reader, byte_len, MAX_READ_CHUNK_BYTES).await {
                Ok(data) => data,
                Err(err) => return send_error_and_finish(&mut send, "invalid_payload", &err.to_string()).await,
            };
            fs::handle_fs_write_chunk(&mut send, media, &session_id, path, offset, data, truncate)
                .await
        }
        SidecarRequest::ClipboardStage { session_id, offer } => {
            clipboard::handle_clipboard_stage(&mut send, media, &session_id, offer).await
        }
        SidecarRequest::ClipboardMaterialize {
            session_id,
            pull,
            byte_len,
            target_dir,
        } => {
            if let Err((code, msg)) =
                check_sidecar_permissions(media, &session_id, &[SessionPermissions::CLIPBOARD], false)
            {
                return send_error_and_finish(&mut send, code, msg).await;
            }
            let data = match read_binary_payload(&mut reader, byte_len, clipboard::MAX_CLIPBOARD_STAGE_FILE_BYTES).await {
                Ok(data) => data,
                Err(err) => return send_error_and_finish(&mut send, "invalid_payload", &err.to_string()).await,
            };
            clipboard::handle_clipboard_materialize(
                &mut send,
                media,
                &session_id,
                pull,
                data,
                target_dir,
            )
            .await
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
            pty::serve_remote_pty(conn, send, reader, request, media, &session_id).await
        }
    }
}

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

pub(super) async fn dial_alpn(
    endpoint_str: &str,
    spki_hex: &str,
    alpn: &[u8],
) -> Result<(Endpoint, Connection)> {
    let addr: SocketAddr = endpoint_str
        .parse()
        .with_context(|| format!("invalid target endpoint: {endpoint_str}"))?;
    let expected_spki = decode_hex_fixed(spki_hex).context("invalid expected SPKI hex")?;
    let verifier = Arc::new(PinnedSpkiVerifier {
        expected_spki,
        provider: Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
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
    let mut ep = crate::udp::bind_quic_endpoint(bind_addr, None)?;
    ep.set_default_client_config(quic_cfg);
    let conn = timeout(STREAM_IO_TIMEOUT, ep.connect(addr, &addr.ip().to_string())?)
        .await
        .context("sidecar QUIC connect timed out")??;
    Ok((ep, conn))
}

pub(super) async fn sidecar_round_trip(
    endpoint_str: &str,
    spki_hex: &str,
    request: &SidecarRequest,
) -> Result<SidecarResponse> {
    let transport = SidecarTransport::connect(endpoint_str, spki_hex, request.session_id(), SIDECAR_ALPN).await?;
    send_sidecar_request(&transport, request).await
}

async fn send_sidecar_request(
    transport: &SidecarTransport,
    request: &SidecarRequest,
) -> Result<SidecarResponse> {
    send_sidecar_request_with_payload(transport.open().await?, request, &[]).await
}

pub(super) async fn send_sidecar_request_with_payload(
    (mut send, recv): (SendStream, RecvStream),
    request: &SidecarRequest,
    payload: &[u8],
) -> Result<SidecarResponse> {
    write_binary_frame(&mut send, request, payload).await?;
    let mut reader = BufReader::new(recv);
    timeout(
        STREAM_IO_TIMEOUT,
        read_json_line(&mut reader, MAX_SIDECAR_LINE_BYTES),
    )
    .await
    .context("sidecar response timed out")?
}

pub(super) async fn send_error_and_finish(
    send: &mut SendStream,
    code: &str,
    message: &str,
) -> Result<()> {
    write_json_line(
        send,
        &SidecarResponse::Error {
            code: code.to_owned(),
            message: message.to_owned(),
        },
    )
    .await?;
    send.finish()?;
    Ok(())
}

pub(super) async fn write_binary_frame<T: Serialize>(
    send: &mut SendStream,
    header: &T,
    payload: &[u8],
) -> Result<()> {
    timeout(STREAM_IO_TIMEOUT, async {
        write_json_line(send, header).await?;
        send.write_all(payload).await?;
        send.finish()?;
        Ok(())
    })
    .await
    .context("sidecar frame write timed out")?
}

pub(super) async fn read_binary_payload(
    reader: &mut BufReader<RecvStream>,
    byte_len: u32,
    limit: u32,
) -> Result<Vec<u8>> {
    ensure!(byte_len <= limit, "sidecar binary payload exceeds limit");
    timeout(STREAM_IO_TIMEOUT, async {
        let mut bytes = vec![0; byte_len as usize];
        reader.read_exact(&mut bytes).await.context("incomplete sidecar binary payload")?;
        ensure!(reader.fill_buf().await?.is_empty(), "extra bytes after sidecar binary payload");
        Ok(bytes)
    })
    .await
    .context("sidecar binary payload timed out")?
}

pub(super) async fn write_json_line<T: Serialize>(send: &mut SendStream, value: &T) -> Result<()> {
    let mut encoded = serde_json::to_vec(value)?;
    encoded.push(b'\n');
    send.write_all(&encoded).await?;
    Ok(())
}

pub(super) async fn read_json_line<R: tokio::io::AsyncRead + Unpin, T: DeserializeOwned>(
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
