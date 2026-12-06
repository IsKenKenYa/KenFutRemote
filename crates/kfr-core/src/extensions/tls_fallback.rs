// SPDX-License-Identifier: AGPL-3.0-only
// Client-side L3 TCP/TLS 443 fallback tunnel and QUIC-to-L3 relay fallback scheduler in `kfr-core`.

use std::{future::Future, net::SocketAddr, time::Duration};

use anyhow::{Context, Result, ensure};
use kfr_protocol::extensions::tls_fallback::{
    FRAME_HEADER_LEN, FallbackFrameKind, MAX_FALLBACK_FRAME_BYTES, TICKET_HEX_LEN,
    decode_frame_header, encode_frame_header,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

const DEFAULT_FALLBACK_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_FALLBACK_PAIR_TIMEOUT: Duration = Duration::from_secs(15);

/// 客户端 L3 回退隧道句柄，用于 UDP 完全受阻环境下与 `kfr-server` 收发媒体/控制/输入帧。
pub struct TlsFallbackTunnel {
    stream: TcpStream,
    session_tag: u64,
}

impl TlsFallbackTunnel {
    pub async fn connect(addr: SocketAddr, ticket_id: &str) -> Result<Self> {
        ensure!(
            ticket_id.len() == TICKET_HEX_LEN && ticket_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid fallback ticket_id"
        );
        let mut stream = timeout(DEFAULT_FALLBACK_CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .with_context(|| format!("L3 fallback TCP connect to {addr} timed out"))?
            .with_context(|| format!("L3 fallback TCP connect to {addr} failed"))?;
        let _ = stream.set_nodelay(true);
        stream.write_all(ticket_id.as_bytes()).await?;
        let mut tag_buf = [0u8; 8];
        timeout(DEFAULT_FALLBACK_PAIR_TIMEOUT, stream.read_exact(&mut tag_buf))
            .await
            .context("L3 fallback session_tag handshake timed out")??;
        Ok(Self {
            stream,
            session_tag: u64::from_be_bytes(tag_buf),
        })
    }

    pub fn session_tag(&self) -> u64 {
        self.session_tag
    }

    pub async fn send_frame(&mut self, kind: FallbackFrameKind, payload: &[u8]) -> Result<()> {
        let header = encode_frame_header(kind, payload.len()).ok_or_else(|| {
            anyhow::anyhow!(
                "fallback frame length {} exceeds max {}",
                payload.len(),
                MAX_FALLBACK_FRAME_BYTES
            )
        })?;
        self.stream.write_all(&header).await?;
        self.stream.write_all(payload).await?;
        Ok(())
    }

    pub async fn recv_frame(&mut self) -> Result<Option<(FallbackFrameKind, Vec<u8>)>> {
        let mut header = [0u8; FRAME_HEADER_LEN];
        match self.stream.read_exact(&mut header).await {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(err) => return Err(err.into()),
        }
        let (kind, len) = decode_frame_header(header)
            .ok_or_else(|| anyhow::anyhow!("malformed or oversized L3 fallback frame header"))?;
        let mut payload = vec![0u8; len];
        self.stream.read_exact(&mut payload).await?;
        Ok(Some((kind, payload)))
    }
}

/// 中转建连调度结果：主路径为 L2 QUIC Relay，UDP 超时不可达时无缝回退至 L3 TCP/TLS 隧道。
pub enum RelayTransportOutcome<Q> {
    Quic(Q),
    L3Fallback(TlsFallbackTunnel),
}

/// 优先尝试 QUIC Relay（带显式超时）；若失败或超时且提供了 `fallback_addr`，立即回退至 L3 隧道。
pub async fn connect_relay_with_l3_fallback<Q, F, Fut>(
    quic_timeout: Duration,
    quic_attempt: F,
    fallback_addr: Option<SocketAddr>,
    ticket_id: &str,
) -> Result<RelayTransportOutcome<Q>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Q>>,
{
    let quic_err = match timeout(quic_timeout, quic_attempt()).await {
        Ok(Ok(conn)) => return Ok(RelayTransportOutcome::Quic(conn)),
        Ok(Err(err)) => err,
        Err(_) => anyhow::anyhow!("QUIC relay connect timed out after {}ms", quic_timeout.as_millis()),
    };

    let Some(addr) = fallback_addr else {
        return Err(quic_err);
    };
    let tunnel = TlsFallbackTunnel::connect(addr, ticket_id).await?;
    Ok(RelayTransportOutcome::L3Fallback(tunnel))
}
