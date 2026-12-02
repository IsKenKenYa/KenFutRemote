//! Unified single-directory state store (`kfr-state.json` + `identity/`) for Windows & macOS.

pub mod identity;
mod legacy_migrate;

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use kfr_protocol::DEFAULT_LAN_DIRECT_PORT;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

pub use identity::{
    PersistentIdentity, decode_hex_fixed, encode_hex, load_or_generate_identity, spki_sha256,
    verify_ed25519_signature, write_atomic,
};

const STATE_FILENAME: &str = "kfr-state.json";
const IDENTITY_SUBDIR: &str = "identity";
const CURRENT_SCHEMA_VERSION: u32 = 1;
const MAX_SAVED_HOSTS: usize = 128;
const MAX_PAIRED_CLIENTS: usize = 128;

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Canonical deterministic per-user data root (zero cross-directory fallbacks).
pub fn default_data_root() -> PathBuf {
    #[cfg(windows)]
    if let Ok(local) = std::env::var("LOCALAPPDATA")
        && !local.trim().is_empty()
    {
        return PathBuf::from(local).join("KenFutRemote");
    }
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("KenFutRemote");
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("kenfutremote");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("kenfutremote");
        }
    }
    std::env::temp_dir().join("KenFutRemote")
}

pub fn normalize_endpoint(raw: &str) -> Result<SocketAddr> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "endpoint address is empty");
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return Ok(addr);
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_LAN_DIRECT_PORT));
    }
    if let Some(s) = trimmed.strip_prefix('[').and_then(|x| x.strip_suffix(']'))
        && let Ok(ip) = s.parse::<std::net::IpAddr>()
    {
        return Ok(SocketAddr::new(ip, DEFAULT_LAN_DIRECT_PORT));
    }
    bail!("invalid host endpoint '{trimmed}' (expected IPv4/IPv6 with optional :port)")
}

fn generate_device_id_9digits() -> String {
    let mut buf = [0u8; 4];
    let _ = SystemRandom::new().fill(&mut buf);
    format!("{:09}", u32::from_be_bytes(buf) % 900_000_000 + 100_000_000)
}

fn default_host_display_name() -> String {
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(name) = std::env::var(var)
            && !name.trim().is_empty()
        {
            return name.trim().to_owned();
        }
    }
    "KenFutRemote-Device".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KfrPreferences {
    pub language: String,
    pub preferred_codec: String,
    pub target_fps: u16,
    pub bitrate_mbps: u16,
    pub allow_remote_assist: bool,
    pub allow_unattended_paired: bool,
    pub assist_code_policy: String,
    pub custom_assist_code: String,
    pub server_url: String,
    pub onboarding_completed: bool,
    pub diagnostics_opt_in: bool,
}

