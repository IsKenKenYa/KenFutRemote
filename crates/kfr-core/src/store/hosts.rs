use anyhow::{Context, Result, ensure};

use super::{
    KfrAppState, KfrStateStore, MAX_SAVED_HOSTS, PairedClientRecord, SavedDirectHost, decode_hex_fixed, encode_hex,
    normalize_endpoint, now_unix_secs,
};

pub fn device_id_from_spki_hex(pin_hex: &str) -> Result<String> {
    let pin = decode_hex_fixed::<32>(pin_hex).context("invalid SPKI SHA-256 hex")?;
    Ok(format!("dev-{}", encode_hex(&pin[..16])))
}

impl KfrStateStore {
    pub fn upsert_host(&self, mut host: SavedDirectHost) -> Result<()> {
        host.endpoint = normalize_endpoint(&host.endpoint)?.to_string();
        host.spki_sha256_hex = host.spki_sha256_hex.trim().to_ascii_lowercase();
        if !host.spki_sha256_hex.is_empty() {
            let derived = device_id_from_spki_hex(&host.spki_sha256_hex)?;
            ensure!(host.device_id.is_empty() || host.device_id == derived, "device_id_pin_mismatch");
            host.device_id = derived;
        }
        if let Some(pub_hex) = &mut host.host_ed25519_pub_hex {
            *pub_hex = encode_hex(&decode_hex_fixed::<32>(pub_hex)?);
        }
        validate_device_id(&host.device_id)?;
        host.id = host.device_id.clone();
        if host.display_name.trim().is_empty() {
            host.display_name = host.endpoint.clone();
        }
        let now = now_unix_secs();
        if host.added_at_unix == 0 {
            host.added_at_unix = now;
        }
        if host.last_connected_unix == 0 {
            host.last_connected_unix = now;
        }
        self.mutate_transactional(|st| {
            if !host.spki_sha256_hex.is_empty() {
                st.tofu_pins.insert(host.device_id.clone(), host.spki_sha256_hex.clone());
            } else if let Some(pin) = st.tofu_pins.get(&host.device_id) {
                host.spki_sha256_hex = pin.clone();
            }
            st.endpoint_index.insert(host.endpoint.clone(), host.device_id.clone());
            // 迁移后尚无指纹的旧记录可以在重新认证时由新身份接管。
            let legacy = st.saved_hosts.iter().position(|h| {
                h.device_id.is_empty() && h.endpoint == host.endpoint
            });
            if let Some(index) = legacy {
                let old = st.saved_hosts.remove(index);
                host.added_at_unix = old.added_at_unix.min(host.added_at_unix);
            }
            if let Some(existing) = st.saved_hosts.iter_mut().find(|h| h.device_id == host.device_id) {
                host.added_at_unix = existing.added_at_unix;
                if let Some(known) = &existing.host_ed25519_pub_hex {
                    ensure!(host.host_ed25519_pub_hex.as_ref().is_none_or(|key| key == known), "identity_mismatch");
                    host.host_ed25519_pub_hex = Some(known.clone());
                }
                *existing = host;
            } else {
                ensure!(st.saved_hosts.len() < MAX_SAVED_HOSTS, "saved host limit reached");
                st.saved_hosts.push(host);
            }
            Ok(())
        })
    }

    pub fn record_tofu_pin(&self, device_id_or_endpoint: &str, spki_hex: &str) -> Result<()> {
        let pin = spki_hex.trim().to_ascii_lowercase();
        let derived = device_id_from_spki_hex(&pin)?;
        self.mutate_transactional(|st| {
            if let Ok(addr) = normalize_endpoint(device_id_or_endpoint) {
                let endpoint = addr.to_string();
                ensure!(st.endpoint_index.get(&endpoint).is_none_or(|id| id == &derived), "device_id_pin_mismatch");
                st.endpoint_index.insert(endpoint, derived.clone());
            } else {
                ensure!(device_id_or_endpoint.trim() == derived, "device_id_pin_mismatch");
            }
            st.tofu_pins.insert(derived, pin);
            Ok(())
        })
    }

