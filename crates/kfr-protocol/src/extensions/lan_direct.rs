//! Offline LAN Direct bootstrap messages. Each is a UTF-8 JSON object followed
//! by FIN in its direction of a single QUIC bidirectional stream.

use serde::{Deserialize, Serialize};

use crate::auth::DevicePlatform;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanBootstrapRequest {
    pub passcode: String,
    pub client_device_id: String,
    pub client_platform: DevicePlatform,
    /// Optional human-readable client hostname for host-side paired device list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_display_name: Option<String>,
    /// Client's 32-byte raw Ed25519 public key (64 hex chars) for permanent unattended pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ed25519_pub_hex: Option<String>,
    /// When true (Direct / Owned Device), host persists `client_ed25519_pub_hex` on successful
    /// 6-digit verification so future reconnects require zero passcode.
    /// When false (Remote Assist), issues a one-time session without persisting trust.
    #[serde(default)]
    pub pair_permanently: bool,
    /// Unix timestamp (seconds) bound into `auth_signature_hex` for unattended Ed25519 login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_timestamp_unix: Option<u64>,
    /// Random 16-byte nonce (32 hex chars) preventing signature replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_nonce_hex: Option<String>,
    /// 64-byte Ed25519 signature (128 hex chars) over the domain-separated unattended transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_signature_hex: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanBootstrapResponse {
    pub accepted: bool,
    pub host_display_name: String,
    pub host_platform: DevicePlatform,
    #[serde(alias = "gamestream_port")]
    pub media_port: u16,
    pub spki_sha256_hex: String,
    pub session_id: Option<String>,
    pub reason: Option<String>,
    /// True when the host persisted or accepted this client via permanent Ed25519 pairing.
    #[serde(default)]
    pub paired: bool,
}

/// Builds the domain-separated transcript signed by a paired client's Ed25519 private key
/// to authorize an unattended session without re-entering a 6-digit code.
pub fn unattended_auth_transcript(
    host_spki_hex: &str,
    client_device_id: &str,
    timestamp_unix: u64,
    nonce_hex: &str,
) -> Vec<u8> {
    format!(
        "kfr-unattended-v1\n{}\n{}\n{}\n{}",
        host_spki_hex.trim().to_ascii_lowercase(),
        client_device_id.trim(),
        timestamp_unix,
        nonce_hex.trim().to_ascii_lowercase()
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::LanBootstrapResponse;

    #[test]
    fn bootstrap_response_accepts_legacy_port_and_emits_media_port() {
        let legacy = r#"{"accepted":true,"host_display_name":"example","host_platform":"windows","gamestream_port":52888,"spki_sha256_hex":"","session_id":null,"reason":null}"#;
        let response: LanBootstrapResponse = serde_json::from_str(legacy).unwrap();
        assert_eq!(response.media_port, 52888);
        let encoded = serde_json::to_value(&response).unwrap();
        assert_eq!(encoded["media_port"], 52888);
        assert!(encoded.get("gamestream_port").is_none());
        assert_eq!(serde_json::from_value::<LanBootstrapResponse>(encoded).unwrap(), response);
    }
}
