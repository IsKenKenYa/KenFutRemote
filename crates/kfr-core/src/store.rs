//! Unified single-directory state store and Ed25519 TLS/signing identity for KenFutRemote.
//!
//! Shared by Windows (`apps/windows`) and macOS (`apps/macos`) via `kfr_core` C ABI:
//! - ONE deterministic data root per OS (zero cross-directory fallbacks)
//! - ONE state file: `<data_root>/kfr-state.json`
//! - ONE identity directory: `<data_root>/identity/lan-direct-{cert,key}.pem`
//!
//! The single Ed25519 keypair powers:
//! 1. TLS 1.3 server identity for both `:52888` auth/pairing and `:52889` media (guaranteed SPKI parity)
//! 2. Client-side Ed25519 signatures for permanent zero-code unattended reconnect to paired hosts.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use kfr_protocol::DEFAULT_LAN_DIRECT_PORT;
use kfr_protocol::extensions::lan_direct::unattended_auth_transcript;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ED25519};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as RingKeyPair, UnparsedPublicKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::server::ParsedCertificate;
use serde::{Deserialize, Serialize};

const STATE_FILENAME: &str = "kfr-state.json";
const IDENTITY_SUBDIR: &str = "identity";
const CERT_FILENAME: &str = "lan-direct-cert.pem";
const KEY_FILENAME: &str = "lan-direct-key.pem";
const CURRENT_SCHEMA_VERSION: u32 = 1;
const MAX_SAVED_HOSTS: usize = 128;
const MAX_PAIRED_CLIENTS: usize = 128;

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn decode_hex_fixed<const N: usize>(hex: &str) -> Result<[u8; N]> {
    let trimmed = hex.trim();
    ensure!(
        trimmed.len() == N * 2,
        "expected {} hex chars, got {}",
        N * 2,
        trimmed.len()
    );
    let mut out = [0u8; N];
    for (slot, pair) in out.iter_mut().zip(trimmed.as_bytes().chunks_exact(2)) {
        let hi = char::from(pair[0])
            .to_digit(16)
            .context("invalid hex character")?;
        let lo = char::from(pair[1])
            .to_digit(16)
            .context("invalid hex character")?;
        *slot = ((hi << 4) | lo) as u8;
    }
    Ok(out)
}

pub fn spki_sha256(cert: &CertificateDer<'_>) -> Result<[u8; 32]> {
    let parsed = ParsedCertificate::try_from(cert)
        .map_err(|e| anyhow!("failed to parse X.509 certificate: {e}"))?;
    let spki = parsed.subject_public_key_info();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, spki.as_ref()).as_ref());
    Ok(out)
}

/// Canonical deterministic per-user data root (never silently falls back across ProgramData/etc.).
pub fn default_data_root() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA")
            && !local.trim().is_empty()
        {
            return PathBuf::from(local).join("KenFutRemote");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("KenFutRemote");
        }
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

/// Normalizes user-supplied host strings (`192.168.5.9`, `192.168.5.9:52888`, `[240e::1]:52888`,
/// `240e::1`) into a canonical `SocketAddr` string with default port `:52888`.
pub fn normalize_endpoint(raw: &str) -> Result<SocketAddr> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "endpoint address is empty");
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return Ok(addr);
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_LAN_DIRECT_PORT));
    }
    if let Some(stripped) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        && let Ok(ip) = stripped.parse::<std::net::IpAddr>()
    {
        return Ok(SocketAddr::new(ip, DEFAULT_LAN_DIRECT_PORT));
    }
    bail!("invalid host endpoint '{trimmed}' (expected IPv4/IPv6 with optional :port)")
}

pub struct PersistentIdentity {
    pub cert_chain: Vec<CertificateDer<'static>>,
    pub key_der: Vec<u8>,
    pub spki_sha256: [u8; 32],
    pub spki_sha256_hex: String,
    pub ed25519_keypair: Ed25519KeyPair,
    pub ed25519_pub_hex: String,
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
}

impl PersistentIdentity {
    pub fn clone_private_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(self.key_der.clone().into())
    }

    pub fn sign_unattended(
        &self,
        host_spki_hex: &str,
        client_device_id: &str,
        timestamp_unix: u64,
        nonce_hex: &str,
    ) -> String {
        let msg = unattended_auth_transcript(
            host_spki_hex,
            client_device_id,
            timestamp_unix,
            nonce_hex,
        );
        let sig = self.ed25519_keypair.sign(&msg);
        encode_hex(sig.as_ref())
    }
}

