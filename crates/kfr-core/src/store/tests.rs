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
    assert!(store.resolve_stored_pin("192.168.5.9:52888").is_err());
    let _ = fs::remove_dir_all(&dir);
}