impl Default for KfrPreferences {
    fn default() -> Self {
        Self {
            language: "zh-CN".to_owned(),
            preferred_codec: "auto".to_owned(),
            target_fps: 120,
            bitrate_mbps: 24,
            allow_remote_assist: false,
            allow_unattended_paired: true,
            assist_code_policy: "temp_only".to_owned(),
            custom_assist_code: String::new(),
            server_url: String::new(),
            onboarding_completed: false,
            diagnostics_opt_in: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDirectHost {
    pub id: String,
    pub endpoint: String,
    pub display_name: String,
    pub platform: String,
    pub spki_sha256_hex: String,
    #[serde(default)]
    pub paired: bool,
    #[serde(default)]
    pub added_at_unix: u64,
    #[serde(default)]
    pub last_connected_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedClientRecord {
    pub client_device_id: String,
    pub display_name: String,
    pub platform: String,
    pub ed25519_pub_hex: String,
    #[serde(default)]
    pub paired_at_unix: u64,
    #[serde(default)]
    pub last_seen_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KfrAppState {
    pub schema_version: u32,
    pub local_device_id: String,
    pub local_display_name: String,
    pub preferences: KfrPreferences,
    #[serde(alias = "known_peers")]
    pub saved_hosts: Vec<SavedDirectHost>,
    #[serde(alias = "trusted_controllers")]
    pub paired_clients: Vec<PairedClientRecord>,
    #[serde(default)]
    pub tofu_pins: HashMap<String, String>,
}

impl Default for KfrAppState {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            local_device_id: generate_device_id_9digits(),
            local_display_name: default_host_display_name(),
            preferences: KfrPreferences::default(),
            saved_hosts: Vec::new(),
            paired_clients: Vec::new(),
            tofu_pins: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreInfoDto {
    pub data_dir: String,
    pub state_path: String,
    pub identity_dir: String,
    pub cert_path: String,
    pub key_path: String,
    pub spki_sha256_hex: String,
    pub ed25519_pub_hex: String,
    pub local_device_id: String,
}

pub struct KfrStateStore {
    data_dir: PathBuf,
    state_path: PathBuf,
    identity_dir: PathBuf,
    identity: Arc<PersistentIdentity>,
    state: Mutex<KfrAppState>,
}

impl KfrStateStore {
    pub fn open(data_dir: Option<&Path>) -> Result<Self> {
        let root = match data_dir {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => default_data_root(),
        };
        fs::create_dir_all(&root)
            .with_context(|| format!("creating data root {}", root.display()))?;

        let identity_dir = root.join(IDENTITY_SUBDIR);
        let identity = Arc::new(load_or_generate_identity(&identity_dir)?);
        let state_path = root.join(STATE_FILENAME);

        let state = if state_path.exists() {
            Self::read_state_file(&state_path)?
        } else {
            let mut fresh = KfrAppState::default();
            legacy_migrate::import_legacy_files_once(&root, &mut fresh);
            write_atomic(&state_path, &serde_json::to_vec_pretty(&fresh)?, false)?;
            legacy_migrate::cleanup_migrated_legacy_files(&root);
            fresh
        };

        Ok(Self {
            data_dir: root,
            state_path,
            identity_dir,
            identity,
            state: Mutex::new(state),
        })
    }

    fn read_state_file(state_path: &Path) -> Result<KfrAppState> {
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
        parsed.schema_version = CURRENT_SCHEMA_VERSION;
        Ok(parsed)
    }

    fn mutate_transactional<R>(&self, f: impl FnOnce(&mut KfrAppState) -> Result<R>) -> Result<R> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| anyhow!("state store lock poisoned"))?;
        let mut working = if self.state_path.exists() {
            Self::read_state_file(&self.state_path).unwrap_or_else(|_| guard.clone())
        } else {
            guard.clone()
        };
        let result = f(&mut working)?;
        write_atomic(&self.state_path, &serde_json::to_vec_pretty(&working)?, false)?;
        *guard = working;
        Ok(result)
    }

    pub fn identity(&self) -> Arc<PersistentIdentity> {
        Arc::clone(&self.identity)
    }

    pub fn info(&self) -> StoreInfoDto {
        let local_device_id = self
            .snapshot()
            .map(|s| s.local_device_id)
            .unwrap_or_default();
        StoreInfoDto {
            data_dir: self.data_dir.to_string_lossy().into_owned(),
            state_path: self.state_path.to_string_lossy().into_owned(),
            identity_dir: self.identity_dir.to_string_lossy().into_owned(),
            cert_path: self.identity.cert_path.to_string_lossy().into_owned(),
            key_path: self.identity.key_path.to_string_lossy().into_owned(),
            spki_sha256_hex: self.identity.spki_sha256_hex.clone(),
            ed25519_pub_hex: self.identity.ed25519_pub_hex.clone(),
            local_device_id,
        }
    }

    pub fn snapshot(&self) -> Result<KfrAppState> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| anyhow!("state store lock poisoned"))?;
        if self.state_path.exists()
            && let Ok(fresh) = Self::read_state_file(&self.state_path)
        {
            *guard = fresh;
        }
        Ok(guard.clone())
    }

    pub fn update_preferences(&self, mut prefs: KfrPreferences) -> Result<()> {
        prefs.target_fps = prefs.target_fps.clamp(30, 240);
        prefs.bitrate_mbps = prefs.bitrate_mbps.clamp(4, 500);
        if prefs.language != "en-US" {
            prefs.language = "zh-CN".to_owned();
        }
        if !prefs.custom_assist_code.is_empty()
            && (prefs.custom_assist_code.len() != 6
                || !prefs.custom_assist_code.bytes().all(|b| b.is_ascii_digit()))
        {
            bail!("custom_assist_code must be empty or 6 ASCII digits");
        }
        self.mutate_transactional(|st| {
            st.preferences = prefs;
            Ok(())
        })
    }

    pub fn upsert_host(&self, mut host: SavedDirectHost) -> Result<()> {
        let normalized = normalize_endpoint(&host.endpoint)?.to_string();
        let pin = host.spki_sha256_hex.trim().to_ascii_lowercase();
        if !pin.is_empty() {
            decode_hex_fixed::<32>(&pin).context("invalid host SPKI SHA-256 hex")?;
        }
        host.endpoint = normalized.clone();
        host.id = normalized;
        host.spki_sha256_hex = pin.clone();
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
            if !pin.is_empty() {
                st.tofu_pins.insert(host.endpoint.clone(), pin);
            }
            if let Some(existing) = st
                .saved_hosts
                .iter_mut()
                .find(|h| h.endpoint.eq_ignore_ascii_case(&host.endpoint))
            {
                host.added_at_unix = existing.added_at_unix.min(host.added_at_unix);
                *existing = host;
            } else {
                ensure!(st.saved_hosts.len() < MAX_SAVED_HOSTS, "saved host limit reached");
                st.saved_hosts.push(host);
            }
            Ok(())
        })
    }

