//! Sidecar clipboard staging & materialization (pushing real file bytes to host staging dir).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail, ensure};
use kfr_protocol::extensions::media::SessionPermissions;
use kfr_protocol::extensions::sidecar::{
    FileOfferDescriptor, FileOfferList, FilePullRequest, SIDECAR_ALPN, SidecarRequest,
    SidecarResponse,
};
use quinn::SendStream;
use serde::Serialize;

use crate::extensions::clipboard::materializer;
use crate::unified::media::{MediaHostContext, media_runtime};

use super::{
    authorize_sidecar_session, dial_alpn, send_error_and_finish, send_sidecar_request,
    write_json_line,
};

/// 单文件剪贴板直接推送上限（4 MiB，确保单帧 JSON 序列化后远低于 20 MiB 行上限）。
const MAX_CLIPBOARD_STAGE_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CLIPBOARD_STAGE_FILES: usize = 32;

static CLIPBOARD_STAGE_REV: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StagedClipboardFile {
    pub name: String,
    pub size: u64,
    pub remote_path: String,
}

pub(super) async fn handle_clipboard_stage(
    send: &mut SendStream,
    media: &MediaHostContext,
    session_id: &str,
    offer: FileOfferList,
) -> Result<()> {
    if let Err((code, msg)) =
        authorize_sidecar_session(media, session_id, SessionPermissions::CLIPBOARD)
    {
        return send_error_and_finish(send, code, msg).await;
    }
    let state = Arc::clone(&media.sidecar_state);
    let sid = session_id.to_owned();
    let res = tokio::task::spawn_blocking(move || {
        let mut guard = state
            .materializers
            .lock()
            .map_err(|_| anyhow!("materializer lock poisoned"))?;
        let mat = guard.entry(sid.clone()).or_insert_with(|| {
            materializer::ClipboardFileMaterializer::new(sid, state.staging_root.clone())
        });
        let marker = mat.publish_remote_offer(offer)?;
        Ok::<_, anyhow::Error>(marker.map(|m| (m.revision, m.marker_path)))
    })
    .await
    .context("clipboard stage panicked")?;
    match res {
        Ok(Some((revision, marker_path))) => {
            write_json_line(
                send,
                &SidecarResponse::ClipboardStaged {
                    revision,
                    marker_path: Some(marker_path.to_string_lossy().into_owned()),
                },
            )
            .await?;
        }
        Ok(None) => {
            write_json_line(
                send,
                &SidecarResponse::ClipboardStaged {
                    revision: 0,
                    marker_path: None,
                },
            )
            .await?;
        }
        Err(err) => {
            write_json_line(
                send,
                &SidecarResponse::Error {
                    code: "clipboard_error".to_owned(),
                    message: err.to_string(),
                },
            )
            .await?;
        }
    }
    let _ = send.finish();
    Ok(())
}

pub(super) async fn handle_clipboard_materialize(
    send: &mut SendStream,
    media: &MediaHostContext,
    session_id: &str,
    pull: FilePullRequest,
    data: Vec<u8>,
    target_dir: String,
) -> Result<()> {
    if let Err((code, msg)) =
        authorize_sidecar_session(media, session_id, SessionPermissions::CLIPBOARD)
    {
        return send_error_and_finish(send, code, msg).await;
    }
    let state = Arc::clone(&media.sidecar_state);
    let sid = session_id.to_owned();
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
        let final_path = mat.materialize_file(&active_pull, &safe_dest, &relative_path, &data)?;
        Ok::<_, anyhow::Error>(final_path)
    })
    .await
    .context("clipboard materialize panicked")?;
    match res {
        Ok(final_path) => {
            write_json_line(
                send,
                &SidecarResponse::ClipboardMaterialized {
                    final_path: final_path.to_string_lossy().into_owned(),
                },
            )
            .await?;
        }
        Err(err) => {
            write_json_line(
                send,
                &SidecarResponse::Error {
                    code: "clipboard_error".to_owned(),
                    message: err.to_string(),
                },
            )
            .await?;
        }
    }
    let _ = send.finish();
    Ok(())
}

