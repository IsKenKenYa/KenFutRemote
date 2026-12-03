use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use kfr_protocol::extensions::media::MEDIA_ALPN;
use quinn::{Endpoint, crypto::rustls::QuicClientConfig};
use rustls::client::Resumption;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::store::{KfrStateStore, normalize_endpoint};

use super::{LAN_DIRECT_ALPN, TofuClientVerifier, media_runtime};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HostProbeResultDto {
    pub endpoint: String,
    pub online: bool,
    pub rtt_ms: Option<u32>,
    pub spki_match: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UnifiedHostProbeResultDto {
    pub auth: HostProbeResultDto,
    pub media: HostProbeResultDto,
}

/// 使用已保存的 SPKI 校验 LAN Direct TLS 1.3；不消耗口令或触发认证限流。
pub fn probe_host(
    store: &Arc<KfrStateStore>,
    endpoint_raw: &str,
    timeout_ms: u32,
) -> HostProbeResultDto {
    let addr = match normalize_endpoint(endpoint_raw) {
        Ok(addr) => addr,
        Err(err) => return failure(endpoint_raw.trim(), format!("invalid_endpoint: {err}")),
    };
    let stored_pin = match store.resolve_stored_pin(&addr.to_string()) {
        Ok(pin) => pin,
        Err(err) => return failure(&addr.to_string(), format!("invalid_saved_pin: {err}")),
    };
    probe_alpn(addr, stored_pin, LAN_DIRECT_ALPN, timeout_ms)
}

/// 使用明确指定的 SPKI 分别验证两个 ALPN 的 TLS 1.3 握手；不认证用户或验证采集能力。
/// 同步 API，须在 Tokio 运行时之外调用。
pub fn probe_unified_host(
    addr: SocketAddr,
    expected_pin: [u8; 32],
    timeout_ms: u32,
) -> UnifiedHostProbeResultDto {
    UnifiedHostProbeResultDto {
        auth: probe_alpn(addr, Some(expected_pin), LAN_DIRECT_ALPN, timeout_ms),
        media: probe_alpn(addr, Some(expected_pin), MEDIA_ALPN, timeout_ms),
    }
}

fn failure(endpoint: &str, error: String) -> HostProbeResultDto {
    HostProbeResultDto {
        endpoint: endpoint.to_owned(),
        online: false,
        rtt_ms: None,
        spki_match: false,
        error: Some(error),
    }
}

fn probe_alpn(
    addr: SocketAddr,
    pin: Option<[u8; 32]>,
    alpn: &[u8],
    timeout_ms: u32,
) -> HostProbeResultDto {
    let endpoint_str = addr.to_string();
    let rt = match media_runtime() {
        Ok(r) => r,
        Err(err) => return failure(&endpoint_str, err.to_string()),
    };
    let budget = Duration::from_millis(u64::from(timeout_ms.clamp(250, 3_000)));
    let started = Instant::now();
    let outcome = rt.block_on(async move {
        let verifier = Arc::new(TofuClientVerifier::new(addr.ip(), pin));
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::clone(&verifier.provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth();
        tls.resumption = Resumption::disabled();
        tls.alpn_protocols = vec![alpn.to_vec()];
        let quic_cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        let bind_addr = match addr {
            SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
        };
        let mut ep = Endpoint::client(bind_addr)?;
        ep.set_default_client_config(quic_cfg);
        let connecting = ep.connect(addr, &addr.ip().to_string())?;
        let conn = timeout(budget, connecting)
            .await
            .map_err(|_| anyhow!("timeout"))?
            .map_err(|err| {
                if verifier.mismatch.get().is_some() {
                    anyhow!("spki_mismatch")
                } else {
                    anyhow!("handshake_failed: {err}")
                }
            })?;
        let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        conn.close(0u8.into(), b"probe");
        let established = verifier.established_pin().context("missing TLS pin")?;
        Ok::<_, anyhow::Error>((elapsed_ms, pin.is_none_or(|expected| expected == established)))
    });
    match outcome {
        Ok((rtt_ms, spki_match)) => HostProbeResultDto {
            endpoint: endpoint_str,
            online: true,
            rtt_ms: Some(rtt_ms),
            spki_match,
            error: None,
        },
        Err(err) => failure(&endpoint_str, err.to_string()),
    }
}
