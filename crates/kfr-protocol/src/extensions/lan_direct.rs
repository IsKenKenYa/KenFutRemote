//! Offline LAN Direct bootstrap messages. Each is a UTF-8 JSON object followed
//! by FIN in its direction of a single QUIC bidirectional stream.

use serde::{Deserialize, Serialize};

use crate::auth::DevicePlatform;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanBootstrapRequest {
    pub passcode: String,
    pub client_device_id: String,
    pub client_platform: DevicePlatform,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanBootstrapResponse {
    pub accepted: bool,
    pub host_display_name: String,
    pub host_platform: DevicePlatform,
    pub gamestream_port: u16,
    pub spki_sha256_hex: String,
    pub session_id: Option<String>,
    pub reason: Option<String>,
}
