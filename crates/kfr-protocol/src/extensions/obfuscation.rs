//! Negotiated options for UDP header obfuscation and QUIC port hopping.

use serde::{Deserialize, Serialize};

pub const OBFUSCATED_HEADER_BYTES: usize = 32;
pub const DEFAULT_PORT_HOPPING_INTERVAL_SECS: u64 = 30;
pub type SessionNonce = [u8; OBFUSCATED_HEADER_BYTES];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObfuscationProfile {
    pub enabled: bool,
    /// Zero disables port hopping while leaving the header transform enabled.
    pub port_hopping_interval_secs: u64,
}

pub type ObfuscationProfileStub = ObfuscationProfile;

impl Default for ObfuscationProfile {
    fn default() -> Self {
        Self {
            enabled: false,
            port_hopping_interval_secs: DEFAULT_PORT_HOPPING_INTERVAL_SECS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_preserves_wire_fields_and_defaults() {
        let legacy: ObfuscationProfileStub = ObfuscationProfile::default();
        assert_eq!(
            serde_json::to_value(legacy).unwrap(),
            serde_json::json!({"enabled": false, "port_hopping_interval_secs": 30})
        );
        let json = r#"{"enabled":true,"port_hopping_interval_secs":0}"#;
        let profile: ObfuscationProfile = serde_json::from_str(json).unwrap();
        assert!(profile.enabled);
        assert_eq!(profile.port_hopping_interval_secs, 0);
    }
}
