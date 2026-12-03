use std::{fs, path::Path};

use anyhow::{Context, Result};

use super::{
    CURRENT_SCHEMA_VERSION, KfrAppState, KfrStateStore, SavedDirectHost, default_host_display_name,
    device_id_from_spki_hex, generate_device_id_9digits, hosts::validate_device_id,
    normalize_endpoint, write_atomic,
};

pub(super) fn legacy_schema_version() -> u32 {
    1
}

impl KfrStateStore {
    pub(super) fn read_state_file(state_path: &Path) -> Result<KfrAppState> {
        let raw = fs::read_to_string(state_path)
            .with_context(|| format!("reading {}", state_path.display()))?;
        let mut parsed: KfrAppState = serde_json::from_str(&raw)
            .with_context(|| format!("parsing {}", state_path.display()))?;
        if parsed.local_device_id.trim().is_empty() {
            parsed.local_device_id = generate_device_id_9digits();
        }
        if parsed.local_display_name.trim().is_empty() {
            parsed.local_display_name = default_host_display_name();
        }
        if parsed.schema_version < CURRENT_SCHEMA_VERSION {
            Self::migrate_device_ids(&mut parsed)?;
            write_atomic(state_path, &serde_json::to_vec_pretty(&parsed)?, false)?;
        }
        Ok(parsed)
    }

    fn migrate_device_ids(st: &mut KfrAppState) -> Result<()> {
        let mut corrected_ids = 0;
        let mut unidentified_hosts = 0;
        let mut old_pins: Vec<_> = std::mem::take(&mut st.tofu_pins).into_iter().collect();
        old_pins.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        st.endpoint_index.clear();
        for (key, pin) in old_pins {
            let pin = pin.trim().to_ascii_lowercase();
            let device_id = device_id_from_spki_hex(&pin).context("invalid legacy TOFU pin")?;
            if let Ok(endpoint) = normalize_endpoint(&key) {
                st.endpoint_index.insert(endpoint.to_string(), device_id.clone());
            } else if key != device_id {
                corrected_ids += 1;
            }
            st.tofu_pins.insert(device_id, pin);
        }

        let mut hosts: Vec<SavedDirectHost> = Vec::new();
        for mut host in std::mem::take(&mut st.saved_hosts) {
            host.endpoint = normalize_endpoint(&host.endpoint)?.to_string();
            host.spki_sha256_hex = host.spki_sha256_hex.trim().to_ascii_lowercase();
            if host.spki_sha256_hex.is_empty()
                && let Some(pin) = st.endpoint_index.get(&host.endpoint).and_then(|id| st.tofu_pins.get(id))
            {
                host.spki_sha256_hex = pin.clone();
            }
            if !host.spki_sha256_hex.is_empty() {
                let derived = device_id_from_spki_hex(&host.spki_sha256_hex).context("invalid legacy host pin")?;
                if !host.device_id.is_empty() && host.device_id != derived {
                    corrected_ids += 1;
                }
                host.device_id = derived;
                st.tofu_pins.insert(host.device_id.clone(), host.spki_sha256_hex.clone());
            } else if !host.device_id.is_empty() && validate_device_id(&host.device_id).is_err() {
                corrected_ids += 1;
                host.device_id.clear();
            }
            if host.device_id.is_empty() {
                unidentified_hosts += 1;
                hosts.push(host);
                continue;
            }
            host.id = host.device_id.clone();
            st.endpoint_index.insert(host.endpoint.clone(), host.device_id.clone());
            if let Some(existing) = hosts.iter_mut().find(|h| h.device_id == host.device_id) {
                let added = existing.added_at_unix.min(host.added_at_unix);
                if host.last_connected_unix > existing.last_connected_unix {
                    *existing = host;
                }
                existing.added_at_unix = added;
            } else {
                hosts.push(host);
            }
        }
        st.saved_hosts = hosts;
        st.schema_version = CURRENT_SCHEMA_VERSION;
        if corrected_ids > 0 || unidentified_hosts > 0 {
            eprintln!("warning: state migration v2: corrected {corrected_ids} device IDs; {unidentified_hosts} hosts require authentication");
        }
        Ok(())
    }
}
