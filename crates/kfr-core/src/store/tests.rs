use super::*;
use kfr_protocol::extensions::lan_direct::unattended_auth_transcript;

fn temp_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "kfr-store-test-{label}-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    ))
}

#[test]
fn identity_and_state_persist_and_fail_closed() {
    let dir = temp_dir("persist");
    let s1 = KfrStateStore::open(Some(&dir)).unwrap();
    let i1 = s1.info();
    assert_eq!(i1.spki_sha256_hex.len(), 64);
    assert_eq!(i1.ed25519_pub_hex.len(), 64);
    let sig = s1.identity().sign_unattended(
        &i1.spki_sha256_hex,
        &i1.local_device_id,
        1_700_000_000,
        &"cd".repeat(16),
    );
    let msg = unattended_auth_transcript(
        &i1.spki_sha256_hex,
        &i1.local_device_id,
        1_700_000_000,
        &"cd".repeat(16),
    );
    assert!(verify_ed25519_signature(&i1.ed25519_pub_hex, &msg, &sig));
    assert!(!verify_ed25519_signature(&i1.ed25519_pub_hex, b"tampered", &sig));
    drop(s1);

    let s2 = KfrStateStore::open(Some(&dir)).unwrap();
    assert_eq!(i1.spki_sha256_hex, s2.info().spki_sha256_hex);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn partial_identity_fails_closed() {
    let dir = temp_dir("partial");
    let id_dir = dir.join(IDENTITY_SUBDIR);
    fs::create_dir_all(&id_dir).unwrap();
    fs::write(id_dir.join(identity::CERT_FILENAME), b"orphan-cert").unwrap();
    assert!(KfrStateStore::open(Some(&dir)).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_malformed_pin_fail_closed() {
    let dir = temp_dir("malformed-pin");
    let store = KfrStateStore::open(Some(&dir)).unwrap();
    let pin = "ef".repeat(32);
    store.record_tofu_pin("192.168.5.9:52888", &pin).unwrap();
    assert!(store.resolve_stored_pin("192.168.5.9:52888").unwrap().is_some());

    let raw = fs::read_to_string(dir.join(STATE_FILENAME)).unwrap();
    fs::write(dir.join(STATE_FILENAME), raw.replace(&pin, "corrupted-pin")).unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn paired_client_record_rejects_conflicting_bindings() {
    let dir = temp_dir("paired-binding");
    let store = KfrStateStore::open(Some(&dir)).unwrap();
    let client = PairedClientRecord {
        client_device_id: "example-device".into(),
        display_name: "Example".into(),
        platform: "macos".into(),
        ed25519_pub_hex: "ab".repeat(32),
        paired_at_unix: 0,
        last_seen_unix: 0,
    };
    store.record_paired_client(client.clone()).unwrap();
    let mut other_id = client.clone();
    other_id.client_device_id = "other-device".into();
    assert_eq!(store.record_paired_client(other_id).unwrap_err().to_string(), "pubkey_bound_to_other_device");
    let mut other_key = client.clone();
    other_key.ed25519_pub_hex = "cd".repeat(32);
    assert_eq!(store.record_paired_client(other_key).unwrap_err().to_string(), "device_id_bound_to_other_pubkey");
    store.record_paired_client(client).unwrap();
    let records = store.snapshot().unwrap().paired_clients;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].client_device_id, "example-device");
    assert_eq!(records[0].ed25519_pub_hex, "ab".repeat(32));
    assert_eq!(store.find_paired_client_by_device_id("example-device"), Some(records[0].clone()));
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn auth_rejects_inconsistent_paired_client_bindings() {
    use crate::unified::auth::{AssistCodePolicy, HostAuthState, evaluate_auth_request};
    use kfr_protocol::{auth::DevicePlatform, extensions::lan_direct::LanBootstrapRequest};

    let dir = temp_dir("auth-binding");
    let store = Arc::new(KfrStateStore::open(Some(&dir)).unwrap());
    let identity = store.identity();
    let client = PairedClientRecord {
        client_device_id: "example-device".into(),
        display_name: "Example".into(),
        platform: "macos".into(),
        ed25519_pub_hex: identity.ed25519_pub_hex.clone(),
        paired_at_unix: 0,
        last_seen_unix: 0,
    };
    store.record_paired_client(client.clone()).unwrap();
    let auth = Arc::new(Mutex::new(HostAuthState::new(true, true, AssistCodePolicy::TempOnly, "123456", "").unwrap()));
    let authorized = Arc::new(Mutex::new(HashMap::new()));
    let evaluate = |req: LanBootstrapRequest| {
        let (store, identity, auth, authorized) = (store.clone(), identity.clone(), auth.clone(), authorized.clone());
        async move { evaluate_auth_request(&req, store, identity, auth, authorized).await }
    };
    let mut req = LanBootstrapRequest {
        passcode: String::new(),
        client_device_id: client.client_device_id.clone(),
        client_platform: DevicePlatform::Macos,
        client_display_name: None,
        client_ed25519_pub_hex: Some(client.ed25519_pub_hex),
        pair_permanently: false,
        auth_timestamp_unix: Some(now_unix_secs()),
        auth_nonce_hex: Some("12".repeat(16)),
        auth_signature_hex: None,
    };
    req.auth_signature_hex = Some(identity.sign_unattended(&identity.spki_sha256_hex, &req.client_device_id, req.auth_timestamp_unix.unwrap(), req.auth_nonce_hex.as_deref().unwrap()));
    let valid = evaluate(req.clone()).await;
    assert!(valid.0 && valid.1 && valid.2.is_some() && valid.3.is_none());
    req.client_device_id = "other-device".into();
    req.auth_nonce_hex = Some("34".repeat(16));
    req.auth_signature_hex = Some(identity.sign_unattended(&identity.spki_sha256_hex, &req.client_device_id, req.auth_timestamp_unix.unwrap(), req.auth_nonce_hex.as_deref().unwrap()));
    assert_eq!(evaluate(req.clone()).await, (false, false, None, Some("device_id_pubkey_mismatch")));
    req.passcode = "123456".into();
    req.auth_timestamp_unix = None;
    req.auth_nonce_hex = None;
    req.auth_signature_hex = None;
    assert_eq!(evaluate(req.clone()).await, (false, false, None, Some("pubkey_bound_to_other_device")));
    req.client_device_id = client.client_device_id;
    req.client_ed25519_pub_hex = Some("cd".repeat(32));
    assert_eq!(evaluate(req.clone()).await, (false, false, None, Some("device_id_pubkey_mismatch")));
    req.client_ed25519_pub_hex = None;
    assert_eq!(evaluate(req).await, (false, false, None, Some("device_id_requires_pubkey")));
    assert_eq!(authorized.lock().unwrap().len(), 1);
    assert_eq!(store.snapshot().unwrap().paired_clients.len(), 1);
    let _ = fs::remove_dir_all(&dir);
}