/// 读取主控端本地文件字节并通过单条 `kfr-sidecar-v1` 连接执行 `ClipboardStage` + `ClipboardMaterialize`，
/// 返回已在被控端受控暂存目录落盘的文件列表（含被控端本地路径）。
pub fn sidecar_clipboard_stage_files(
    endpoint: &str,
    spki_hex: &str,
    session_id: &str,
    local_paths: &[PathBuf],
) -> Result<(u64, Vec<StagedClipboardFile>)> {
    ensure!(!local_paths.is_empty(), "no local files to stage");

    let mut payloads: Vec<(u64, String, Vec<u8>)> = Vec::new();
    let mut skipped_over_limit = local_paths.len().saturating_sub(MAX_CLIPBOARD_STAGE_FILES);
    for path in local_paths.iter().take(MAX_CLIPBOARD_STAGE_FILES) {
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if meta.len() > MAX_CLIPBOARD_STAGE_FILE_BYTES {
            skipped_over_limit += 1;
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let file_id = (payloads.len() as u64) + 1;
        payloads.push((file_id, name.to_owned(), bytes));
    }
    if payloads.is_empty() && skipped_over_limit > 0 {
        bail!("文件超出 4 MiB 剪贴板快传上限，请使用双栏文件传输");
    }
    ensure!(
        !payloads.is_empty(),
        "no readable local files within clipboard stage limit"
    );

    let revision = CLIPBOARD_STAGE_REV.fetch_add(1, Ordering::Relaxed);
    let offer = FileOfferList {
        session_token: session_id.to_owned(),
        revision,
        files: payloads
            .iter()
            .map(|(file_id, name, bytes)| FileOfferDescriptor {
                file_id: *file_id,
                relative_path: name.clone(),
                size_bytes: bytes.len() as u64,
                mime: None,
            })
            .collect(),
    };

    let rt = media_runtime().map_err(|e| anyhow!(e))?;
    let ep_str = endpoint.to_owned();
    let spki = spki_hex.to_owned();
    let sid = session_id.to_owned();
    rt.block_on(async move {
        let (ep, conn) = dial_alpn(&ep_str, &spki, SIDECAR_ALPN).await?;
        let stage_res: Result<Vec<StagedClipboardFile>> = async {
            let staged = send_sidecar_request(
                &conn,
                &SidecarRequest::ClipboardStage {
                    session_id: sid.clone(),
                    offer,
                },
            )
            .await?;
            match staged {
                SidecarResponse::ClipboardStaged { .. } => {}
                SidecarResponse::Error { code, message } => bail!("{code}: {message}"),
                other => bail!("unexpected clipboard_stage response: {other:?}"),
            }

            let mut out = Vec::with_capacity(payloads.len());
            for (file_id, name, data) in payloads {
                let size = data.len() as u64;
                let mat = send_sidecar_request(
                    &conn,
                    &SidecarRequest::ClipboardMaterialize {
                        session_id: sid.clone(),
                        pull: FilePullRequest {
                            session_token: sid.clone(),
                            revision,
                            file_id,
                            attempt_id: 1,
                        },
                        data,
                        target_dir: String::new(),
                    },
                )
                .await?;
                match mat {
                    SidecarResponse::ClipboardMaterialized { final_path } => {
                        out.push(StagedClipboardFile {
                            name,
                            size,
                            remote_path: final_path,
                        });
                    }
                    SidecarResponse::Error { code, message } => bail!("{code}: {message}"),
                    other => bail!("unexpected clipboard_materialize response: {other:?}"),
                }
            }
            Ok(out)
        }
        .await;

        conn.close(0u8.into(), b"done");
        ep.wait_idle().await;
        stage_res.map(|files| (revision, files))
    })
}
