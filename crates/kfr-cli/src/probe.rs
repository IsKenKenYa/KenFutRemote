use kfr_core::{
    store::{decode_hex_fixed, normalize_endpoint},
    unified::client::probe_unified_host,
};
use serde_json::{Value, json};

use super::CommandError;

pub fn execute(endpoint: &str, expected_spki: &str) -> Result<Value, CommandError> {
    let addr = normalize_endpoint(endpoint).map_err(|_| CommandError {
        code: "invalid_endpoint",
        message: "Expected an IP address with an optional port.",
    })?;
    let pin = decode_hex_fixed::<32>(expected_spki).map_err(|_| CommandError {
        code: "invalid_spki",
        message: "Expected a 64-character SHA-256 SPKI pin.",
    })?;
    let result = probe_unified_host(addr, pin, 3_000);
    if !result.auth.online || !result.auth.spki_match {
        return Err(CommandError {
            code: if result.auth.error.as_deref() == Some("spki_mismatch") { "spki_mismatch" } else { "auth_handshake_failed" },
            message: "Authentication ALPN TLS handshake or SPKI verification failed.",
        });
    }
    if !result.media.online || !result.media.spki_match {
        return Err(CommandError {
            code: "media_handshake_failed",
            message: "Media ALPN TLS handshake or SPKI verification failed.",
        });
    }
    Ok(json!({
        "endpoint": addr.to_string(),
        "online": true,
        "spki_match": true,
        "auth_tls_verified": true,
        "media_tls_verified": true,
        "media_session_verified": false,
        "auth": result.auth,
        "media": result.media,
    }))
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::Arc, time::{SystemTime, UNIX_EPOCH}};

    use kfr_core::{store::KfrStateStore, unified::host::KfrCoreHostHandle};
    use kfr_protocol::auth::DevicePlatform;

    use crate::tests::dispatch;

    #[test]
    fn probe_unified_host_requires_matching_spki_on_both_alpns() {
        let dir = std::env::temp_dir().join(format!("kfr-cli-probe-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let store = Arc::new(KfrStateStore::open(Some(&dir)).unwrap());
        let pin = store.info().spki_sha256_hex;
        let host = KfrCoreHostHandle::start_without_capture(store, "127.0.0.1:0".parse().unwrap(), "example.test".into(), DevicePlatform::Windows, "123456", true).unwrap();
        let endpoint = host.local_addr().to_string();
        let correct = dispatch(&["probe", "--endpoint", &endpoint, "--expect-spki", &pin, "--json"], None);
        let wrong = dispatch(&["probe", "--endpoint", &endpoint, "--expect-spki", &"00".repeat(32), "--json"], None);
        host.stop();
        fs::remove_dir_all(dir).unwrap();
        assert!(correct.success);
        let data = correct.data.unwrap();
        assert_eq!(data["online"], true);
        assert_eq!(data["auth_tls_verified"], true);
        assert_eq!(data["media_tls_verified"], true);
        assert_eq!(data["media_session_verified"], false);
        assert!(!wrong.success);
        assert_eq!(wrong.error.unwrap().code, "spki_mismatch");
    }
}
