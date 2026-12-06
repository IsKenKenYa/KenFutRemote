// SPDX-License-Identifier: AGPL-3.0-only
// Client-side L3 TLS 1.3 443 fallback tunnel (with SPKI SHA-256 pinning) and QUIC-to-L3 fallback scheduler.

use std::{future::Future, net::SocketAddr, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use kfr_protocol::extensions::tls_fallback::{
    FRAME_HEADER_LEN, FallbackFrameKind, MAX_FALLBACK_FRAME_BYTES, TICKET_HEX_LEN,
    decode_frame_header, encode_frame_header,
};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::ring::default_provider,
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client::TlsStream};

const DEFAULT_FALLBACK_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_FALLBACK_PAIR_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug)]
struct SpkiPinVerifier {
    expected_sha256: [u8; 32],
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for SpkiPinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        let parsed = ParsedCertificate::try_from(end_entity)
            .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        let digest = ring::digest::digest(
            &ring::digest::SHA256,
            parsed.subject_public_key_info().as_ref(),
        );
        if digest.as_ref() != self.expected_sha256 {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn decode_spki_hex(hex: &str) -> Result<[u8; 32]> {
    let trimmed = hex.trim();
    ensure!(trimmed.len() == 64, "expected 64-char SPKI SHA-256 hex");
    let mut out = [0u8; 32];
    for (idx, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let s = std::str::from_utf8(chunk)?;
        out[idx] = u8::from_str_radix(s, 16)?;
    }
    Ok(out)
}

/// 客户端 L3 TLS 1.3 回退隧道句柄，先完成 TLS 握手与 SPKI 校验再发送票据与媒体帧。
pub struct TlsFallbackTunnel {
    stream: TlsStream<TcpStream>,
    session_tag: u64,
}

impl TlsFallbackTunnel {
    pub async fn connect(
        addr: SocketAddr,
        expected_spki_sha256_hex: &str,
        ticket_id: &str,
    ) -> Result<Self> {
        ensure!(
            ticket_id.len() == TICKET_HEX_LEN && ticket_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid fallback ticket_id"
        );
        let expected_sha256 = decode_spki_hex(expected_spki_sha256_hex)?;
        let provider = Arc::new(default_provider());
        let verifier = Arc::new(SpkiPinVerifier {
            expected_sha256,
            provider: provider.clone(),
        });
        let tls_cfg = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(tls_cfg));

        let tcp = timeout(DEFAULT_FALLBACK_CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .with_context(|| format!("L3 fallback TCP connect to {addr} timed out"))?
            .with_context(|| format!("L3 fallback TCP connect to {addr} failed"))?;
        let _ = tcp.set_nodelay(true);
        let server_name = ServerName::try_from("kfr-relay.local")
            .map_err(|_| anyhow::anyhow!("invalid SNI name"))?;
        let mut stream = timeout(
            DEFAULT_FALLBACK_CONNECT_TIMEOUT,
            connector.connect(server_name, tcp),
        )
        .await
        .context("L3 fallback TLS 1.3 handshake timed out")?
        .context("L3 fallback TLS 1.3 handshake or SPKI pin verification failed")?;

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

/// 中转建连调度结果：主路径为 L2 QUIC Relay，UDP 超时不可达时无缝回退至 L3 TLS 1.3 隧道。
pub enum RelayTransportOutcome<Q> {
    Quic(Q),
    L3Fallback(TlsFallbackTunnel),
}

/// 优先尝试 QUIC Relay（带显式超时）；若失败或超时且提供了 `fallback_addr`，立即回退至 L3 TLS 1.3 隧道。
pub async fn connect_relay_with_l3_fallback<Q, F, Fut>(
    quic_timeout: Duration,
    quic_attempt: F,
    fallback_addr: Option<SocketAddr>,
    expected_spki_sha256_hex: &str,
    ticket_id: &str,
) -> Result<RelayTransportOutcome<Q>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Q>>,
{
    let quic_err = match timeout(quic_timeout, quic_attempt()).await {
        Ok(Ok(conn)) => return Ok(RelayTransportOutcome::Quic(conn)),
        Ok(Err(err)) => err,
        Err(_) => anyhow::anyhow!(
            "QUIC relay connect timed out after {}ms",
            quic_timeout.as_millis()
        ),
    };

    let Some(addr) = fallback_addr else {
        return Err(quic_err);
    };
    let tunnel = TlsFallbackTunnel::connect(addr, expected_spki_sha256_hex, ticket_id).await?;
    Ok(RelayTransportOutcome::L3Fallback(tunnel))
}