    pub fn record_tofu_pin(&self, endpoint: &str, spki_hex: &str) -> Result<()> {
        let normalized = normalize_endpoint(endpoint)?.to_string();
        let pin = spki_hex.trim().to_ascii_lowercase();
        decode_hex_fixed::<32>(&pin).context("invalid TOFU SPKI SHA-256 hex")?;
        self.mutate_transactional(|st| {
            st.tofu_pins.insert(normalized, pin);
            Ok(())
        })
    }

    pub fn resolve_stored_pin(&self, endpoint: &str) -> Result<Option<[u8; 32]>> {
        let normalized = normalize_endpoint(endpoint)?.to_string();
        let st = self.snapshot()?;
        if let Some(host) = st
            .saved_hosts
            .iter()
            .find(|h| h.endpoint.eq_ignore_ascii_case(&normalized))
            && !host.spki_sha256_hex.trim().is_empty()
        {
            return Ok(Some(
                decode_hex_fixed::<32>(&host.spki_sha256_hex)
                    .context("corrupted SPKI fingerprint in saved_hosts")?,
            ));
        }
        if let Some(pin_hex) = st.tofu_pins.get(&normalized) {
            return Ok(Some(
                decode_hex_fixed::<32>(pin_hex)
                    .context("corrupted SPKI fingerprint in tofu_pins")?,
            ));
        }
        Ok(None)
    }

    pub fn remove_host(&self, endpoint_or_id: &str) -> Result<bool> {
        let needle = normalize_endpoint(endpoint_or_id)
            .map(|a| a.to_string())
            .unwrap_or_else(|_| endpoint_or_id.trim().to_owned());
        self.mutate_transactional(|st| {
            let before = st.saved_hosts.len();
            st.saved_hosts.retain(|h| {
                !h.endpoint.eq_ignore_ascii_case(&needle) && !h.id.eq_ignore_ascii_case(&needle)
            });
            st.tofu_pins.remove(&needle);
            Ok(st.saved_hosts.len() < before)
        })
    }

    pub fn find_host(&self, endpoint: &str) -> Option<SavedDirectHost> {
        let needle = normalize_endpoint(endpoint)
            .map(|a| a.to_string())
            .unwrap_or_else(|_| endpoint.trim().to_owned());
        self.snapshot().ok().and_then(|g| {
            g.saved_hosts
                .into_iter()
                .find(|h| h.endpoint.eq_ignore_ascii_case(&needle))
        })
    }

    pub fn record_paired_client(&self, mut client: PairedClientRecord) -> Result<()> {
        let pub_norm = client.ed25519_pub_hex.trim().to_ascii_lowercase();
        decode_hex_fixed::<32>(&pub_norm).context("invalid paired client Ed25519 public key")?;
        client.ed25519_pub_hex = pub_norm;
        if client.display_name.trim().is_empty() {
            client.display_name = client.client_device_id.clone();
        }
        let now = now_unix_secs();
        if client.paired_at_unix == 0 {
            client.paired_at_unix = now;
        }
        client.last_seen_unix = now;
        self.mutate_transactional(|st| {
            if let Some(existing) = st
                .paired_clients
                .iter_mut()
                .find(|c| c.ed25519_pub_hex == client.ed25519_pub_hex)
            {
                existing.display_name = client.display_name;
                existing.platform = client.platform;
                existing.client_device_id = client.client_device_id;
                existing.last_seen_unix = now;
            } else {
                ensure!(st.paired_clients.len() < MAX_PAIRED_CLIENTS, "paired client limit reached");
                st.paired_clients.push(client);
            }
            Ok(())
        })
    }

    pub fn verify_paired_client_and_touch(&self, ed25519_pub_hex: &str) -> bool {
        let pub_norm = ed25519_pub_hex.trim().to_ascii_lowercase();
        self.mutate_transactional(|st| {
            if let Some(existing) = st
                .paired_clients
                .iter_mut()
                .find(|c| c.ed25519_pub_hex == pub_norm)
            {
                existing.last_seen_unix = now_unix_secs();
                return Ok(true);
            }
            Ok(false)
        })
        .unwrap_or(false)
    }

    pub fn revoke_paired_client(&self, ed25519_pub_hex: &str) -> Result<bool> {
        let pub_norm = ed25519_pub_hex.trim().to_ascii_lowercase();
        self.mutate_transactional(|st| {
            let before = st.paired_clients.len();
            st.paired_clients.retain(|c| c.ed25519_pub_hex != pub_norm);
            Ok(st.paired_clients.len() < before)
        })
    }
}

#[cfg(test)]
mod tests;