    pub fn record_endpoint(&self, device_id: &str, endpoint: &str) -> Result<()> {
        validate_device_id(device_id)?;
        let endpoint = normalize_endpoint(endpoint)?.to_string();
        self.mutate_transactional(|st| {
            st.endpoint_index.insert(endpoint, device_id.to_owned());
            Ok(())
        })
    }

    pub fn resolve_stored_pin(&self, device_id_or_endpoint: &str) -> Result<Option<[u8; 32]>> {
        let st = self.snapshot()?;
        let needle = normalized_needle(device_id_or_endpoint);
        let device_id = if normalize_endpoint(device_id_or_endpoint).is_ok() {
            st.endpoint_index.get(&needle).map(String::as_str)
        } else {
            Some(needle.as_str())
        };
        if let Some(pin) = device_id.and_then(|id| st.tofu_pins.get(id)) {
            return Ok(Some(decode_hex_fixed::<32>(pin).context("corrupted SPKI fingerprint in tofu_pins")?));
        }
        if let Some(host) = find_host(&st, &needle)
            && !host.spki_sha256_hex.trim().is_empty()
        {
            return Ok(Some(decode_hex_fixed::<32>(&host.spki_sha256_hex).context("corrupted SPKI fingerprint in saved_hosts")?));
        }
        Ok(None)
    }

    pub fn find_host(&self, device_id_or_endpoint: &str) -> Option<SavedDirectHost> {
        let needle = normalized_needle(device_id_or_endpoint);
        self.snapshot().ok().and_then(|st| find_host(&st, &needle).cloned())
    }

    pub fn find_host_by_device_id(&self, device_id: &str) -> Option<SavedDirectHost> {
        self.snapshot().ok()?.saved_hosts.into_iter().find(|h| !h.device_id.is_empty() && h.device_id == device_id)
    }

    pub fn find_paired_client_by_device_id(&self, device_id: &str) -> Option<PairedClientRecord> {
        self.snapshot().ok()?.paired_clients.into_iter().find(|c| c.client_device_id == device_id)
    }

    pub fn remove_host(&self, device_id_or_endpoint: &str) -> Result<bool> {
        let needle = normalized_needle(device_id_or_endpoint);
        self.mutate_transactional(|st| {
            let device_id = find_host(st, &needle).map(|h| h.device_id.clone())
                .or_else(|| st.endpoint_index.get(&needle).cloned())
                .unwrap_or_else(|| needle.clone());
            let before = st.saved_hosts.len();
            st.saved_hosts.retain(|h| {
                if device_id.is_empty() {
                    h.endpoint != needle && h.id != needle
                } else {
                    h.device_id != device_id
                }
            });
            st.endpoint_index.retain(|_, id| id != &device_id);
            st.tofu_pins.remove(&device_id);
            Ok(st.saved_hosts.len() < before)
        })
    }
}

pub(super) fn validate_device_id(device_id: &str) -> Result<()> {
    let suffix = device_id.strip_prefix("dev-").context("missing or invalid device_id")?;
    ensure!(encode_hex(&decode_hex_fixed::<16>(suffix)?) == suffix, "invalid device_id");
    Ok(())
}

fn normalized_needle(raw: &str) -> String {
    normalize_endpoint(raw).map(|addr| addr.to_string()).unwrap_or_else(|_| raw.trim().to_owned())
}

fn find_host<'a>(st: &'a KfrAppState, needle: &str) -> Option<&'a SavedDirectHost> {
    if let Some(device_id) = st.endpoint_index.get(needle) {
        return st.saved_hosts.iter().find(|h| h.device_id == *device_id);
    }
    st.saved_hosts.iter().find(|h| {
        (!h.device_id.is_empty() && h.device_id == needle) || h.id == needle || h.endpoint == needle
    })
}
