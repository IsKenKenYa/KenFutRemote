//! Single-port (`:52888`) Direct Client auth: PublicKeyAuth (Ed25519 unattended) + PasscodeAuth + fail-closed TOFU.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, anyhow, bail, ensure};
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::lan_direct::{LanBootstrapRequest, LanBootstrapResponse};
use quinn::Endpoint;
use quinn::crypto::rustls::QuicClientConfig;
use rustls::client::{
    Resumption,
    danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error as TlsError, SignatureScheme};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::store::{
    KfrStateStore, SavedDirectHost, decode_hex_fixed, device_id_from_spki_hex, encode_hex, normalize_endpoint,
    now_unix_secs, spki_sha256,
};

use super::auth::{generate_random_hex, platform_to_str};
use super::host::LAN_DIRECT_ALPN;
use super::media::{MediaIdentity, media_runtime, record_media_identity};

mod probe;
pub use probe::{HostProbeResultDto, UnifiedHostProbeResultDto, probe_host, probe_unified_host};

const MAX_BOOTSTRAP_BYTES: usize = 8 * 1024;

#[derive(Debug)]
struct TofuClientVerifier {
    expected_ip: std::net::IpAddr,
    pin: Mutex<Option<[u8; 32]>>,
    mismatch: OnceLock<([u8; 32], [u8; 32])>,
    provider: Arc<CryptoProvider>,
}

impl TofuClientVerifier {
    fn new(expected_ip: std::net::IpAddr, stored_pin: Option<[u8; 32]>) -> Self {
        Self {
            expected_ip,
            pin: Mutex::new(stored_pin),
            mismatch: OnceLock::new(),
            provider: Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        }
    }

    fn established_pin(&self) -> Option<[u8; 32]> {
        self.pin.lock().ok().and_then(|g| *g)
    }

    fn check(&self, expected: [u8; 32], presented: [u8; 32]) -> Result<(), TlsError> {
        if expected == presented {
            return Ok(());
        }
        let _ = self.mismatch.set((expected, presented));
        Err(TlsError::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ))
    }
}

