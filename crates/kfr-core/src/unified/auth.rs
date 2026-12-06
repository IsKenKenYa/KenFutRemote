//! Host-side authentication state machine: PublicKeyAuth (Ed25519 unattended) + PasscodeAuth (Argon2id).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use kfr_auth::{hash_password, verify_password};
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::{
    lan_direct::{LanBootstrapRequest, LanBootstrapResponse, unattended_auth_transcript},
    media::{MediaRejectReason, SessionPermissions},
};
use ring::rand::{SecureRandom, SystemRandom};

use crate::store::{
    KfrStateStore, PairedClientRecord, PersistentIdentity, decode_hex_fixed, encode_hex,
    now_unix_secs, verify_ed25519_signature,
};

use super::media::BootstrapContext;

const MAX_BOOTSTRAP_BYTES: usize = 8 * 1024;
const SESSION_TOKEN_TTL: Duration = Duration::from_secs(60);
const MAX_AUTHORIZED_SESSIONS: usize = 32;
const MAX_PASSCODE_FAILURES: u8 = 5;
const PASSCODE_LOCKOUT_WINDOW: Duration = Duration::from_secs(30);
const UNATTENDED_CLOCK_SKEW_SECS: u64 = 120;
const NONCE_TTL: Duration = Duration::from_secs(300);
const MAX_SEEN_NONCES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistCodePolicy {
    TempOnly = 0,
    CustomOnly = 1,
    Both = 2,
}

impl AssistCodePolicy {
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::CustomOnly,
            2 => Self::Both,
            _ => Self::TempOnly,
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "custom_only" | "custom" => Self::CustomOnly,
            "both" => Self::Both,
            _ => Self::TempOnly,
        }
    }
}

pub fn decode_platform(code: u8) -> DevicePlatform {
    match code {
        0 => DevicePlatform::Windows,
        1 => DevicePlatform::Macos,
        2 => DevicePlatform::Linux,
        3 => DevicePlatform::Ios,
        4 => DevicePlatform::Android,
        _ => DevicePlatform::Windows,
    }
}

pub fn platform_to_str(p: DevicePlatform) -> &'static str {
    match p {
        DevicePlatform::Windows => "windows",
        DevicePlatform::Macos => "macos",
        DevicePlatform::Linux => "linux",
        DevicePlatform::Ios => "ios",
        DevicePlatform::Android => "android",
    }
}

pub fn is_valid_six_digits(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

pub fn generate_random_hex<const N: usize>() -> Result<String> {
    let mut buf = [0u8; N];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| anyhow!("CSPRNG failed"))?;
    Ok(encode_hex(&buf))
}

pub struct HostAuthState {
    pub allow_remote_assist: bool,
    pub allow_unattended_paired: bool,
    pub policy: AssistCodePolicy,
    temp_passcode_hash: Option<String>,
    custom_passcode_hash: Option<String>,
    failures: u8,
    window_started: Option<Instant>,
    locked_at: Option<Instant>,
    seen_nonces: HashMap<String, Instant>,
}

impl HostAuthState {
    pub fn new(
        allow_remote_assist: bool,
        allow_unattended_paired: bool,
        policy: AssistCodePolicy,
        temp_code: &str,
        custom_code: &str,
    ) -> Result<Self> {
        Ok(Self {
            allow_remote_assist,
            allow_unattended_paired,
            policy,
            temp_passcode_hash: hash_if_valid(temp_code)?,
            custom_passcode_hash: hash_if_valid(custom_code)?,
            failures: 0,
            window_started: None,
            locked_at: None,
            seen_nonces: HashMap::new(),
        })
    }

    pub fn update_config(
        &mut self,
        allow_remote_assist: bool,
        allow_unattended_paired: bool,
        policy: AssistCodePolicy,
        temp_code: Option<&str>,
        custom_code: Option<&str>,
    ) -> Result<()> {
        self.allow_remote_assist = allow_remote_assist;
        self.allow_unattended_paired = allow_unattended_paired;
        self.policy = policy;
        if let Some(code) = temp_code {
            self.temp_passcode_hash = hash_if_valid(code)?;
        }
        if let Some(code) = custom_code {
            self.custom_passcode_hash = hash_if_valid(code)?;
        }
        Ok(())
    }

    pub fn verify_passcode(&mut self, passcode: &str) -> Result<(), &'static str> {
        if !self.allow_remote_assist {
            return Err("incoming_disabled");
        }
        let now = Instant::now();
        if let Some(locked_at) = self.locked_at {
            if now.saturating_duration_since(locked_at) < PASSCODE_LOCKOUT_WINDOW {
                return Err("rate_limited");
            }
            self.locked_at = None;
            self.window_started = None;
            self.failures = 0;
        }

