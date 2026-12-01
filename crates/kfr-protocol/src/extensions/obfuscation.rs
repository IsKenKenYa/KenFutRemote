//! Placeholder (M2+): WAN anti-QoS transport extensions:
//! - 32-byte UDP header XOR obfuscation
//! - QUIC Connection-ID port hopping
//! - Fixed-IP + SPKI-pinned signaling fallback

use serde::{Deserialize, Serialize};

pub const OBFUSCATED_HEADER_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObfuscationProfileStub {
    pub enabled: bool,
    pub port_hopping_interval_secs: u64,
}

impl Default for ObfuscationProfileStub {
    fn default() -> Self {
        Self {
            enabled: false,
            port_hopping_interval_secs: 30,
        }
    }
}