pub fn verify_ed25519_signature(pub_hex: &str, message: &[u8], sig_hex: &str) -> bool {
    let Ok(pub_bytes) = decode_hex_fixed::<32>(pub_hex) else {
        return false;
    };
    let Ok(sig_bytes) = decode_hex_fixed::<64>(sig_hex) else {
        return false;
    };
    let verifier = UnparsedPublicKey::new(&ED25519, &pub_bytes);
    verifier.verify(message, &sig_bytes).is_ok()
}

pub fn load_or_generate_identity(identity_dir: &Path) -> Result<PersistentIdentity> {
    let cert_path = identity_dir.join(CERT_FILENAME);
    let key_path = identity_dir.join(KEY_FILENAME);

    let cert_exists = cert_path.exists();
    let key_exists = key_path.exists();

    if cert_exists && key_exists {
        return load_identity_files(&cert_path, &key_path);
    }
    if cert_exists != key_exists {
        bail!(
            "partial TLS identity in {} (expected both {} and {})",
            identity_dir.display(),
            CERT_FILENAME,
            KEY_FILENAME
        );
    }

    fs::create_dir_all(identity_dir)
        .with_context(|| format!("creating identity dir {}", identity_dir.display()))?;

    let key_pair = KeyPair::generate_for(&PKCS_ED25519)
        .context("generating Ed25519 identity keypair")?;
    let mut params = CertificateParams::new(vec!["localhost".to_owned()])
        .context("creating TLS certificate parameters")?;
    params
        .distinguished_name
        .push(DnType::CommonName, "KenFutRemote Local Host");
    let cert = params
        .self_signed(&key_pair)
        .context("self-signing TLS certificate")?;

    let cert_pem = cert.pem();
    let key_pem = key_pair.serialize_pem();

    write_atomic(&cert_path, cert_pem.as_bytes(), false)?;
    write_atomic(&key_path, key_pem.as_bytes(), true)?;

    load_identity_files(&cert_path, &key_path)
}

fn load_identity_files(cert_path: &Path, key_path: &Path) -> Result<PersistentIdentity> {
    let cert_chain = CertificateDer::pem_file_iter(cert_path)
        .with_context(|| format!("opening certificate {}", cert_path.display()))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("parsing certificate {}", cert_path.display()))?;
    let private_key = PrivateKeyDer::from_pem_file(key_path)
        .with_context(|| format!("reading private key {}", key_path.display()))?;

    let key_der = match private_key {
        PrivateKeyDer::Pkcs8(der) => der.secret_pkcs8_der().to_vec(),
        _ => bail!("expected PKCS#8 Ed25519 private key in {}", key_path.display()),
    };

    let ed25519_keypair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&key_der)
        .map_err(|_| anyhow!("private key in {} is not a valid Ed25519 PKCS#8 key", key_path.display()))?;
    let ed25519_pub_hex = encode_hex(ed25519_keypair.public_key().as_ref());

    let fingerprint = spki_sha256(cert_chain.first().context("certificate chain is empty")?)?;
    let spki_sha256_hex = encode_hex(&fingerprint);

    Ok(PersistentIdentity {
        cert_chain,
        key_der,
        spki_sha256: fingerprint,
        spki_sha256_hex,
        ed25519_keypair,
        ed25519_pub_hex,
        cert_path: cert_path.to_path_buf(),
        key_path: key_path.to_path_buf(),
    })
}

fn write_atomic(path: &Path, content: &[u8], secret: bool) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        if secret {
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(content)
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = secret;
        let mut f = fs::File::create(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(content)
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.sync_all()?;
    }

    fs::rename(&tmp, path)
        .with_context(|| format!("persisting {} -> {}", tmp.display(), path.display()))?;
    Ok(())
}