        let mut matched = false;
        if is_valid_six_digits(passcode) {
            let check_temp =
                matches!(self.policy, AssistCodePolicy::TempOnly | AssistCodePolicy::Both);
            let check_custom = matches!(
                self.policy,
                AssistCodePolicy::CustomOnly | AssistCodePolicy::Both
            );
            if check_temp
                && let Some(ref hash) = self.temp_passcode_hash
                && verify_password(passcode, hash)
            {
                matched = true;
            }
            if !matched
                && check_custom
                && let Some(ref hash) = self.custom_passcode_hash
                && verify_password(passcode, hash)
            {
                matched = true;
            }
        }
        if matched {
            self.window_started = None;
            self.failures = 0;
            return Ok(());
        }

        let start = self.window_started.get_or_insert(now);
        if now.saturating_duration_since(*start) >= PASSCODE_LOCKOUT_WINDOW {
            *start = now;
            self.failures = 0;
        }
        self.failures = self.failures.saturating_add(1);
        if self.failures >= MAX_PASSCODE_FAILURES {
            self.locked_at = Some(now);
            return Err("rate_limited");
        }
        Err("incorrect_passcode")
    }

    pub fn check_and_record_nonce(&mut self, nonce_hex: &str) -> Result<(), &'static str> {
        if decode_hex_fixed::<16>(nonce_hex).is_err() {
            return Err("invalid_nonce");
        }
        let key = nonce_hex.trim().to_ascii_lowercase();
        let now = Instant::now();
        self.seen_nonces
            .retain(|_, ts| now.saturating_duration_since(*ts) < NONCE_TTL);
        if self.seen_nonces.contains_key(&key) {
            return Err("replayed_nonce");
        }
        if self.seen_nonces.len() >= MAX_SEEN_NONCES
            && let Some(oldest) = self
                .seen_nonces
                .iter()
                .min_by_key(|(_, ts)| *ts)
                .map(|(k, _)| k.clone())
        {
            self.seen_nonces.remove(&oldest);
        }
        self.seen_nonces.insert(key, now);
        Ok(())
    }
}

fn hash_if_valid(code: &str) -> Result<Option<String>> {
    if is_valid_six_digits(code) {
        Ok(Some(
            hash_password(code).map_err(|_| anyhow!("hashing 6-digit passcode"))?,
        ))
    } else {
        Ok(None)
    }
}

/// 从客户端 Ed25519 公钥（64 字符十六进制）派生规范设备 ID：`dev-<32hex>`。
/// 用于在会话仲裁与握手期强绑定自报 `client_device_id` 与已验签公钥，防止伪造设备 ID。
pub fn derive_device_id_from_ed25519_pub_hex(pub_hex: &str) -> Result<String> {
    let raw = decode_hex_fixed::<32>(pub_hex.trim())?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &raw);
    let hex: String = digest.as_ref()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!("dev-{hex}"))
}

/// 校验自报 `client_device_id` 与已验签/绑定的 Ed25519 公钥是否一致：
/// 若 `client_device_id` 采用 `dev-<32hex>` 规范格式，则必须精确等于公钥派生 ID。
pub fn verify_device_id_matches_pubkey(client_device_id: &str, pub_hex: &str) -> bool {
    let trimmed = client_device_id.trim();
    if let Some(suffix) = trimmed.strip_prefix("dev-")
        && suffix.len() == 32
        && suffix.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return derive_device_id_from_ed25519_pub_hex(pub_hex)
            .is_ok_and(|derived| trimmed.eq_ignore_ascii_case(&derived));
    }
    true
}

#[derive(Clone)]
pub struct AuthorizedSession {
    pub client_device_id: String,
    pub client_ed25519_pub_hex: Option<String>,
    pub paired: bool,
    pub max_permissions: SessionPermissions,
    pub expires: Instant,
}

