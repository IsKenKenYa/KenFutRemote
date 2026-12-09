//! Single-port (`:52888`) TCP port forwarding server & client over `kfr-portfwd-v1`.

use std::net::SocketAddr;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use kfr_protocol::extensions::media::SessionPermissions;
use kfr_protocol::extensions::sidecar::{
    PORT_FORWARD_ALPN, PortForwardOpen, PortForwardRule, PortForwardStatus,
};
use quinn::{Connection, RecvStream, SendStream};
use tokio::io::{self, BufReader};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::extensions::port_forward::{PortForwardRegistry, validate_rule};
use crate::unified::media::MediaHostContext;

use super::{
    STREAM_IO_TIMEOUT, SidecarTransport, authorize_sidecar_session, read_json_line, sidecar_runtime, write_json_line,
};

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
            if let Err(error) = handle_port_forward_stream(conn_clone, stream.0, stream.1, &media, None).await {
                tracing::trace!(%error, "port forward stream failed");
            }
        });
    }
}

pub(super) async fn handle_port_forward_stream(
    conn: Connection,
    mut send: SendStream,
    recv: RecvStream,
    media: &MediaHostContext,
    bound_session: Option<&str>,
) -> Result<()> {
    let mut reader = BufReader::new(recv);
    let open: PortForwardOpen = timeout(
        STREAM_IO_TIMEOUT,
        read_json_line(&mut reader, 8 * 1024),
    )
    .await
    .context("port forward open timed out")??;

    let authorization = if bound_session.is_some_and(|id| id != open.session_id) {
        Err(("unauthorized", "port forward session mismatch"))
    } else {
        authorize_sidecar_session(media, &open.session_id, SessionPermissions::PORT_FORWARD)
    };
    if let Err((_, msg)) = authorization {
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
    let target = tokio::select! {
        _ = conn.closed() => return Ok(()),
        result = open_loopback_target(&mut registry, open.rule) => result,
    };
    let mut tcp = match target {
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
        res = io::copy_bidirectional(&mut tunnel, &mut tcp) => { res?; }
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
        let rt = sidecar_runtime()?;
        let (transport, listener) = rt.block_on(async {
            let transport = SidecarTransport::connect(endpoint, spki_hex, session_id, PORT_FORWARD_ALPN).await?;
            let listener = TcpListener::bind(bind_addr)
                .await
                .with_context(|| format!("failed to bind local port forward listener {bind_addr}"))?;
            Ok::<_, anyhow::Error>((Arc::new(transport), listener))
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
            let mut tunnels = tokio::task::JoinSet::new();
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = transport.connection.closed() => break,
                    _ = tunnels.join_next(), if !tunnels.is_empty() => {}
                    accepted = listener.accept() => {
                        let Ok((mut tcp, _)) = accepted else { break };
                        let transport = transport.clone();
                        let open = PortForwardOpen {
                            session_id: session_owned.clone(),
                            rule: rule.clone(),
                        };
                        let tx_t = Arc::clone(&tx_c);
                        let rx_t = Arc::clone(&rx_c);
                        let err_t = Arc::clone(&err_c);
                        tunnels.spawn(async move {
                            let res: Result<()> = async {
                                let (mut send, recv) = transport.open().await?;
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
            tunnels.shutdown().await;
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
        if let Ok(rt) = sidecar_runtime()
            && let Ok(mut g) = self.worker.lock()
            && let Some(h) = g.take()
        {
            let _ = rt.block_on(h);
        }
    }
}