fn generate_device_id_9digits() -> String {
    let mut buf = [0u8; 4];
    let _ = SystemRandom::new().fill(&mut buf);
    let val = u32::from_be_bytes(buf) % 900_000_000 + 100_000_000;
    format!("{val:09}")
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
    pub saved_hosts: Vec<SavedDirectHost>,
    pub paired_clients: Vec<PairedClientRecord>,
    /// TOFU SPKI SHA-256 pins (canonical endpoint -> 64-char hex) retained even for temporary
    /// Remote Assist peers without adding them to `saved_hosts` or granting unattended access.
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

/// Thread-safe unified KenFutRemote state & identity store (single directory, single JSON).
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
            Self::import_legacy_files_once(&root, &mut fresh);
            let bytes = serde_json::to_vec_pretty(&fresh)?;
            write_atomic(&state_path, &bytes, false)?;
            Self::cleanup_migrated_legacy_files(&root);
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

    pub fn identity(&self) -> Arc<PersistentIdentity> {
        Arc::clone(&self.identity)
    }

    pub fn info(&self) -> StoreInfoDto {
        let local_device_id = self
            .state
            .lock()
            .map(|s| s.local_device_id.clone())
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

    /// One-time migration from legacy Windows scattered JSON files into unified `kfr-state.json`.
    fn import_legacy_files_once(root: &Path, state: &mut KfrAppState) {
        let now = now_unix_secs();
        // 1. Import legacy `lan-direct-pins.json` (`{ "192.168.5.9:52888": "<64-hex>" }`)
        if let Ok(raw) = fs::read_to_string(root.join("lan-direct-pins.json"))
            && let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw)
        {
            for (ep, pin) in map {
                if let Ok(norm_ep) = normalize_endpoint(&ep)
                    && decode_hex_fixed::<32>(&pin).is_ok()
                {
                    state
                        .tofu_pins
                        .insert(norm_ep.to_string(), pin.trim().to_ascii_lowercase());
                }
            }
        }
        // 2. Import legacy `app-preferences.json` (language, codec/fps/bitrate, savedDirectDevices)
        if let Ok(raw) = fs::read_to_string(root.join("app-preferences.json"))
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            if let Some(lang) = val.get("language").and_then(|v| v.as_str())
                && (lang == "en-US" || lang == "zh-CN")
            {
                state.preferences.language = lang.to_owned();
            }
            if let Some(fps) = val.get("targetFps").and_then(|v| v.as_u64()) {
                state.preferences.target_fps = (fps as u16).clamp(30, 240);
            }
            if let Some(kbps) = val.get("bitrateKbps").and_then(|v| v.as_u64()) {
                state.preferences.bitrate_mbps = ((kbps / 1000) as u16).clamp(4, 500);
            }
            if let Some(hosts) = val.get("savedDirectDevices").and_then(|v| v.as_array()) {
                for item in hosts {
                    let Some(ep) = item.get("endpoint").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let Ok(norm_ep) = normalize_endpoint(ep) else {
                        continue;
                    };
                    let ep_s = norm_ep.to_string();
                    let pin = item
                        .get("spkiPin")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| decode_hex_fixed::<32>(s).is_ok())
                        .or_else(|| state.tofu_pins.get(&ep_s).cloned())
                        .unwrap_or_default();
                    let name = item
                        .get("displayName")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&ep_s)
                        .to_owned();
                    let platform = item
                        .get("platform")
                        .and_then(|v| v.as_str())
                        .unwrap_or("macos")
                        .to_owned();
                    if !pin.is_empty() {
                        state.tofu_pins.insert(ep_s.clone(), pin.clone());
                    }
                    if !state.saved_hosts.iter().any(|h| h.endpoint == ep_s) {
                        state.saved_hosts.push(SavedDirectHost {
                            id: ep_s.clone(),
                            endpoint: ep_s,
                            display_name: name,
                            platform,
                            spki_sha256_hex: pin,
                            paired: false,
                            added_at_unix: now,
                            last_connected_unix: now,
                        });
                    }
                }
            }
        }
        // 3. Import legacy `assist-prefs.json`
        if let Ok(raw) = fs::read_to_string(root.join("assist-prefs.json"))
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            if let Some(code) = val.get("customCode").and_then(|v| v.as_str())
                && code.len() == 6
                && code.bytes().all(|b| b.is_ascii_digit())
            {
                state.preferences.custom_assist_code = code.to_owned();
            }
            if let Some(pol) = val.get("policy").and_then(|v| v.as_str()) {
                state.preferences.assist_code_policy = match pol.to_ascii_lowercase().as_str() {
                    "customonly" | "custom_only" => "custom_only".to_owned(),
                    "both" => "both".to_owned(),
                    _ => "temp_only".to_owned(),
                };
            }
        }
    }

    fn cleanup_migrated_legacy_files(root: &Path) {
        for name in [
            "app-preferences.json",
            "assist-prefs.json",
            "lan-direct-pins.json",
            "onboarding-prefs.json",
            "diagnostics-prefs.json",
        ] {
            let _ = fs::remove_file(root.join(name));
        }
    }

    /// Transactional reload-mutate-persist: reloads latest on-disk state so concurrent instances
    /// never clobber trust/pairing changes, and only commits to in-memory state AFTER disk write succeeds.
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
        self.persist_locked(&working)?;
        *guard = working;
        Ok(result)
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

    fn persist_locked(&self, state: &KfrAppState) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(state)?;
        write_atomic(&self.state_path, &bytes, false)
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
            bail!("custom_assist_code must be empty or exactly 6 ASCII digits");
        }
        self.mutate_transactional(|st| {
            st.preferences = prefs;
            Ok(())
        })
    }

    pub fn upsert_host(&self, mut host: SavedDirectHost) -> Result<()> {
        let normalized = normalize_endpoint(&host.endpoint)?.to_string();
        let pin_trimmed = host.spki_sha256_hex.trim().to_ascii_lowercase();
        if !pin_trimmed.is_empty() {
            decode_hex_fixed::<32>(&pin_trimmed).context("invalid host SPKI SHA-256 hex")?;
        }
        host.endpoint = normalized.clone();
        host.id = normalized;
        host.spki_sha256_hex = pin_trimmed.clone();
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
            if !pin_trimmed.is_empty() {
                st.tofu_pins.insert(host.endpoint.clone(), pin_trimmed);
            }
            if let Some(existing) = st
                .saved_hosts
                .iter_mut()
                .find(|h| h.endpoint.eq_ignore_ascii_case(&host.endpoint))
            {
                host.added_at_unix = existing.added_at_unix.min(host.added_at_unix);
                *existing = host;
            } else {
                ensure!(
                    st.saved_hosts.len() < MAX_SAVED_HOSTS,
                    "saved host limit ({MAX_SAVED_HOSTS}) reached"
                );
                st.saved_hosts.push(host);
            }
            Ok(())
        })
    }

    pub fn record_tofu_pin(&self, endpoint: &str, spki_hex: &str) -> Result<()> {
        let normalized = normalize_endpoint(endpoint)?.to_string();
        let pin_norm = spki_hex.trim().to_ascii_lowercase();
        decode_hex_fixed::<32>(&pin_norm).context("invalid TOFU SPKI SHA-256 hex")?;
        self.mutate_transactional(|st| {
            st.tofu_pins.insert(normalized, pin_norm);
            Ok(())
        })
    }

    /// Resolves the stored SPKI pin (from `saved_hosts` or `tofu_pins`) fail-closed:
    /// returns `Err` if a stored pin exists but is malformed instead of trusting anew!
    pub fn resolve_stored_pin(&self, endpoint: &str) -> Result<Option<[u8; 32]>> {
        let normalized = normalize_endpoint(endpoint)?.to_string();
        let st = self.snapshot()?;
        if let Some(host) = st
            .saved_hosts
            .iter()
            .find(|h| h.endpoint.eq_ignore_ascii_case(&normalized))
            && !host.spki_sha256_hex.trim().is_empty()
        {
            let pin = decode_hex_fixed::<32>(&host.spki_sha256_hex)
                .context("corrupted SPKI fingerprint in saved_hosts")?;
            return Ok(Some(pin));
        }
        if let Some(pin_hex) = st.tofu_pins.get(&normalized) {
            let pin = decode_hex_fixed::<32>(pin_hex)
                .context("corrupted SPKI fingerprint in tofu_pins")?;
            return Ok(Some(pin));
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
                ensure!(
                    st.paired_clients.len() < MAX_PAIRED_CLIENTS,
                    "paired client limit ({MAX_PAIRED_CLIENTS}) reached"
                );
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
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "kfr-store-test-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn identity_and_state_persist_across_reopen() {
        let dir = temp_dir("persist");
        let store1 = KfrStateStore::open(Some(&dir)).unwrap();
        let info1 = store1.info();
        assert_eq!(info1.spki_sha256_hex.len(), 64);
        assert_eq!(info1.ed25519_pub_hex.len(), 64);
        assert_eq!(info1.local_device_id.len(), 9);

        store1
            .upsert_host(SavedDirectHost {
                id: String::new(),
                endpoint: "192.168.5.9".into(),
                display_name: "Mac-mini".into(),
                platform: "macos".into(),
                spki_sha256_hex: "ab".repeat(32),
                paired: true,
                added_at_unix: 0,
                last_connected_unix: 0,
            })
            .unwrap();

        let sig = store1
            .identity()
            .sign_unattended(&info1.spki_sha256_hex, &info1.local_device_id, 1_700_000_000, &"cd".repeat(16));
        let msg = unattended_auth_transcript(
            &info1.spki_sha256_hex,
            &info1.local_device_id,
            1_700_000_000,
            &"cd".repeat(16),
        );
        assert!(verify_ed25519_signature(&info1.ed25519_pub_hex, &msg, &sig));
        assert!(!verify_ed25519_signature(&info1.ed25519_pub_hex, b"tampered", &sig));

        drop(store1);

        let store2 = KfrStateStore::open(Some(&dir)).unwrap();
        let info2 = store2.info();
        assert_eq!(info1.spki_sha256_hex, info2.spki_sha256_hex);
        assert_eq!(info1.ed25519_pub_hex, info2.ed25519_pub_hex);
        assert_eq!(info1.local_device_id, info2.local_device_id);
        let snap = store2.snapshot().unwrap();
        assert_eq!(snap.saved_hosts.len(), 1);
        assert_eq!(snap.saved_hosts[0].endpoint, "192.168.5.9:52888");
        assert!(snap.saved_hosts[0].paired);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_identity_fails_closed() {
        let dir = temp_dir("partial");
        let id_dir = dir.join(IDENTITY_SUBDIR);
        fs::create_dir_all(&id_dir).unwrap();
        fs::write(id_dir.join(CERT_FILENAME), b"orphan-cert").unwrap();
        assert!(KfrStateStore::open(Some(&dir)).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn paired_client_revoke_blocks_verification() {
        let dir = temp_dir("revoke");
        let store = KfrStateStore::open(Some(&dir)).unwrap();
        let peer_pub = "11".repeat(32);
        store
            .record_paired_client(PairedClientRecord {
                client_device_id: "mac-1".into(),
                display_name: "Mac-mini".into(),
                platform: "macos".into(),
                ed25519_pub_hex: peer_pub.clone(),
                paired_at_unix: 0,
                last_seen_unix: 0,
            })
            .unwrap();
        assert!(store.verify_paired_client_and_touch(&peer_pub));
        assert!(store.revoke_paired_client(&peer_pub).unwrap());
        assert!(!store.verify_paired_client_and_touch(&peer_pub));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_legacy_pins_and_preferences_once_and_fails_closed_on_malformed_pin() {
        let dir = temp_dir("legacy-migrate");
        fs::create_dir_all(&dir).unwrap();
        let pin = "ef".repeat(32);
        fs::write(
            dir.join("lan-direct-pins.json"),
            format!(r#"{{"192.168.5.9:52888":"{pin}"}}"#),
        )
        .unwrap();
        fs::write(
            dir.join("app-preferences.json"),
            format!(
                r#"{{"language":"en-US","targetFps":240,"bitrateKbps":300000,"savedDirectDevices":[{{"endpoint":"192.168.5.9:52888","displayName":"MacMini","platform":"macos","spkiPin":"{pin}"}}]}}"#
            ),
        )
        .unwrap();

        let store = KfrStateStore::open(Some(&dir)).unwrap();
        let snap = store.snapshot().unwrap();
        assert_eq!(snap.preferences.language, "en-US");
        assert_eq!(snap.preferences.target_fps, 240);
        assert_eq!(snap.preferences.bitrate_mbps, 300);
        assert_eq!(snap.saved_hosts.len(), 1);
        assert_eq!(snap.saved_hosts[0].display_name, "MacMini");
        assert_eq!(snap.tofu_pins.get("192.168.5.9:52888").map(String::as_str), Some(pin.as_str()));
        assert!(!dir.join("app-preferences.json").exists());
        assert!(!dir.join("lan-direct-pins.json").exists());

        // Corrupt on-disk pin -> resolve_stored_pin MUST fail closed (Err), never Ok(None)!
        let state_raw = fs::read_to_string(dir.join(STATE_FILENAME)).unwrap();
        fs::write(dir.join(STATE_FILENAME), state_raw.replace(&pin, "not-valid-hex")).unwrap();
        assert!(store.resolve_stored_pin("192.168.5.9:52888").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
