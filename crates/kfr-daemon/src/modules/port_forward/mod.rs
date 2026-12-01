//! TCP forwarding over an authenticated QUIC connection.

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use kfr_core::extensions::port_forward::{PortForwardRegistry, validate_rule};
use kfr_protocol::extensions::sidecar::{PortForwardRule, PortForwardStatus};
use quinn::{Connection, RecvStream, SendStream, crypto::rustls::HandshakeData};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{self, AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::time::timeout;

pub use kfr_core::extensions::port_forward::FORBIDDEN_ADMIN_PORT;

/// Set this ALPN in both peer TLS configurations.
pub const PORT_FORWARD_ALPN: &[u8] = b"kfr-portfwd-v1";

const MAX_RULE_BYTES: usize = 4 * 1024;
const MAX_STATUS_BYTES: usize = 8 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Validate the rule before binding the client-side TCP listener.
pub async fn bind_local_listener(rule: &PortForwardRule) -> Result<TcpListener> {
    Ok(TcpListener::bind(validate_rule(rule)?).await?)
}

/// Accept one client TCP connection and relay it over a new QUIC stream.
/// The returned counters are bytes sent to and received from the remote target.
pub async fn forward_tcp_over_quic(
    connection: &Connection,
    rule: &PortForwardRule,
    listener: &TcpListener,
) -> Result<(u64, u64)> {
    let bind = validate_rule(rule)?;
    ensure!(
        listener.local_addr()? == bind,
        "TCP listener does not match the forward rule"
    );
    check_alpn(connection)?;
    let (mut tcp, _) = listener.accept().await?;

    let mut tunnel = timeout(HANDSHAKE_TIMEOUT, async {
        let (mut send, recv) = connection.open_bi().await?;
        let mut recv = BufReader::new(recv);
        write_json_line(&mut send, rule, MAX_RULE_BYTES).await?;
        let status: PortForwardStatus = read_json_line(&mut recv, MAX_STATUS_BYTES).await?;
        ensure!(
            status.id == rule.id,
            "port forward acknowledgement ID mismatch"
        );
        if let Some(error) = status.error {
            anyhow::bail!("port forward rejected: {error}");
        }
        ensure!(status.active, "port forward was not activated");
        Ok(io::join(recv, send))
    })
    .await
    .context("port forward acknowledgement timed out")??;

    Ok(io::copy_bidirectional(&mut tcp, &mut tunnel).await?)
}

/// Serve one stream from an authenticated peer that is authorized to forward TCP.
/// Loopback targets are allowed by default. Other resolved addresses must match
/// an entry in the server's allowlist, including its port.
/// The counters use the same target-relative directions as the client.
pub async fn serve_port_forward_stream(
    connection: &Connection,
    allowed_targets: &[SocketAddr],
) -> Result<(u64, u64)> {
    check_alpn(connection)?;
    let (mut send, recv) = connection.accept_bi().await?;
    let mut recv = BufReader::new(recv);
    let rule: PortForwardRule =
        timeout(HANDSHAKE_TIMEOUT, read_json_line(&mut recv, MAX_RULE_BYTES))
            .await
            .context("port forward rule timed out")??;

    let mut registry = PortForwardRegistry::default();
    let id = rule.id.clone();
    let mut tcp = match open_target(&mut registry, rule, allowed_targets).await {
        Ok(tcp) => tcp,
        Err(error) => {
            let status = PortForwardStatus {
                id,
                active: false,
                bytes_tx: 0,
                bytes_rx: 0,
                error: Some(error.to_string()),
            };
            send_status(&mut send, &status).await?;
            send.finish()?;
            return Err(error);
        }
    };

    registry.activate(&id)?;
    let status = registry
        .status(&id)
        .context("missing port forward status")?;
    send_status(&mut send, status).await?;

    // Tokio uses fixed-size buffers and propagates EOF as a half-close.
    // Tie relay cleanup to QUIC connection closure so silent TCP targets never leak after disconnect.
    let mut tunnel = io::join(recv, send);
    tokio::select! {
        res = io::copy_bidirectional(&mut tunnel, &mut tcp) => Ok(res?),
        _ = connection.closed() => Ok((0, 0)),
    }
}

async fn open_target(
    registry: &mut PortForwardRegistry,
    rule: PortForwardRule,
    allowed_targets: &[SocketAddr],
) -> Result<TcpStream> {
    let id = rule.id.clone();
    registry.register(rule)?;
    let rule = registry.rule(&id).context("missing port forward rule")?;
    timeout(HANDSHAKE_TIMEOUT, async {
        let targets: Vec<_> = lookup_host((rule.remote_host.as_str(), rule.remote_port))
            .await
            .context("could not resolve TCP target")?
            .filter(|target| {
                target.ip().to_canonical().is_loopback() || allowed_targets.contains(target)
            })
            .collect();
        ensure!(!targets.is_empty(), "TCP target is not allowed");
        TcpStream::connect(targets.as_slice())
            .await
            .context("could not connect to TCP target")
    })
    .await
    .context("TCP target connection timed out")?
}

async fn send_status(send: &mut SendStream, status: &PortForwardStatus) -> Result<()> {
    timeout(
        HANDSHAKE_TIMEOUT,
        write_json_line(send, status, MAX_STATUS_BYTES),
    )
    .await
    .context("port forward status timed out")?
}

fn check_alpn(connection: &Connection) -> Result<()> {
    let handshake = connection
        .handshake_data()
        .and_then(|data| data.downcast::<HandshakeData>().ok())
        .context("missing port forward TLS handshake")?;
    ensure!(
        handshake.protocol.as_deref() == Some(PORT_FORWARD_ALPN),
        "unexpected port forward ALPN"
    );
    Ok(())
}

async fn read_json_line<T: DeserializeOwned>(
    recv: &mut BufReader<RecvStream>,
    limit: usize,
) -> Result<T> {
    let mut line = Vec::new();
    recv.take((limit + 1) as u64)
        .read_until(b'\n', &mut line)
        .await?;
    ensure!(
        line.pop() == Some(b'\n'),
        "missing newline or oversized port forward frame"
    );
    Ok(serde_json::from_slice(&line)?)
}

async fn write_json_line(
    send: &mut SendStream,
    value: &impl Serialize,
    limit: usize,
) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    ensure!(line.len() <= limit, "oversized port forward frame");
    line.push(b'\n');
    send.write_all(&line).await?;
    Ok(())
}
