use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use quinn::crypto::rustls::{HandshakeData, QuicClientConfig, QuicServerConfig};
use quinn::{Connection, Endpoint, ReadExactError, RecvStream, SendStream, TransportConfig};
use serde::{Serialize, de::DeserializeOwned};

pub use kfr_protocol::extensions::sidecar::SIDECAR_ALPN;

pub(super) const MAX_STREAMS: u8 = 4;
const IO_TIMEOUT: Duration = Duration::from_secs(15);

/// Bind a Sidecar server with the caller's TLS identity and authentication policy.
pub fn server_endpoint(bind: SocketAddr, mut tls: rustls::ServerConfig) -> Result<Endpoint> {
    tls.alpn_protocols = vec![SIDECAR_ALPN.to_vec()];
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    config.transport_config(transport());
    Ok(Endpoint::server(config, bind)?)
}

/// Bind a Sidecar client with the caller's certificate trust policy.
pub fn client_endpoint(bind: SocketAddr, mut tls: rustls::ClientConfig) -> Result<Endpoint> {
    tls.alpn_protocols = vec![SIDECAR_ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(transport());
    let mut endpoint = Endpoint::client(bind)?;
    endpoint.set_default_client_config(config);
    Ok(endpoint)
}

fn transport() -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config
        .max_concurrent_bidi_streams(MAX_STREAMS.into())
        .max_concurrent_uni_streams(0u8.into())
        .stream_receive_window((256 * 1024u32).into())
        .receive_window((1024 * 1024u32).into())
        .send_window(1024 * 1024)
        .datagram_receive_buffer_size(None);
    Arc::new(config)
}

pub(super) fn check_alpn(connection: &Connection) -> Result<()> {
    let handshake = connection
        .handshake_data()
        .and_then(|data| data.downcast::<HandshakeData>().ok())
        .context("missing Sidecar TLS handshake")?;
    ensure!(
        handshake.protocol.as_deref() == Some(SIDECAR_ALPN),
        "unexpected Sidecar ALPN"
    );
    Ok(())
}

pub(super) async fn with_timeout<T>(future: impl Future<Output = T>) -> Result<T> {
    tokio::time::timeout(IO_TIMEOUT, future)
        .await
        .context("Sidecar stream timed out")
}

pub(super) async fn expect_end(recv: &mut RecvStream) -> Result<()> {
    with_timeout(recv.read_to_end(0)).await??;
    Ok(())
}

// A four-byte big-endian size followed by the shared wire type as JSON.
pub(in crate::modules) async fn read_frame<T: DeserializeOwned>(
    recv: &mut RecvStream,
    limit: usize,
) -> Result<Option<T>> {
    with_timeout(async {
        let mut header = [0; 4];
        match recv.read_exact(&mut header).await {
            Err(ReadExactError::FinishedEarly(0)) => return Ok(None),
            result => result?,
        }
        let size = u32::from_be_bytes(header) as usize;
        ensure!(size <= limit, "Sidecar frame exceeds its size limit");
        let mut body = vec![0; size];
        recv.read_exact(&mut body).await?;
        Ok(Some(serde_json::from_slice(&body)?))
    })
    .await?
}

pub(in crate::modules) async fn write_frame<T: Serialize>(
    send: &mut SendStream,
    value: &T,
    limit: usize,
) -> Result<()> {
    let frame = encode_frame(value, limit)?;
    with_timeout(send.write_all(&frame)).await??;
    Ok(())
}

pub(super) fn encode_frame(value: &impl Serialize, limit: usize) -> Result<Vec<u8>> {
    let mut frame = vec![0; 4];
    serde_json::to_writer(&mut frame, value)?;
    let size = frame.len() - 4;
    ensure!(size <= limit, "Sidecar frame exceeds its size limit");
    frame[..4].copy_from_slice(&(size as u32).to_be_bytes());
    Ok(frame)
}
