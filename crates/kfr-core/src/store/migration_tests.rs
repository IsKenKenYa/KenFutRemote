use super::*;

fn temp_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "kfr-store-migration-{label}-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    ))
}

fn saved_host(endpoint: &str, pin: &str, added: u64, connected: u64) -> SavedDirectHost {
    SavedDirectHost {
        id: endpoint.to_owned(),
        device_id: String::new(),
        endpoint: endpoint.to_owned(),
        display_name: "Test Host".to_owned(),
        platform: "macos".to_owned(),
        spki_sha256_hex: pin.to_owned(),
        host_ed25519_pub_hex: None,
        paired: true,
        added_at_unix: added,
        last_connected_unix: connected,
    }
}

#[test]
fn device_id_from_spki_hex_is_deterministic() {
    let pin = format!("{}{}", "AB".repeat(16), "cd".repeat(16));
    assert_eq!(device_id_from_spki_hex(&pin).unwrap(), "dev-abababababababababababababababab");
    assert!(device_id_from_spki_hex("").is_err());
    assert!(device_id_from_spki_hex(&"zz".repeat(32)).is_err());
}

#[test]
fn host_address_drift_preserves_device_id_and_old_pin_lookup() {
    let dir = temp_dir("address-drift");
    let store = KfrStateStore::open(Some(&dir)).unwrap();
    let pin = "ab".repeat(32);
    let id = device_id_from_spki_hex(&pin).unwrap();
    let old = "192.168.1.2:52888";
    let new = "192.168.1.3:52888";
    store.upsert_host(saved_host(old, &pin, 100, 110)).unwrap();
    store.upsert_host(saved_host(new, &pin, 200, 210)).unwrap();
    let state = store.snapshot().unwrap();
    assert_eq!(state.saved_hosts.len(), 1);
    let host = &state.saved_hosts[0];
    assert_eq!(host.id, id);
    assert_eq!(host.device_id, id);
    assert_eq!(host.endpoint, new);
    assert_eq!(host.added_at_unix, 100);
    assert_eq!(state.endpoint_index.get(old), Some(&id));
    assert_eq!(state.endpoint_index.get(new), Some(&id));
    assert_eq!(store.find_host_by_device_id(&id).as_ref(), Some(host));
    assert_eq!(store.find_host(old).as_ref(), Some(host));
    assert_eq!(store.resolve_stored_pin(old).unwrap(), Some([0xab; 32]));
    assert_eq!(store.resolve_stored_pin(&id).unwrap(), Some([0xab; 32]));
    assert!(store.remove_host(&id).unwrap());
    let state = store.snapshot().unwrap();
    assert!(state.saved_hosts.is_empty());
    assert!(state.endpoint_index.is_empty());
    assert!(state.tofu_pins.is_empty());
    assert_eq!(store.resolve_stored_pin(old).unwrap(), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn saved_host_identity_survives_legacy_refresh_and_rejects_key_change() {
    let dir = temp_dir("host-identity");
    let store = KfrStateStore::open(Some(&dir)).unwrap();
    let pin = store.identity().spki_sha256_hex.clone();
    let public_key = store.identity().ed25519_pub_hex.clone();
    let endpoint = "127.0.0.1:52888";
    let mut host = saved_host(endpoint, &pin, 100, 110);
    host.host_ed25519_pub_hex = Some(public_key.clone());
    store.upsert_host(host).unwrap();
    store.upsert_host(saved_host(endpoint, &pin, 200, 210)).unwrap();
    let mut mismatched = saved_host(endpoint, &pin, 200, 220);
    mismatched.host_ed25519_pub_hex = Some("00".repeat(32));
    assert!(store.upsert_host(mismatched).is_err());
    drop(store);
    let reopened = KfrStateStore::open(Some(&dir)).unwrap();
    assert_eq!(reopened.find_host(endpoint).unwrap().host_ed25519_pub_hex, Some(public_key));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_missing_identity_and_mismatched_pin() {
    let dir = temp_dir("host-pin-mismatch");
    let store = KfrStateStore::open(Some(&dir)).unwrap();
    let ep = "127.0.0.1:52888";
    let mut host = saved_host(ep, "", 0, 0);
    assert!(store.upsert_host(host.clone()).is_err());
    let id = device_id_from_spki_hex(&"ab".repeat(32)).unwrap();
    host.device_id = id.clone();
    host.spki_sha256_hex = "cd".repeat(32);
    assert!(store.upsert_host(host).unwrap_err().to_string().contains("device_id_pin_mismatch"));
    assert!(store.record_tofu_pin(&id, &"cd".repeat(32)).unwrap_err().to_string().contains("device_id_pin_mismatch"));
    store.record_tofu_pin(ep, &"ab".repeat(32)).unwrap();
    assert!(store.record_tofu_pin(ep, &"cd".repeat(32)).unwrap_err().to_string().contains("device_id_pin_mismatch"));
    assert_eq!(store.resolve_stored_pin(ep).unwrap(), Some([0xab; 32]));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn migrates_endpoint_keyed_state_once_and_merges_duplicate_devices() {
    let dir = temp_dir("migration");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(STATE_FILENAME);
    let pin = "ab".repeat(32);
    let other_pin = "cd".repeat(32);
    let mut old = serde_json::to_value(KfrAppState::default()).unwrap();
    old["schema_version"] = serde_json::json!(1);
    old.as_object_mut().unwrap().remove("endpoint_index");
    let mut first = serde_json::to_value(saved_host("192.168.1.2", &pin, 10, 20)).unwrap();
    first.as_object_mut().unwrap().remove("device_id");
    let mut second = saved_host("192.168.1.3:52888", "", 30, 40);
    second.device_id = device_id_from_spki_hex(&other_pin).unwrap();
    let unknown = saved_host("192.168.1.4:52888", "", 50, 60);
    old["saved_hosts"] = serde_json::json!([first, second, unknown]);
    old["tofu_pins"] = serde_json::json!({
        "192.168.1.2:52888": pin,
        "192.168.1.3:52888": pin,
        "192.168.1.5:52888": other_pin,
    });
    fs::write(&path, serde_json::to_vec_pretty(&old).unwrap()).unwrap();

    let store = KfrStateStore::open(Some(&dir)).unwrap();
    let state = store.snapshot().unwrap();
    let id = device_id_from_spki_hex(&pin).unwrap();
    let other_id = device_id_from_spki_hex(&other_pin).unwrap();
    assert_eq!(state.schema_version, 2);
    assert_eq!(state.saved_hosts.len(), 2);
    let host = store.find_host_by_device_id(&id).unwrap();
    assert_eq!(host.id, id);
    assert_eq!(host.endpoint, "192.168.1.3:52888");
    assert_eq!(host.added_at_unix, 10);
    assert_eq!(host.last_connected_unix, 40);
    assert_eq!(state.tofu_pins.len(), 2);
    assert_eq!(state.tofu_pins.get(&id), Some(&pin));
    assert_eq!(state.tofu_pins.get(&other_id), Some(&other_pin));
    assert_eq!(state.endpoint_index.get("192.168.1.2:52888"), Some(&id));
    assert_eq!(state.endpoint_index.get("192.168.1.3:52888"), Some(&id));
    assert_eq!(state.endpoint_index.get("192.168.1.5:52888"), Some(&other_id));
    assert!(store.find_host("192.168.1.4:52888").unwrap().device_id.is_empty());
    assert!(!state.endpoint_index.contains_key("192.168.1.4:52888"));
    let migrated = fs::read(&path).unwrap();
    assert_eq!(serde_json::from_slice::<KfrAppState>(&migrated).unwrap(), state);
    drop(store);
    let reopened = KfrStateStore::open(Some(&dir)).unwrap();
    assert_eq!(reopened.snapshot().unwrap(), state);
    assert_eq!(fs::read(&path).unwrap(), migrated);
    reopened.upsert_host(saved_host("192.168.1.4:52888", &other_pin, 70, 80)).unwrap();
    assert_eq!(reopened.snapshot().unwrap().saved_hosts.len(), 2);
    assert_eq!(reopened.find_host_by_device_id(&other_id).unwrap().endpoint, "192.168.1.4:52888");
    let _ = fs::remove_dir_all(&dir);
}