pub async fn evaluate_auth_request(
    req: &LanBootstrapRequest,
    store: Arc<KfrStateStore>,
    identity: Arc<PersistentIdentity>,
    auth_state: Arc<Mutex<HostAuthState>>,
    authorized: Arc<Mutex<HashMap<String, AuthorizedSession>>>,
) -> (bool, bool, Option<String>, Option<&'static str>) {
    // Path A: PublicKeyAuth (Ed25519 unattended reconnect — zero passcode!)
    if let (Some(pub_hex), Some(ts), Some(nonce_hex), Some(sig_hex)) = (
        req.client_ed25519_pub_hex.as_deref(),
        req.auth_timestamp_unix,
        req.auth_nonce_hex.as_deref(),
        req.auth_signature_hex.as_deref(),
    ) {
        if now_unix_secs().abs_diff(ts) > UNATTENDED_CLOCK_SKEW_SECS {
            return (false, false, None, Some("timestamp_expired"));
        }
        if !auth_state
            .lock()
            .map(|g| g.allow_unattended_paired)
            .unwrap_or(false)
        {
            return (false, false, None, Some("unattended_disabled"));
        }
        let transcript = unattended_auth_transcript(
            &identity.spki_sha256_hex,
            &req.client_device_id,
            ts,
            nonce_hex,
        );
        if !verify_ed25519_signature(pub_hex, &transcript, sig_hex) {
            return (false, false, None, Some("invalid_signature"));
        }
        let pub_norm = pub_hex.trim().to_ascii_lowercase();
        if !verify_device_id_matches_pubkey(&req.client_device_id, &pub_norm) {
            return (false, false, None, Some("device_id_pubkey_mismatch"));
        }
        if !store
            .find_paired_client_by_device_id(&req.client_device_id)
            .is_some_and(|rec| rec.ed25519_pub_hex == pub_norm)
        {
            return (false, false, None, Some("device_id_pubkey_mismatch"));
        }
        if !store.verify_paired_client_and_touch(&req.client_device_id, &pub_norm) {
            return (false, false, None, Some("device_id_pubkey_mismatch"));
        }
        let nonce_ok = auth_state
            .lock()
            .map(|mut g| g.check_and_record_nonce(nonce_hex))
            .unwrap_or(Err("internal_error"));
        if let Err(reason) = nonce_ok {
            return (false, false, None, Some(reason));
        }
        return match issue_media_session(&authorized, &req.client_device_id, Some(pub_norm), true) {
            Ok(sid) => (true, true, Some(sid), None),
            Err(_) => (false, false, None, Some("internal_error")),
        };
    }

    // Path B: PasscodeAuth (6-digit code for first-time pairing or temporary assist)
    let passcode = req.passcode.clone();
    let auth_clone = Arc::clone(&auth_state);
    let verdict = tokio::task::spawn_blocking(move || {
        auth_clone
            .lock()
            .map_err(|_| "internal_error")
            .and_then(|mut g| g.verify_passcode(&passcode))
    })
    .await
    .unwrap_or(Err("internal_error"));
    if let Err(reason) = verdict {
        return (false, false, None, Some(reason));
    }

    // 口令路径只核对申报公钥的绑定，不证明持有对应私钥。
    let snapshot = match store.snapshot() {
        Ok(snapshot) => snapshot,
        Err(_) => return (false, false, None, Some("internal_error")),
    };
    let bound = snapshot.paired_clients.iter().filter(|c| c.client_device_id == req.client_device_id);
    let pub_norm = req.client_ed25519_pub_hex.as_deref().map(|s| s.trim().to_ascii_lowercase());
    if let Some(pub_hex) = pub_norm.as_deref() {
        if bound.clone().any(|c| c.ed25519_pub_hex != pub_hex) {
            return (false, false, None, Some("device_id_pubkey_mismatch"));
        }
        if snapshot.paired_clients.iter().any(|c| {
            c.ed25519_pub_hex == pub_hex && c.client_device_id != req.client_device_id
        }) {
            return (false, false, None, Some("pubkey_bound_to_other_device"));
        }
        if decode_hex_fixed::<32>(pub_hex).is_err() {
            return (false, false, None, Some("invalid_pubkey"));
        }
        if !verify_device_id_matches_pubkey(&req.client_device_id, pub_hex) {
            return (false, false, None, Some("device_id_pubkey_mismatch"));
        }
    } else if bound.count() != 0 {
        return (false, false, None, Some("device_id_requires_pubkey"));
    }

    let mut paired = false;
    if req.pair_permanently
        && let Some(pub_hex) = pub_norm.as_ref()
    {
        let rec = PairedClientRecord {
            client_device_id: req.client_device_id.clone(),
            display_name: req
                .client_display_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| req.client_device_id.clone()),
            platform: platform_to_str(req.client_platform).to_owned(),
            ed25519_pub_hex: pub_hex.clone(),
            paired_at_unix: 0,
            last_seen_unix: 0,
        };
        if store.record_paired_client(rec).is_err() {
            return (false, false, None, Some("internal_error"));
        }
        paired = true;
    }

    match issue_media_session(&authorized, &req.client_device_id, pub_norm, paired) {
        Ok(sid) => (true, paired, Some(sid), None),
        Err(_) => (false, false, None, Some("internal_error")),
    }
}

