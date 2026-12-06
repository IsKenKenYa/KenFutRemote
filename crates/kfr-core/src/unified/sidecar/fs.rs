//! Sidecar filesystem browsing and chunked file transfer handlers & dialers.

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use kfr_protocol::extensions::media::SessionPermissions;
use kfr_protocol::extensions::sidecar::{
    SIDECAR_ALPN, SidecarFsEntry, SidecarRequest, SidecarResponse, SidecarRootVolume,
};
use quinn::SendStream;
use tokio::io::BufReader;
use tokio::time::timeout;

use crate::extensions::file_transfer::browser;
use crate::unified::media::{MediaHostContext, media_runtime};

use super::{
    MAX_READ_CHUNK_BYTES, MAX_SIDECAR_LINE_BYTES, STREAM_IO_TIMEOUT, authorize_sidecar_session,
    dial_alpn, is_forbidden_identity_path, read_json_line, send_error_and_finish,
    sidecar_round_trip, write_json_line,
};

pub(super) async fn handle_fs_list_roots(
    send: &mut SendStream,
    media: &MediaHostContext,
    session_id: &str,
) -> Result<()> {
    if let Err((code, msg)) =
        authorize_sidecar_session(media, session_id, SessionPermissions::FILE_TRANSFER)
    {
        return send_error_and_finish(send, code, msg).await;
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
    write_json_line(send, &SidecarResponse::Roots { volumes }).await?;
    let _ = send.finish();
    Ok(())
}

pub(super) async fn handle_fs_list_dir(
    send: &mut SendStream,
    media: &MediaHostContext,
    session_id: &str,
    path: String,
    include_hidden: bool,
) -> Result<()> {
    if let Err((code, msg)) =
        authorize_sidecar_session(media, session_id, SessionPermissions::FILE_TRANSFER)
    {
        return send_error_and_finish(send, code, msg).await;
    }
    let dir_path = PathBuf::from(&path);
    let res = tokio::task::spawn_blocking(
        move || -> std::result::Result<Vec<SidecarFsEntry>, (&'static str, String)> {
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
        },
    )
    .await
    .context("list_directory panicked")?;
    match res {
        Ok(wire) => {
            write_json_line(
                send,
                &SidecarResponse::DirEntries {
                    path,
                    entries: wire,
                },
            )
            .await?;
        }
        Err((code, message)) => {
            write_json_line(
                send,
                &SidecarResponse::Error {
                    code: code.to_owned(),
                    message,
                },
            )
            .await?;
        }
    }
    let _ = send.finish();
    Ok(())
}

pub(super) async fn handle_fs_read_chunk(
    send: &mut SendStream,
    media: &MediaHostContext,
    session_id: &str,
    path: String,
    offset: u64,
    length: u32,
) -> Result<()> {
    let has_file_transfer =
        authorize_sidecar_session(media, session_id, SessionPermissions::FILE_TRANSFER).is_ok();
    let clipboard_scope = if has_file_transfer {
        None
    } else {
        if let Err((code, msg)) =
            authorize_sidecar_session(media, session_id, SessionPermissions::CLIPBOARD)
        {
            return send_error_and_finish(send, code, msg).await;
        }
        // 仅持有剪贴板权限时，只允许读取本会话受控暂存目录或被控端当前剪贴板白名单内的文件。
        Some((
            media
                .sidecar_state
                .staging_root
                .join(format!("received-{session_id}")),
            std::sync::Arc::clone(&media.sidecar_state),
        ))
    };
    let chunk_len = length.clamp(1, MAX_READ_CHUNK_BYTES);
    let file_path = PathBuf::from(&path);
    let res = tokio::task::spawn_blocking(move || -> std::result::Result<_, (&'static str, String)> {
        if is_forbidden_identity_path(&file_path) {
            return Err((
                "permission_denied",
                "access to KenFutRemote identity key directory is forbidden".to_owned(),
            ));
        }
        if let Some((scope_dir, sidecar_state)) = clipboard_scope {
            let canon_scope = std::fs::canonicalize(&scope_dir).unwrap_or(scope_dir);
            let canon_file = std::fs::canonicalize(&file_path)
                .map_err(|e| ("io_error", e.to_string()))?;
            if !canon_file.starts_with(&canon_scope) && !sidecar_state.is_offered_path(&canon_file)
            {
                return Err((
                    "permission_denied",
                    "clipboard-only session may only read staged or offered clipboard files"
                        .to_owned(),
                ));
            }
        }
        let total_bytes = std::fs::metadata(&file_path)
            .map_err(|e| ("io_error", e.to_string()))?
            .len();
        let chunk = browser::read_file_chunk(&file_path, offset, chunk_len)
            .map_err(|e| ("io_error", e.to_string()))?;
        let eof = offset.saturating_add(chunk.data.len() as u64) >= total_bytes
            || chunk.data.is_empty();
        Ok((chunk, total_bytes, eof))
    })
    .await
    .context("read_file_chunk panicked")?;
    match res {
        Ok((chunk, total_bytes, eof)) => {
            write_json_line(
                send,
                &SidecarResponse::FileChunk {
                    chunk,
                    total_bytes,
                    eof,
                },
            )
            .await?;
        }
        Err((code, message)) => {
            write_json_line(
                send,
                &SidecarResponse::Error {
                    code: code.to_owned(),
                    message,
                },
            )
            .await?;
        }
    }
    let _ = send.finish();
    Ok(())
}

pub(super) async fn handle_fs_write_chunk(
    send: &mut SendStream,
    media: &MediaHostContext,
    session_id: &str,
    path: String,
    offset: u64,
    data: Vec<u8>,
    truncate: bool,
) -> Result<()> {
    if let Err((code, msg)) =
        authorize_sidecar_session(media, session_id, SessionPermissions::FILE_TRANSFER)
    {
        return send_error_and_finish(send, code, msg).await;
    }
    let file_path = PathBuf::from(&path);
    let res = tokio::task::spawn_blocking(move || -> std::result::Result<u64, (&'static str, String)> {
        if is_forbidden_identity_path(&file_path) {
            return Err((
                "permission_denied",
                "writing to KenFutRemote identity key directory is forbidden".to_owned(),
            ));
        }
        if let Some(parent) = file_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| ("io_error", e.to_string()))?;
        }
        let mut opts = OpenOptions::new();
        opts.create(true).write(true);
        if truncate && offset == 0 {
            opts.truncate(true);
        }
        let mut file = opts.open(&file_path).map_err(|e| ("io_error", e.to_string()))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| ("io_error", e.to_string()))?;
        file.write_all(&data).map_err(|e| ("io_error", e.to_string()))?;
        file.flush().map_err(|e| ("io_error", e.to_string()))?;
        Ok(data.len() as u64)
    })
    .await
    .context("write_file_chunk panicked")?;
    match res {
        Ok(bytes_written) => {
            write_json_line(send, &SidecarResponse::WriteAck { bytes_written }).await?;
        }
        Err((code, message)) => {
            write_json_line(
                send,
                &SidecarResponse::Error {
                    code: code.to_owned(),
                    message,
                },
            )
            .await?;
        }
    }
    let _ = send.finish();
    Ok(())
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
                    SidecarResponse::Error { code, message } => bail!("{code}: {message}"),
                    other => bail!("unexpected response: {other:?}"),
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
            .context("file upload chunk timed out")??;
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
