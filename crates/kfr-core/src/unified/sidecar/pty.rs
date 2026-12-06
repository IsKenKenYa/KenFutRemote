//! Sidecar remote PTY server & client over `kfr-sidecar-v1`.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use kfr_protocol::extensions::media::SessionPermissions;
use kfr_protocol::extensions::sidecar::{
    SIDECAR_ALPN, SidecarRequest, SidecarResponse, TerminalOpenRequest, TerminalResize,
    TerminalStreamFrame,
};
use quinn::{Connection, RecvStream, SendStream};
use tokio::io::BufReader;
use tokio::sync::{Notify, mpsc};
use tokio::time::timeout;

use crate::extensions::terminal::pty::{PtySession, PtySpawnConfig};
use crate::unified::media::{MediaHostContext, media_runtime};

use super::{
    MAX_SIDECAR_LINE_BYTES, STREAM_IO_TIMEOUT, authorize_sidecar_session, dial_alpn,
    read_json_line, send_error_and_finish, write_json_line,
};

pub(super) async fn serve_remote_pty(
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
        while let Ok(frame) =
            read_json_line::<_, TerminalStreamFrame>(&mut reader, MAX_SIDECAR_LINE_BYTES).await
        {
            let is_close = matches!(frame, TerminalStreamFrame::Close);
            if in_tx.send(frame).await.is_err() || is_close {
                break;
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
            let open = SidecarRequest::TerminalOpen {
                session_id: session_id.to_owned(),
                request: TerminalOpenRequest {
                    session_id: session_id.to_owned(),
                    cols: cols.max(20),
                    rows: rows.max(5),
                    allow_nested: false,
                },
            };
            write_json_line(&mut send, &open).await?;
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