impl ServerCertVerifier for TofuClientVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if *server_name != ServerName::IpAddress(self.expected_ip.into()) {
            return Err(TlsError::InvalidCertificate(CertificateError::NotValidForName));
        }
        let fp = spki_sha256(end_entity)
            .map_err(|_| TlsError::InvalidCertificate(CertificateError::BadEncoding))?;
        if let Some(expected) = self.established_pin() {
            self.check(expected, fp)?;
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("kfr-lan-direct-v1 requires TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let proof = verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )?;
        let fp = spki_sha256(cert)
            .map_err(|_| TlsError::InvalidCertificate(CertificateError::BadEncoding))?;
        let mut guard = self
            .pin
            .lock()
            .map_err(|_| TlsError::General("TOFU verifier lock poisoned".into()))?;
        self.check(*guard.get_or_insert(fp), fp)?;
        Ok(proof)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectConnectResultDto {
    pub ok: bool,
    pub accepted: bool,
    pub paired: bool,
    pub needs_passcode: bool,
    pub endpoint: String,
    /// TLS 握手完成（ok=true）即可确认身份，不受 accepted 授权结果影响。
    pub device_id: String,
    pub media_endpoint: String,
    pub host_display_name: String,
    pub host_platform: String,
    pub spki_sha256_hex: String,
    pub session_id: Option<String>,
    pub reason: Option<String>,
    pub error: Option<String>,
}

pub fn direct_connect(
    store: &KfrStateStore,
    endpoint_raw: &str,
    passcode: Option<&str>,
    pair_permanently: bool,
    client_display_name: &str,
    client_platform: DevicePlatform,
    timeout_ms: u32,
) -> DirectConnectResultDto {
    direct_connect_inner(
        store,
        endpoint_raw,
        passcode,
        pair_permanently,
        client_display_name,
        client_platform,
        timeout_ms,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn direct_connect_inner(
    store: &KfrStateStore,
    endpoint_raw: &str,
    passcode: Option<&str>,
    pair_permanently: bool,
    client_display_name: &str,
    client_platform: DevicePlatform,
    timeout_ms: u32,
    prebound_socket: Option<std::net::UdpSocket>,
    pin_override: Option<[u8; 32]>,
) -> DirectConnectResultDto {
    let endpoint = match normalize_endpoint(endpoint_raw) {
        Ok(ep) => ep,
        Err(err) => return err_result(endpoint_raw, format!("invalid_endpoint: {err}")),
    };
    let endpoint_str = endpoint.to_string();
    let stored_pin = match pin_override {
        Some(pin) => Some(pin),
        None => match store.resolve_stored_pin(&endpoint_str) {
            Ok(pin) => pin,
            Err(err) => return err_result(&endpoint_str, format!("invalid_saved_pin: {err}")),
        },
    };
    let snap = match store.snapshot() {
        Ok(s) => s,
        Err(err) => return err_result(&endpoint_str, err.to_string()),
    };
    let identity = store.identity();
    let rt = match media_runtime() {
        Ok(r) => r,
        Err(err) => return err_result(&endpoint_str, err.to_string()),
    };

    let deadline = Duration::from_millis(u64::from(timeout_ms.clamp(1000, 15000)));
    let code_trimmed = passcode.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let local_id = snap.local_device_id.clone();
    let local_name = if client_display_name.trim().is_empty() {
        snap.local_display_name.clone()
    } else {
        client_display_name.trim().to_owned()
    };

    let outcome = rt.block_on(async move {
        let verifier = Arc::new(TofuClientVerifier::new(endpoint.ip(), stored_pin));
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::clone(&verifier.provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth();
        tls.resumption = Resumption::disabled();
        tls.alpn_protocols = vec![LAN_DIRECT_ALPN.to_vec()];
        let quic = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        let mut client_ep = match prebound_socket {
            Some(std_sock) => Endpoint::new(
                quinn::EndpointConfig::default(),
                None,
                std_sock,
                Arc::new(quinn::TokioRuntime),
            )?,
            None => {
                let local_bind = match endpoint {
                    SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
                    SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
                };
                crate::udp::bind_quic_endpoint(local_bind, None)?
            }
        };
        client_ep.set_default_client_config(quic);

        let res = timeout(deadline, async {
            let conn = client_ep
                .connect(endpoint, &endpoint.ip().to_string())?
                .await
                .map_err(|err| {
                    if let Some((exp, got)) = verifier.mismatch.get() {
                        anyhow!(
                            "spki_mismatch: expected {}..., got {}...",
                            &encode_hex(exp)[..12],
                            &encode_hex(got)[..12]
                        )
                    } else {
                        anyhow!("tls_handshake_failed: {err}")
                    }
                })?;

            let fp = verifier
                .established_pin()
                .context("TLS handshake did not establish SPKI pin")?;
            let host_spki_hex = encode_hex(&fp);
            let device_id = device_id_from_spki_hex(&host_spki_hex)?;
            let request = if let Some(code) = code_trimmed {
                LanBootstrapRequest {
                    passcode: code,
                    client_device_id: local_id,
                    client_platform,
                    client_display_name: Some(local_name),
                    client_ed25519_pub_hex: Some(identity.ed25519_pub_hex.clone()),
                    pair_permanently,
                    auth_timestamp_unix: None,
                    auth_nonce_hex: None,
                    auth_signature_hex: None,
                }
            } else {
                let ts = now_unix_secs();
                let nonce = generate_random_hex::<16>()?;
                let sig = identity.sign_unattended(&host_spki_hex, &local_id, ts, &nonce);
                LanBootstrapRequest {
                    passcode: String::new(),
                    client_device_id: local_id,
                    client_platform,
                    client_display_name: Some(local_name),
                    client_ed25519_pub_hex: Some(identity.ed25519_pub_hex.clone()),
                    pair_permanently: false,
                    auth_timestamp_unix: Some(ts),
                    auth_nonce_hex: Some(nonce),
                    auth_signature_hex: Some(sig),
                }
            };

            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(&serde_json::to_vec(&request)?).await?;
            send.finish()?;
            let raw = recv.read_to_end(MAX_BOOTSTRAP_BYTES).await?;
            let resp: LanBootstrapResponse = serde_json::from_slice(&raw)?;
            ensure!(
                resp.spki_sha256_hex.eq_ignore_ascii_case(&host_spki_hex),
                "spki_mismatch: response SPKI does not match TLS certificate"
            );
            conn.close(0u8.into(), b"done");
            Ok::<_, anyhow::Error>((resp, host_spki_hex, device_id))
        })
        .await;

        client_ep.wait_idle().await;
        match res {
            Ok(inner) => inner,
            Err(_) => bail!("timeout: connecting to {endpoint} timed out"),
        }
    });

    match outcome {
        Ok((resp, spki_hex, device_id)) => {
            let existing = store.find_host_by_device_id(&device_id).or_else(|| {
                store.find_host(&endpoint_str).filter(|h| h.device_id.is_empty())
            });
            let host_pub = match resp.host_ed25519_pub_hex.as_deref().map(decode_hex_fixed::<32>).transpose() {
                Ok(key) => key.map(|key| encode_hex(&key)),
                Err(_) => return err_result(&endpoint_str, "identity_mismatch".into()),
            };
            let known = existing.as_ref().and_then(|host| host.host_ed25519_pub_hex.as_ref());
            if let (Some(known), Some(presented)) = (known, host_pub.as_ref()) && known != presented {
                return err_result(&endpoint_str, "identity_mismatch".into());
            }
            let host_pub = host_pub.or_else(|| known.cloned());
            let media_port = if resp.media_port == 0 { endpoint.port() } else { resp.media_port };
            let media_ep = SocketAddr::new(endpoint.ip(), media_port).to_string();
            let plat_str = platform_to_str(resp.host_platform).to_owned();
            let final_paired =
                resp.paired || existing.as_ref().is_some_and(|e| e.paired && resp.accepted);

            let persist = if resp.accepted && (pair_permanently || resp.paired || existing.is_some()) {
                let display = existing
                    .as_ref()
                    .map(|e| e.display_name.clone())
                    .filter(|n| {
                        !n.trim().is_empty()
                            && n != &endpoint_str
                            && n != &endpoint.ip().to_string()
                    })
                    .unwrap_or_else(|| {
                        if resp.host_display_name.trim().is_empty() {
                            endpoint.ip().to_string()
                        } else {
                            resp.host_display_name.clone()
                        }
                    });
                store.upsert_host(SavedDirectHost {
                    id: device_id.clone(),
                    device_id: device_id.clone(),
                    endpoint: endpoint_str.clone(),
                    display_name: display,
                    platform: plat_str.clone(),
                    spki_sha256_hex: spki_hex.clone(),
                    host_ed25519_pub_hex: host_pub.clone(),
                    paired: final_paired,
                    added_at_unix: existing.as_ref().map(|e| e.added_at_unix).unwrap_or(0),
                    last_connected_unix: now_unix_secs(),
                })
            } else if resp.accepted {
                store.record_tofu_pin(&device_id, &spki_hex)
                    .and_then(|()| store.record_endpoint(&device_id, &endpoint_str))
            } else { Ok(()) };
            if let Err(err) = persist {
                return err_result(&endpoint_str, format!("persist_host: {err}"));
            }
            if resp.accepted && let Some(sid) = resp.session_id.as_ref() {
                let result = decode_hex_fixed::<32>(&spki_hex).and_then(|host_spki| {
                    record_media_identity(sid.clone(), MediaIdentity {
                        local: store.identity(), host_pub_hex: host_pub, host_spki,
                    })
                });
                if let Err(err) = result {
                    return err_result(&endpoint_str, err.to_string());
                }
            }
            let needs_passcode = !resp.accepted
                && matches!(
                    resp.reason.as_deref(),
                    Some("unpaired_client" | "incorrect_passcode" | "unattended_disabled" | "device_id_pubkey_mismatch" | "device_id_requires_pubkey")
                );

            DirectConnectResultDto {
                ok: true,
                accepted: resp.accepted,
                paired: final_paired,
                needs_passcode,
                endpoint: endpoint_str,
                device_id,
                media_endpoint: media_ep,
                host_display_name: resp.host_display_name,
                host_platform: plat_str,
                spki_sha256_hex: spki_hex,
                session_id: resp.session_id,
                reason: resp.reason,
                error: None,
            }
        }
        Err(err) => err_result(&endpoint_str, err.to_string()),
    }
}

pub fn err_result(endpoint: &str, err: String) -> DirectConnectResultDto {
    DirectConnectResultDto {
        ok: false,
        accepted: false,
        paired: false,
        needs_passcode: false,
        endpoint: endpoint.to_owned(),
        device_id: String::new(),
        media_endpoint: String::new(),
        host_display_name: String::new(),
        host_platform: String::new(),
        spki_sha256_hex: String::new(),
        session_id: None,
        reason: None,
        error: Some(err),
    }
}

/// Direct connect with automatic STUN UDP hole-punch fallback when LAN direct fails
/// due to network timeout/unreachable and signaling provides peer STUN candidates + shared token.
#[allow(clippy::too_many_arguments)]
pub fn direct_connect_with_stun_fallback(
    store: &KfrStateStore,
    endpoint_addr: &str,
    stun_candidates: &[SocketAddr],
    session_token: [u8; 8],
    passcode: Option<&str>,
    pair_permanently: bool,
    client_display_name: &str,
    client_platform: DevicePlatform,
    timeout_ms: u32,
) -> DirectConnectResultDto {
    let original_pin = normalize_endpoint(endpoint_addr)
        .ok()
        .and_then(|ep| store.resolve_stored_pin(&ep.to_string()).ok().flatten());
    let lan_res = direct_connect_inner(
        store,
        endpoint_addr,
        passcode,
        pair_permanently,
        client_display_name,
        client_platform,
        timeout_ms,
        None,
        original_pin,
    );
    if lan_res.accepted || lan_res.needs_passcode || stun_candidates.is_empty() {
        return lan_res;
    }
    // 绝不对身份/指纹不匹配错误执行 STUN 回退，仅在网络超时或不可达时回退打洞。
    if let Some(ref err) = lan_res.error
        && (err.contains("spki_mismatch") || err.contains("identity_mismatch"))
    {
        return lan_res;
    }

    let Ok(rt) = media_runtime() else {
        return lan_res;
    };
    let punch_budget = Duration::from_millis(u64::from(timeout_ms.clamp(600, 4_000)));
    let punch_result = rt.block_on(async {
        let bind_addr = match stun_candidates[0] {
            SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
        };
        let socket = crate::udp::bind_udp_with_buffers(bind_addr, crate::udp::UDP_SOCKET_BUFFER_BYTES).ok()?;
        let socket = tokio::net::UdpSocket::from_std(socket).ok()?;
        let outcome = crate::extensions::p2p::run_udp_hole_punch(
            &socket,
            stun_candidates,
            session_token,
            punch_budget,
            Duration::from_millis(80),
        )
        .await?;
        let std_sock = socket.into_std().ok()?;
        Some((outcome, std_sock))
    });

    if let Some((outcome, std_sock)) = punch_result {
        let punched_ep = outcome.peer_addr.to_string();
        return direct_connect_inner(
            store,
            &punched_ep,
            passcode,
            pair_permanently,
            client_display_name,
            client_platform,
            timeout_ms,
            Some(std_sock),
            original_pin,
        );
    }
    lan_res
}

#[cfg(test)]
mod stun_fallback_tests {
    use super::*;

    #[test]
    fn direct_connect_with_stun_fallback_uses_shared_token_and_punches_with_peer() {
        let root = std::env::temp_dir().join(format!(
            "kfr-stun-fallback-{}-{}",
            std::process::id(),
            now_unix_secs()
        ));
        let store = KfrStateStore::open(Some(&root)).unwrap();
        let rt = media_runtime().unwrap();
        let shared_token: [u8; 8] = *b"KFRTOK01";
        // 启动真实对端打洞节点，双方使用同一共享 session_token。
        let (peer_addr, peer_task) = rt.block_on(async {
            let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let addr = sock.local_addr().unwrap();
            let task = tokio::spawn(async move {
                let mut buf = [0u8; 64];
                if let Ok(Ok((n, src))) =
                    tokio::time::timeout(Duration::from_secs(10), sock.recv_from(&mut buf)).await
                    && n >= 16
                    && &buf[..8] == b"KFRPNG01"
                    && buf[8..16] == shared_token
                {
                    let mut pong = [0u8; 16];
                    pong[..8].copy_from_slice(b"KFRPON01");
                    pong[8..16].copy_from_slice(&shared_token);
                    let _ = sock.send_to(&pong, src).await;
                    return true;
                }
                false
            });
            (addr, task)
        });

        let dead_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let dead_addr = dead_sock.local_addr().unwrap().to_string();
        drop(dead_sock);

        let _res = direct_connect_with_stun_fallback(
            &store,
            &dead_addr,
            &[peer_addr],
            shared_token,
            None,
            false,
            "stun-test-client",
            DevicePlatform::Macos,
            600,
        );
        let punched = rt.block_on(peer_task).unwrap();
        assert!(punched, "expected run_udp_hole_punch to verify shared session_token");
        let _ = std::fs::remove_dir_all(&root);
    }
}
