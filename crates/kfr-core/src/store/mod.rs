//! Unified single-directory state store (`kfr-state.json` + `identity/`) for Windows & macOS.

mod hosts;
pub mod identity;
mod migrate;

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

pub use hosts::device_id_from_spki_hex;
pub use identity::{
    PersistentIdentity, decode_hex_fixed, encode_hex, load_or_generate_identity, spki_sha256,
    verify_ed25519_signature, write_atomic,
};

const STATE_FILENAME: &str = "kfr-state.json";
const IDENTITY_SUBDIR: &str = "identity";
const CURRENT_SCHEMA_VERSION: u32 = 2;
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
    /// Capture/encode rate used while the remote desktop is not changing, 1..=15.
    pub static_fps: u16,
    /// Bitmap of capabilities granted to remote sessions (see `SessionPermissions`).
    pub host_permissions: u16,
    pub allow_remote_assist: bool,
    pub allow_unattended_paired: bool,
    pub assist_code_policy: String,
    pub custom_assist_code: String,
    pub server_url: String,
    pub force_relay: bool,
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
            static_fps: 5,
            host_permissions: kfr_protocol::extensions::media::SessionPermissions::ALL.0,
            allow_remote_assist: false,
            allow_unattended_paired: true,
            assist_code_policy: "temp_only".to_owned(),
            custom_assist_code: String::new(),
            server_url: String::new(),
            force_relay: false,
            onboarding_completed: false,
            diagnostics_opt_in: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDirectHost {
    /// 与 device_id 相同，保留原 JSON 字段名。
    pub id: String,
    #[serde(default)]
    pub device_id: String,
    /// 最近连接地址（last_endpoint），不作为设备身份。
    pub endpoint: String,
    pub display_name: String,
    pub platform: String,
    pub spki_sha256_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_ed25519_pub_hex: Option<String>,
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
    #[serde(default = "migrate::legacy_schema_version")]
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
    #[serde(default)]
    pub endpoint_index: HashMap<String, String>,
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
            endpoint_index: HashMap::new(),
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
            let fresh = KfrAppState::default();
            write_atomic(&state_path, &serde_json::to_vec_pretty(&fresh)?, false)?;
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
            ensure!(
                !st.paired_clients.iter().any(|c| c.ed25519_pub_hex == client.ed25519_pub_hex && c.client_device_id != client.client_device_id),
                "pubkey_bound_to_other_device"
            );
            ensure!(
                !st.paired_clients.iter().any(|c| c.client_device_id == client.client_device_id && c.ed25519_pub_hex != client.ed25519_pub_hex),
                "device_id_bound_to_other_pubkey"
            );
            if let Some(existing) = st
                .paired_clients
                .iter_mut()
                .find(|c| c.ed25519_pub_hex == client.ed25519_pub_hex)
            {
                existing.display_name = client.display_name;
                existing.platform = client.platform;
                existing.last_seen_unix = now;
            } else {
                ensure!(st.paired_clients.len() < MAX_PAIRED_CLIENTS, "paired client limit reached");
                st.paired_clients.push(client);
            }
            Ok(())
        })
    }

    pub fn verify_paired_client_and_touch(&self, device_id: &str, ed25519_pub_hex: &str) -> bool {
        let pub_norm = ed25519_pub_hex.trim().to_ascii_lowercase();
        self.mutate_transactional(|st| {
            if let Some(existing) = st
                .paired_clients
                .iter_mut()
                .find(|c| c.ed25519_pub_hex == pub_norm && c.client_device_id == device_id)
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
mod migration_tests;
#[cfg(test)]
mod tests;