pub fn issue_media_session(
    authorized: &Arc<Mutex<HashMap<String, AuthorizedSession>>>,
    client_device_id: &str,
    client_ed25519_pub_hex: Option<String>,
    paired: bool,
) -> Result<String> {
    let sid = generate_random_hex::<16>()?;
    let mut map = authorized
        .lock()
        .map_err(|_| anyhow!("authorized session map poisoned"))?;
    let now = Instant::now();
    map.retain(|_, session| session.expires > now);
    if map.len() >= MAX_AUTHORIZED_SESSIONS
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(_, session)| session.expires)
            .map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
    let canonical_client_id = if let Some(pub_hex) = client_ed25519_pub_hex.as_deref() {
        // 已携带公钥时，会话仲裁键统一收敛到公钥派生 ID，杜绝不同自报名称绕过单会话仲裁。
        derive_device_id_from_ed25519_pub_hex(pub_hex).unwrap_or_else(|_| {
            if client_device_id.trim().is_empty() {
                "unknown".into()
            } else {
                client_device_id.into()
            }
        })
    } else if client_device_id.trim().is_empty() {
        "unknown".into()
    } else {
        client_device_id.into()
    };
    map.insert(
        sid.clone(),
        AuthorizedSession {
            client_device_id: canonical_client_id,
            client_ed25519_pub_hex,
            paired,
            max_permissions: SessionPermissions::ALL,
            expires: now + SESSION_TOKEN_TTL,
        },
    );
    Ok(sid)
}

pub(crate) async fn handle_auth_stream(
    conn: quinn::Connection,
    bootstrap: &BootstrapContext,
    authorized: Arc<Mutex<HashMap<String, AuthorizedSession>>>,
    sidecar_sessions: Arc<Mutex<HashMap<String, AuthorizedSession>>>,
    overloaded: bool,
) -> Result<()> {
    let (mut send, mut recv) = conn.accept_bi().await?;
    let bytes = recv.read_to_end(MAX_BOOTSTRAP_BYTES).await?;
    let (accepted, paired, session_id, reason) = if overloaded {
        (false, false, None, Some(MediaRejectReason::QueueFull.as_str()))
    } else {
        let req: LanBootstrapRequest = serde_json::from_slice(&bytes)?;
        evaluate_auth_request(
            &req,
            bootstrap.store.clone(),
            bootstrap.identity.clone(),
            bootstrap.auth_state.clone(),
            authorized.clone(),
        )
        .await
    };
    if let Some(ref sid) = session_id
        && let Ok(auth_map) = authorized.lock()
        && let Some(sess) = auth_map.get(sid)
        && let Ok(mut sc_map) = sidecar_sessions.lock()
    {
        let now = Instant::now();
        sc_map.retain(|_, s| s.expires > now);
        let mut active = sess.clone();
        active.expires = now + if active.paired {
            Duration::from_secs(3600)
        } else {
            Duration::from_secs(600)
        };
        sc_map.insert(sid.clone(), active);
    }
    let resp = LanBootstrapResponse {
        accepted,
        host_display_name: bootstrap.host_name.clone(),
        host_platform: bootstrap.platform,
        media_port: bootstrap.bound_port,
        spki_sha256_hex: bootstrap.identity.spki_sha256_hex.clone(),
        host_ed25519_pub_hex: Some(bootstrap.identity.ed25519_pub_hex.clone()),
        session_id,
        reason: reason.map(str::to_owned),
        paired,
    };
    send.write_all(&serde_json::to_vec(&resp)?).await?;
    send.finish()?;
    let _ = send.stopped().await;
    if overloaded {
        conn.close(2u8.into(), MediaRejectReason::QueueFull.as_str().as_bytes());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_cross_check_rejects_spoofed_dev_hex_and_accepts_derived_id() {
        let pub_hex = "42".repeat(32);
        let derived = derive_device_id_from_ed25519_pub_hex(&pub_hex).expect("derived id");
        assert!(derived.starts_with("dev-"));
        assert_eq!(derived.len(), 36);
        assert!(verify_device_id_matches_pubkey(&derived, &pub_hex));
        // 伪造的 dev-<32hex> 必须被拒绝
        let spoofed = format!("dev-{}", "ff".repeat(16));
        assert!(!verify_device_id_matches_pubkey(&spoofed, &pub_hex));
        // 非规范显示名不受 dev-32hex 约束，仲裁键仍由 issue_media_session 收敛到派生 ID
        assert!(verify_device_id_matches_pubkey("my-laptop", &pub_hex));
    }
}
