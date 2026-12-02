//! Unified in-process KenFutRemote Host (`:52888` auth/pairing + `:52889` media) & Direct Client.
//!
//! Eliminates the two-process / two-certificate split between `kfrd` and desktop UI shells:
//! - Both `:52888` (ALPN `kfr-lan-direct-v1`) and `:52889` (ALPN `kfr-media-v1`) share the EXACT
//!   same in-memory `PersistentIdentity` TLS 1.3 cert/key from `<data_root>/identity/`.
//! - Authorized sessions from `:52888` are inserted directly into `:52889`'s in-memory session map
//!   (zero IPC polling, zero subprocess spawning, guaranteed SPKI parity).
//! - Supports permanent one-time Ed25519 pairing (pair once with 6-digit code -> zero-code
//!   unattended reconnect forever) alongside ephemeral one-time Remote Assist codes.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use kfr_auth::{hash_password, verify_password};
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::lan_direct::{
    LanBootstrapRequest, LanBootstrapResponse, unattended_auth_transcript,
};
use kfr_protocol::extensions::media::{
    DEFAULT_MEDIA_PORT, MAX_VIDEO_FRAME_BYTES, MEDIA_ALPN, VideoFrameHeader,
};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Endpoint, Incoming, TransportConfig};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::client::{
    Resumption,
    danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error as TlsError, SignatureScheme};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::media_c_api::{
    KfrMediaHostSessionCb, KfrMediaInputCb, OutgoingFrame, SendCtx, codec_from_code,
    codecs_from_mask, media_runtime, media_transport_config, run_host_connection,
};
use crate::store::{
    KfrPreferences, KfrStateStore, PairedClientRecord, PersistentIdentity, SavedDirectHost,
    decode_hex_fixed, encode_hex, normalize_endpoint, now_unix_secs, spki_sha256,
    verify_ed25519_signature,
};

pub const LAN_DIRECT_ALPN: &[u8] = b"kfr-lan-direct-v1";
const MAX_BOOTSTRAP_BYTES: usize = 8 * 1024;
const MAX_CONCURRENT_AUTH_CONNS: usize = 32;
const AUTH_CONN_TIMEOUT: Duration = Duration::from_secs(5);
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

fn decode_platform(code: u8) -> DevicePlatform {
    match code {
        0 => DevicePlatform::Windows,
        1 => DevicePlatform::Macos,
        2 => DevicePlatform::Linux,
        3 => DevicePlatform::Ios,
        4 => DevicePlatform::Android,
        _ => DevicePlatform::Windows,
    }
}

fn platform_to_str(p: DevicePlatform) -> &'static str {
    match p {
        DevicePlatform::Windows => "windows",
        DevicePlatform::Macos => "macos",
        DevicePlatform::Linux => "linux",
        DevicePlatform::Ios => "ios",
        DevicePlatform::Android => "android",
    }
}

fn is_valid_six_digits(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

struct HostAuthState {
    allow_remote_assist: bool,
    allow_unattended_paired: bool,
    policy: AssistCodePolicy,
    temp_passcode_hash: Option<String>,
    custom_passcode_hash: Option<String>,
    failures: u8,
    window_started: Option<Instant>,
    locked_at: Option<Instant>,
    seen_nonces: HashMap<String, Instant>,
}

impl HostAuthState {
    fn new(
        allow_remote_assist: bool,
        allow_unattended_paired: bool,
        policy: AssistCodePolicy,
        temp_code: &str,
        custom_code: &str,
    ) -> Result<Self> {
        let temp_passcode_hash = if is_valid_six_digits(temp_code) {
            Some(hash_password(temp_code).map_err(|_| anyhow!("hashing temporary passcode"))?)
        } else {
            None
        };
        let custom_passcode_hash = if is_valid_six_digits(custom_code) {
            Some(hash_password(custom_code).map_err(|_| anyhow!("hashing custom passcode"))?)
        } else {
            None
        };
        Ok(Self {
            allow_remote_assist,
            allow_unattended_paired,
            policy,
            temp_passcode_hash,
            custom_passcode_hash,
            failures: 0,
            window_started: None,
            locked_at: None,
            seen_nonces: HashMap::new(),
        })
    }

    fn update_config(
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
            self.temp_passcode_hash = if is_valid_six_digits(code) {
                Some(hash_password(code).map_err(|_| anyhow!("hashing temporary passcode"))?)
            } else {
                None
            };
        }
        if let Some(code) = custom_code {
            self.custom_passcode_hash = if is_valid_six_digits(code) {
                Some(hash_password(code).map_err(|_| anyhow!("hashing custom passcode"))?)
            } else {
                None
            };
        }
        Ok(())
    }

    fn verify_passcode(&mut self, passcode: &str) -> Result<(), &'static str> {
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
            let check_temp = matches!(self.policy, AssistCodePolicy::TempOnly | AssistCodePolicy::Both);
            let check_custom = matches!(self.policy, AssistCodePolicy::CustomOnly | AssistCodePolicy::Both);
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

    fn check_and_record_nonce(&mut self, nonce_hex: &str) -> Result<(), &'static str> {
        if decode_hex_fixed::<16>(nonce_hex).is_err() {
            return Err("invalid_nonce");
        }
        let key = nonce_hex.trim().to_ascii_lowercase();
        let now = Instant::now();
        self.seen_nonces
            .retain(|_, seen_at| now.saturating_duration_since(*seen_at) < NONCE_TTL);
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

fn generate_random_hex<const N: usize>() -> Result<String> {
    let mut buf = [0u8; N];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| anyhow!("CSPRNG failed"))?;
    Ok(encode_hex(&buf))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedHostStatusDto {
    pub running: bool,
    pub auth_addr: String,
    pub media_addr: String,
    pub spki_sha256_hex: String,
    pub ed25519_pub_hex: String,
    pub allow_remote_assist: bool,
    pub allow_unattended_paired: bool,
    pub paired_clients_count: usize,
}

/// Unified in-process Host managing BOTH `:52888` auth/pairing and `:52889` media with one cert.
pub struct KfrCoreHostHandle {
    store: Arc<KfrStateStore>,
    auth_local_addr: SocketAddr,
    media_local_addr: SocketAddr,
    auth_state: Arc<Mutex<HostAuthState>>,
    active_sender: Arc<Mutex<Option<mpsc::Sender<OutgoingFrame>>>>,
    shutdown: Arc<Notify>,
    auth_worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    media_worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl KfrCoreHostHandle {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        store: Arc<KfrStateStore>,
        auth_bind: SocketAddr,
        media_bind: SocketAddr,
        display_name: String,
        platform: DevicePlatform,
        temp_passcode: &str,
        native_w: u32,
        native_h: u32,
        max_fps: u16,
        codecs_mask: u8,
        on_input: Option<KfrMediaInputCb>,
        on_session: Option<KfrMediaHostSessionCb>,
        user_ctx: SendCtx,
    ) -> Result<Self> {
        let identity = store.identity();
        let snap = store.snapshot()?;
        let policy = AssistCodePolicy::from_str(&snap.preferences.assist_code_policy);
        let auth_state = Arc::new(Mutex::new(HostAuthState::new(
            snap.preferences.allow_remote_assist,
            snap.preferences.allow_unattended_paired,
            policy,
            temp_passcode,
            &snap.preferences.custom_assist_code,
        )?));

        let auth_quic = build_server_quic_config(&identity, LAN_DIRECT_ALPN, true)?;
        let media_quic = build_server_quic_config(&identity, MEDIA_ALPN, false)?;

        let rt = media_runtime()?;
        let _guard = rt.enter();

        let auth_endpoint = Endpoint::server(auth_quic, auth_bind)
            .with_context(|| format!("port_in_use: failed to bind auth port {auth_bind}"))?;
        let auth_local_addr = auth_endpoint.local_addr()?;

        let media_endpoint = match Endpoint::server(media_quic, media_bind) {
            Ok(ep) => ep,
            Err(err) => {
                auth_endpoint.close(0u8.into(), b"media bind failed");
                return Err(anyhow!("port_in_use: failed to bind media port {media_bind}: {err}"));
            }
        };
        let media_local_addr = media_endpoint.local_addr()?;

        let authorized = Arc::new(Mutex::new(HashMap::<String, Instant>::new()));
        let active_sender = Arc::new(Mutex::new(None::<mpsc::Sender<OutgoingFrame>>));
        let shutdown = Arc::new(Notify::new());

        // Spawn :52888 auth/pairing listener sharing `authorized` and `store` directly
        let auth_store = Arc::clone(&store);
        let auth_id = Arc::clone(&identity);
        let auth_cfg = Arc::clone(&auth_state);
        let auth_sessions = Arc::clone(&authorized);
        let auth_shut = Arc::clone(&shutdown);
        let host_name = if display_name.trim().is_empty() {
            snap.local_display_name.clone()
        } else {
            display_name
        };
        let media_port = media_local_addr.port();

        let auth_worker = rt.spawn(async move {
            let mut tasks = JoinSet::new();
            loop {
                tokio::select! {
                    _ = auth_shut.notified() => break,
                    incoming = auth_endpoint.accept() => {
                        let Some(incoming) = incoming else { break };
                        if tasks.len() >= MAX_CONCURRENT_AUTH_CONNS {
                            incoming.refuse();
                            continue;
                        }
                        let st = Arc::clone(&auth_store);
                        let id = Arc::clone(&auth_id);
                        let cfg = Arc::clone(&auth_cfg);
                        let sess = Arc::clone(&auth_sessions);
                        let name = host_name.clone();
                        tasks.spawn(async move {
                            let _ = timeout(
                                AUTH_CONN_TIMEOUT,
                                handle_auth_connection(incoming, st, id, cfg, sess, name, platform, media_port),
                            ).await;
                        });
                    }
                    _ = tasks.join_next(), if !tasks.is_empty() => {}
                }
            }
            let _ = timeout(Duration::from_millis(400), async {
                while tasks.join_next().await.is_some() {}
            })
            .await;
            auth_endpoint.close(0u8.into(), b"host stopping");
            tasks.shutdown().await;
            auth_endpoint.wait_idle().await;
        });

        // Spawn :52889 media listener using the EXACT same `authorized` map and `identity`
        let media_sessions = Arc::clone(&authorized);
        let media_sender = Arc::clone(&active_sender);
        let media_shut = Arc::clone(&shutdown);
        let supported_codecs = codecs_from_mask(codecs_mask);

        let media_worker = rt.spawn(async move {
            loop {
                tokio::select! {
                    _ = media_shut.notified() => break,
                    incoming = media_endpoint.accept() => {
                        let Some(incoming) = incoming else { break };
                        let Ok(conn) = incoming.await else { continue };
                        run_host_connection(
                            conn,
                            &media_sessions,
                            &media_sender,
                            &media_shut,
                            &supported_codecs,
                            native_w,
                            native_h,
                            max_fps,
                            on_input,
                            on_session,
                            user_ctx,
                        )
                        .await;
                    }
                }
            }
            if let Ok(mut guard) = media_sender.lock() {
                *guard = None;
            }
            media_endpoint.close(0u8.into(), b"media host stopping");
            media_endpoint.wait_idle().await;
        });

        Ok(Self {
            store,
            auth_local_addr,
            media_local_addr,
            auth_state,
            active_sender,
            shutdown,
            auth_worker: Mutex::new(Some(auth_worker)),
            media_worker: Mutex::new(Some(media_worker)),
        })
    }

    pub fn auth_addr(&self) -> SocketAddr {
        self.auth_local_addr
    }

    pub fn media_addr(&self) -> SocketAddr {
        self.media_local_addr
    }

    pub fn status(&self) -> UnifiedHostStatusDto {
        let (allow_assist, allow_unattended) = self
            .auth_state
            .lock()
            .map(|g| (g.allow_remote_assist, g.allow_unattended_paired))
            .unwrap_or((false, false));
        let paired_clients_count = self
            .store
            .snapshot()
            .map(|s| s.paired_clients.len())
            .unwrap_or(0);
        let id = self.store.identity();
        UnifiedHostStatusDto {
            running: true,
            auth_addr: self.auth_local_addr.to_string(),
            media_addr: self.media_local_addr.to_string(),
            spki_sha256_hex: id.spki_sha256_hex.clone(),
            ed25519_pub_hex: id.ed25519_pub_hex.clone(),
            allow_remote_assist: allow_assist,
            allow_unattended_paired: allow_unattended,
            paired_clients_count,
        }
    }

    pub fn set_assist_config(
        &self,
        allow_assist: bool,
        allow_unattended: bool,
        policy: AssistCodePolicy,
        temp_code: Option<&str>,
        custom_code: Option<&str>,
    ) -> Result<()> {
        let mut guard = self
            .auth_state
            .lock()
            .map_err(|_| anyhow!("host auth lock poisoned"))?;
        guard.update_config(allow_assist, allow_unattended, policy, temp_code, custom_code)
    }

    pub fn send_frame(
        &self,
        frame_id: u64,
        pts_us: u64,
        codec_code: u8,
        flags: u8,
        width: u16,
        height: u16,
        payload: &[u8],
    ) -> i32 {
        let Some(codec) = codec_from_code(codec_code) else {
            return -5;
        };
        if payload.is_empty() || payload.len() > MAX_VIDEO_FRAME_BYTES {
            return -6;
        }
        let sender = self.active_sender.lock().ok().and_then(|g| g.clone());
        let Some(tx) = sender else {
            return -4;
        };
        let frame = OutgoingFrame {
            header: VideoFrameHeader {
                frame_id,
                pts_us,
                codec,
                flags,
                width,
                height,
                payload_len: payload.len() as u32,
            },
            payload: payload.to_vec(),
        };
        match tx.try_send(frame) {
            Ok(()) => 0,
            Err(mpsc::error::TrySendError::Full(_)) => 1,
            Err(mpsc::error::TrySendError::Closed(_)) => -4,
        }
    }

    pub fn stop(self) {
        self.shutdown.notify_waiters();
        if let Ok(rt) = media_runtime() {
            if let Ok(mut g) = self.auth_worker.lock()
                && let Some(h) = g.take()
            {
                let _ = rt.block_on(async {
                    let _ = timeout(Duration::from_secs(2), h).await;
                });
            }
            if let Ok(mut g) = self.media_worker.lock()
                && let Some(h) = g.take()
            {
                let _ = rt.block_on(async {
                    let _ = timeout(Duration::from_secs(2), h).await;
                });
            }
        }
    }
}

fn build_server_quic_config(
    identity: &PersistentIdentity,
    alpn: &[u8],
    is_auth: bool,
) -> Result<quinn::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(identity.cert_chain.clone(), identity.clone_private_key())?;
    tls.alpn_protocols = vec![alpn.to_vec()];
    tls.send_tls13_tickets = 0;

    let mut quic = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    if is_auth {
        let mut transport = TransportConfig::default();
        let recv_win = (MAX_BOOTSTRAP_BYTES as u32 + 1).into();
        transport
            .max_concurrent_bidi_streams(1u8.into())
            .max_concurrent_uni_streams(0u8.into())
            .stream_receive_window(recv_win)
            .receive_window(recv_win)
            .datagram_receive_buffer_size(None);
        quic.transport_config(Arc::new(transport));
    } else {
        quic.transport_config(media_transport_config());
    }
    Ok(quic)
}

#[allow(clippy::too_many_arguments)]
async fn handle_auth_connection(
    incoming: Incoming,
    store: Arc<KfrStateStore>,
    identity: Arc<PersistentIdentity>,
    auth_state: Arc<Mutex<HostAuthState>>,
    authorized: Arc<Mutex<HashMap<String, Instant>>>,
    host_display_name: String,
    host_platform: DevicePlatform,
    media_port: u16,
) -> Result<()> {
    let conn = incoming.await?;
    let (mut send, mut recv) = conn.accept_bi().await?;
    let bytes = recv.read_to_end(MAX_BOOTSTRAP_BYTES).await?;
    let req: LanBootstrapRequest = serde_json::from_slice(&bytes)?;

    let (accepted, paired, session_id, reason) = evaluate_auth_request(
        &req,
        Arc::clone(&store),
        Arc::clone(&identity),
        Arc::clone(&auth_state),
        Arc::clone(&authorized),
    )
    .await;

    let resp = LanBootstrapResponse {
        accepted,
        host_display_name,
        host_platform,
        gamestream_port: media_port,
        spki_sha256_hex: identity.spki_sha256_hex.clone(),
        session_id,
        reason: reason.map(str::to_owned),
        paired,
    };
    send.write_all(&serde_json::to_vec(&resp)?).await?;
    send.finish()?;
    let _ = send.stopped().await;
    Ok(())
}

async fn evaluate_auth_request(
    req: &LanBootstrapRequest,
    store: Arc<KfrStateStore>,
    identity: Arc<PersistentIdentity>,
    auth_state: Arc<Mutex<HostAuthState>>,
    authorized: Arc<Mutex<HashMap<String, Instant>>>,
) -> (bool, bool, Option<String>, Option<&'static str>) {
    // Path A: Unattended Ed25519 Signed Reconnect (zero passcode!)
    if let (Some(pub_hex), Some(ts), Some(nonce_hex), Some(sig_hex)) = (
        req.client_ed25519_pub_hex.as_deref(),
        req.auth_timestamp_unix,
        req.auth_nonce_hex.as_deref(),
        req.auth_signature_hex.as_deref(),
    ) {
        let now = now_unix_secs();
        if now.abs_diff(ts) > UNATTENDED_CLOCK_SKEW_SECS {
            return (false, false, None, Some("timestamp_expired"));
        }
        {
            let Ok(guard) = auth_state.lock() else {
                return (false, false, None, Some("internal_error"));
            };
            if !guard.allow_unattended_paired {
                return (false, false, None, Some("unattended_disabled"));
            }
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
        if !store.verify_paired_client_and_touch(pub_hex) {
            return (false, false, None, Some("unpaired_client"));
        }
        {
            let Ok(mut guard) = auth_state.lock() else {
                return (false, false, None, Some("internal_error"));
            };
            if let Err(reason) = guard.check_and_record_nonce(nonce_hex) {
                return (false, false, None, Some(reason));
            }
        }
        return match issue_media_session(&authorized) {
            Ok(sid) => (true, true, Some(sid), None),
            Err(_) => (false, false, None, Some("internal_error")),
        };
    }

    // Path B: 6-Digit Verification Code (First-Time Direct Pairing or Ephemeral Remote Assist)
    let passcode = req.passcode.clone();
    let auth_clone = Arc::clone(&auth_state);
    let verdict = tokio::task::spawn_blocking(move || {
        let Ok(mut guard) = auth_clone.lock() else {
            return Err("internal_error");
        };
        guard.verify_passcode(&passcode)
    })
    .await
    .unwrap_or(Err("internal_error"));

    if let Err(reason) = verdict {
        return (false, false, None, Some(reason));
    }

    let mut paired = false;
    if req.pair_permanently
        && let Some(pub_hex) = req.client_ed25519_pub_hex.as_deref()
        && decode_hex_fixed::<32>(pub_hex).is_ok()
    {
        let rec = PairedClientRecord {
            client_device_id: req.client_device_id.clone(),
            display_name: req
                .client_display_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| req.client_device_id.clone()),
            platform: platform_to_str(req.client_platform).to_owned(),
            ed25519_pub_hex: pub_hex.to_ascii_lowercase(),
            paired_at_unix: 0,
            last_seen_unix: 0,
        };
        if store.record_paired_client(rec).is_ok() {
            paired = true;
        }
    }

    match issue_media_session(&authorized) {
        Ok(sid) => (true, paired, Some(sid), None),
        Err(_) => (false, false, None, Some("internal_error")),
    }
}

fn issue_media_session(authorized: &Arc<Mutex<HashMap<String, Instant>>>) -> Result<String> {
    let sid = generate_random_hex::<16>()?;
    let mut map = authorized
        .lock()
        .map_err(|_| anyhow!("authorized session map poisoned"))?;
    let now = Instant::now();
    map.retain(|_, exp| *exp > now);
    if map.len() >= MAX_AUTHORIZED_SESSIONS
        && let Some(oldest) = map.iter().min_by_key(|(_, exp)| *exp).map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
    map.insert(sid.clone(), now + SESSION_TOKEN_TTL);
    Ok(sid)
}

// MARK: - Unified Direct Client (`:52888` auth with TOFU + Unattended Ed25519)

#[derive(Debug)]
struct TofuClientVerifier {
    expected_ip: std::net::IpAddr,
    pin: Mutex<Option<[u8; 32]>>,
    mismatch: OnceLock<([u8; 32], [u8; 32])>,
    provider: Arc<CryptoProvider>,
}

impl TofuClientVerifier {
    fn new(expected_ip: std::net::IpAddr, stored_pin: Option<[u8; 32]>) -> Self {
        Self {
            expected_ip,
            pin: Mutex::new(stored_pin),
            mismatch: OnceLock::new(),
            provider: Arc::new(rustls::crypto::ring::default_provider()),
        }
    }

    fn established_pin(&self) -> Option<[u8; 32]> {
        self.pin.lock().ok().and_then(|g| *g)
    }

    fn check(&self, expected: [u8; 32], presented: [u8; 32]) -> Result<(), TlsError> {
        if expected == presented {
            return Ok(());
        }
        let _ = self.mismatch.set((expected, presented));
        Err(TlsError::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ))
    }
}

impl ServerCertVerifier for TofuClientVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if *server_name != ServerName::IpAddress(self.expected_ip.into()) {
            return Err(TlsError::InvalidCertificate(CertificateError::NotValidForName));
        }
        let fp = spki_sha256(end_entity)
            .map_err(|_| TlsError::InvalidCertificate(CertificateError::BadEncoding))?;
        if let Some(expected) = self.established_pin() {
            self.check(expected, fp)?;
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("kfr-lan-direct-v1 requires TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let proof = verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )?;
        let fp = spki_sha256(cert)
            .map_err(|_| TlsError::InvalidCertificate(CertificateError::BadEncoding))?;
        let mut guard = self
            .pin
            .lock()
            .map_err(|_| TlsError::General("TOFU verifier lock poisoned".into()))?;
        self.check(*guard.get_or_insert(fp), fp)?;
        Ok(proof)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectConnectResultDto {
    pub ok: bool,
    pub accepted: bool,
    pub paired: bool,
    pub needs_passcode: bool,
    pub endpoint: String,
    pub media_endpoint: String,
    pub host_display_name: String,
    pub host_platform: String,
    pub spki_sha256_hex: String,
    pub session_id: Option<String>,
    pub reason: Option<String>,
    pub error: Option<String>,
}

/// Connects to a remote host `:52888` using either:
/// - **Unattended Ed25519 mode** (when `passcode` is `None` or empty) — zero 6-digit prompt!
/// - **6-Digit code mode** (when `passcode` is supplied; sets `pair_permanently` for Direct Devices
///   so future connections are unattended, or `false` for one-time Remote Assist).
pub fn direct_connect(
    store: &KfrStateStore,
    endpoint_raw: &str,
    passcode: Option<&str>,
    pair_permanently: bool,
    client_display_name: &str,
    client_platform: DevicePlatform,
    timeout_ms: u32,
) -> DirectConnectResultDto {
    let endpoint = match normalize_endpoint(endpoint_raw) {
        Ok(ep) => ep,
        Err(err) => return err_result(endpoint_raw, format!("invalid_endpoint: {err}")),
    };
    let endpoint_str = endpoint.to_string();
    let existing = store.find_host(&endpoint_str);
    // Fail-closed: if a stored pin exists (in saved_hosts OR tofu_pins) and is corrupted/malformed,
    // abort BEFORE dialing rather than silently dropping to trust-on-first-use!
    let stored_pin = match store.resolve_stored_pin(&endpoint_str) {
        Ok(pin) => pin,
        Err(err) => return err_result(&endpoint_str, format!("invalid_saved_pin: {err}")),
    };

    let snap = match store.snapshot() {
        Ok(s) => s,
        Err(err) => return err_result(&endpoint_str, err.to_string()),
    };
    let identity = store.identity();
    let rt = match media_runtime() {
        Ok(r) => r,
        Err(err) => return err_result(&endpoint_str, err.to_string()),
    };

    let deadline = Duration::from_millis(u64::from(timeout_ms.clamp(1000, 15000)));
    let code_trimmed = passcode.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let local_id = snap.local_device_id.clone();
    let local_name = if client_display_name.trim().is_empty() {
        snap.local_display_name.clone()
    } else {
        client_display_name.trim().to_owned()
    };

    let outcome = rt.block_on(async move {
        let verifier = Arc::new(TofuClientVerifier::new(endpoint.ip(), stored_pin));
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::clone(&verifier.provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth();
        tls.resumption = Resumption::disabled();
        tls.alpn_protocols = vec![LAN_DIRECT_ALPN.to_vec()];
        let quic = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        let local_bind = match endpoint {
            SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
        };
        let mut client_ep = Endpoint::client(local_bind)?;
        client_ep.set_default_client_config(quic);

        let res = timeout(deadline, async {
            let conn = client_ep
                .connect(endpoint, &endpoint.ip().to_string())?
                .await
                .map_err(|err| {
                    if let Some((exp, got)) = verifier.mismatch.get() {
                        anyhow!(
                            "spki_mismatch: expected {}..., got {}...",
                            &encode_hex(exp)[..12],
                            &encode_hex(got)[..12]
                        )
                    } else {
                        anyhow!("tls_handshake_failed: {err}")
                    }
                })?;

            let fp = verifier
                .established_pin()
                .context("TLS handshake did not establish SPKI pin")?;
            let host_spki_hex = encode_hex(&fp);

            let request = if let Some(code) = code_trimmed {
                LanBootstrapRequest {
                    passcode: code,
                    client_device_id: local_id,
                    client_platform,
                    client_display_name: Some(local_name),
                    client_ed25519_pub_hex: Some(identity.ed25519_pub_hex.clone()),
                    pair_permanently,
                    auth_timestamp_unix: None,
                    auth_nonce_hex: None,
                    auth_signature_hex: None,
                }
            } else {
                let ts = now_unix_secs();
                let nonce = generate_random_hex::<16>()?;
                let sig = identity.sign_unattended(&host_spki_hex, &local_id, ts, &nonce);
                LanBootstrapRequest {
                    passcode: String::new(),
                    client_device_id: local_id,
                    client_platform,
                    client_display_name: Some(local_name),
                    client_ed25519_pub_hex: Some(identity.ed25519_pub_hex.clone()),
                    pair_permanently: false,
                    auth_timestamp_unix: Some(ts),
                    auth_nonce_hex: Some(nonce),
                    auth_signature_hex: Some(sig),
                }
            };

            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(&serde_json::to_vec(&request)?).await?;
            send.finish()?;
            let raw = recv.read_to_end(MAX_BOOTSTRAP_BYTES).await?;
            let resp: LanBootstrapResponse = serde_json::from_slice(&raw)?;
            ensure!(
                resp.spki_sha256_hex.eq_ignore_ascii_case(&host_spki_hex),
                "spki_mismatch: response SPKI does not match TLS certificate"
            );
            conn.close(0u8.into(), b"done");
            Ok::<_, anyhow::Error>((resp, host_spki_hex))
        })
        .await;

        client_ep.wait_idle().await;
        match res {
            Ok(inner) => inner,
            Err(_) => bail!("timeout: connecting to {endpoint} timed out"),
        }
    });

    match outcome {
        Ok((resp, spki_hex)) => {
            let media_port = if resp.gamestream_port == 0 || resp.gamestream_port == 47_989 {
                DEFAULT_MEDIA_PORT
            } else {
                resp.gamestream_port
            };
            let media_ep = SocketAddr::new(endpoint.ip(), media_port).to_string();
            let plat_str = platform_to_str(resp.host_platform).to_owned();
            let final_paired = resp.paired || existing.as_ref().is_some_and(|e| e.paired && resp.accepted);

            if resp.accepted {
                // Always retain TOFU SPKI fingerprint (even for one-time Remote Assist) without
                // granting unattended access or adding temporary peers to saved_hosts.
                let _ = store.record_tofu_pin(&endpoint_str, &spki_hex);
            }

            if resp.accepted && (pair_permanently || resp.paired || existing.is_some()) {
                let display = existing
                    .as_ref()
                    .map(|e| e.display_name.clone())
                    .filter(|n| !n.trim().is_empty() && n != &endpoint_str && n != &endpoint.ip().to_string())
                    .unwrap_or_else(|| {
                        if resp.host_display_name.trim().is_empty() {
                            endpoint.ip().to_string()
                        } else {
                            resp.host_display_name.clone()
                        }
                    });
                let _ = store.upsert_host(SavedDirectHost {
                    id: endpoint_str.clone(),
                    endpoint: endpoint_str.clone(),
                    display_name: display,
                    platform: plat_str.clone(),
                    spki_sha256_hex: spki_hex.clone(),
                    paired: final_paired,
                    added_at_unix: existing.as_ref().map(|e| e.added_at_unix).unwrap_or(0),
                    last_connected_unix: now_unix_secs(),
                });
            }

            let needs_passcode = !resp.accepted
                && matches!(
                    resp.reason.as_deref(),
                    Some("unpaired_client" | "incorrect_passcode" | "unattended_disabled")
                );

            DirectConnectResultDto {
                ok: true,
                accepted: resp.accepted,
                paired: final_paired,
                needs_passcode,
                endpoint: endpoint_str,
                media_endpoint: media_ep,
                host_display_name: resp.host_display_name,
                host_platform: plat_str,
                spki_sha256_hex: spki_hex,
                session_id: resp.session_id,
                reason: resp.reason,
                error: None,
            }
        }
        Err(err) => err_result(&endpoint_str, err.to_string()),
    }
}

fn err_result(endpoint: &str, err: String) -> DirectConnectResultDto {
    DirectConnectResultDto {
        ok: false,
        accepted: false,
        paired: false,
        needs_passcode: false,
        endpoint: endpoint.to_owned(),
        media_endpoint: String::new(),
        host_display_name: String::new(),
        host_platform: String::new(),
        spki_sha256_hex: String::new(),
        session_id: None,
        reason: None,
        error: Some(err),
    }
}

// MARK: - Exported C ABI for Unified Store, Unified Host, and Direct Connect

pub struct KfrCoreStoreHandle {
    inner: Arc<KfrStateStore>,
}

unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

fn to_owned_c_string(s: String) -> *mut c_char {
    CString::new(s).map(CString::into_raw).unwrap_or(null_mut())
}

fn write_err_out(err_out: *mut *mut c_char, msg: String) {
    if !err_out.is_null() {
        unsafe {
            *err_out = to_owned_c_string(msg);
        }
    }
}

/// Opens (or initializes) the unified single-directory KenFutRemote state & Ed25519 identity store.
/// Pass NULL or empty string for `data_dir_or_null` to use the canonical OS per-user directory.
///
/// # Safety
/// `data_dir_or_null` may be NULL or a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_open(
    data_dir_or_null: *const c_char,
) -> *mut KfrCoreStoreHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let dir = unsafe { cstr_to_str(data_dir_or_null) }
            .filter(|s| !s.trim().is_empty())
            .map(Path::new);
        match KfrStateStore::open(dir) {
            Ok(store) => Box::into_raw(Box::new(KfrCoreStoreHandle {
                inner: Arc::new(store),
            })),
            Err(_) => null_mut(),
        }
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must come from `kfr_core_store_open` and be closed once after all hosts using it stop.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_close(handle: *mut KfrCoreStoreHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        unsafe { drop(Box::from_raw(handle)) };
    }));
}

/// # Safety
/// `handle` must be a live handle returned by `kfr_core_store_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_info_json(handle: *mut KfrCoreStoreHandle) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return null_mut();
        };
        serde_json::to_string(&store.inner.info())
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be a live handle returned by `kfr_core_store_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_get_state_json(
    handle: *mut KfrCoreStoreHandle,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return null_mut();
        };
        store
            .inner
            .snapshot()
            .ok()
            .and_then(|s| serde_json::to_string(&s).ok())
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be live and `prefs_json` must be valid NUL-terminated UTF-8 JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_update_preferences_json(
    handle: *mut KfrCoreStoreHandle,
    prefs_json: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(raw) = (unsafe { cstr_to_str(prefs_json) }) else {
            return -2;
        };
        let Ok(prefs) = serde_json::from_str::<KfrPreferences>(raw) else {
            return -3;
        };
        match store.inner.update_preferences(prefs) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `host_json` must be valid NUL-terminated UTF-8 JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_upsert_host_json(
    handle: *mut KfrCoreStoreHandle,
    host_json: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(raw) = (unsafe { cstr_to_str(host_json) }) else {
            return -2;
        };
        let Ok(host) = serde_json::from_str::<SavedDirectHost>(raw) else {
            return -3;
        };
        match store.inner.upsert_host(host) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `endpoint_or_id` must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_remove_host(
    handle: *mut KfrCoreStoreHandle,
    endpoint_or_id: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(ep) = (unsafe { cstr_to_str(endpoint_or_id) }) else {
            return -2;
        };
        match store.inner.remove_host(ep) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `ed25519_pub_hex` must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_store_revoke_paired_client(
    handle: *mut KfrCoreStoreHandle,
    ed25519_pub_hex: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(pub_hex) = (unsafe { cstr_to_str(ed25519_pub_hex) }) else {
            return -2;
        };
        match store.inner.revoke_paired_client(pub_hex) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// Starts the unified single-process, single-cert host (`:52888` auth/pairing + `:52889` media).
///
/// # Safety
/// All non-null string pointers must be valid NUL-terminated UTF-8 strings. `user_ctx` must remain
/// valid until `kfr_core_host_stop` returns. If `err_out` is non-null and start fails, caller must
/// free `*err_out` with `kfr_core_string_free`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn kfr_core_host_start(
    store: *mut KfrCoreStoreHandle,
    auth_bind_addr: *const c_char,
    media_bind_addr: *const c_char,
    display_name: *const c_char,
    platform_code: u8,
    temp_passcode: *const c_char,
    native_w: u32,
    native_h: u32,
    max_fps: u16,
    codecs_mask: u8,
    on_input: Option<KfrMediaInputCb>,
    on_session: Option<KfrMediaHostSessionCb>,
    user_ctx: *mut c_void,
    err_out: *mut *mut c_char,
) -> *mut KfrCoreHostHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store_ref) = (unsafe { store.as_ref() }) else {
            write_err_out(err_out, "null store handle".into());
            return null_mut();
        };
        let auth_s = unsafe { cstr_to_str(auth_bind_addr) }.unwrap_or("0.0.0.0:52888");
        let media_s = unsafe { cstr_to_str(media_bind_addr) }.unwrap_or("0.0.0.0:52889");
        let name_s = unsafe { cstr_to_str(display_name) }.unwrap_or("");
        let pass_s = unsafe { cstr_to_str(temp_passcode) }.unwrap_or("");

        let Ok(auth_addr) = auth_s.parse::<SocketAddr>() else {
            write_err_out(err_out, format!("invalid auth_bind_addr '{auth_s}'"));
            return null_mut();
        };
        let Ok(media_addr) = media_s.parse::<SocketAddr>() else {
            write_err_out(err_out, format!("invalid media_bind_addr '{media_s}'"));
            return null_mut();
        };

        match KfrCoreHostHandle::start(
            Arc::clone(&store_ref.inner),
            auth_addr,
            media_addr,
            name_s.to_owned(),
            decode_platform(platform_code),
            pass_s,
            native_w,
            native_h,
            max_fps,
            codecs_mask,
            on_input,
            on_session,
            SendCtx(user_ctx),
        ) {
            Ok(host) => Box::into_raw(Box::new(host)),
            Err(err) => {
                write_err_out(err_out, err.to_string());
                null_mut()
            }
        }
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `host` must be live. `temp_passcode` and `custom_passcode` may be NULL to keep unchanged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_set_assist_config(
    host: *mut KfrCoreHostHandle,
    allow_remote_assist: u8,
    allow_unattended_paired: u8,
    policy_code: u8,
    temp_passcode: *const c_char,
    custom_passcode: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        let temp = unsafe { cstr_to_str(temp_passcode) };
        let custom = unsafe { cstr_to_str(custom_passcode) };
        match h.set_assist_config(
            allow_remote_assist != 0,
            allow_unattended_paired != 0,
            AssistCodePolicy::from_code(policy_code),
            temp,
            custom,
        ) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live and `payload_ptr` must point to `payload_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_send_frame(
    host: *mut KfrCoreHostHandle,
    frame_id: u64,
    pts_us: u64,
    codec: u8,
    flags: u8,
    width: u16,
    height: u16,
    payload_ptr: *const u8,
    payload_len: u32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return -1;
        };
        if payload_ptr.is_null() || payload_len == 0 {
            return -6;
        }
        let bytes = unsafe { std::slice::from_raw_parts(payload_ptr, payload_len as usize) };
        h.send_frame(frame_id, pts_us, codec, flags, width, height, bytes)
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `host` must be live. Free returned string with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_status_json(host: *mut KfrCoreHostHandle) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = (unsafe { host.as_ref() }) else {
            return null_mut();
        };
        serde_json::to_string(&h.status())
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `host` must come from `kfr_core_host_start` and be stopped once with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_host_stop(host: *mut KfrCoreHostHandle) {
    if host.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let boxed = unsafe { Box::from_raw(host) };
        boxed.stop();
    }));
}

/// Performs unified `:52888` direct auth (zero-code Ed25519 unattended OR 6-digit pairing/assist).
/// Free returned JSON string with `kfr_core_string_free`.
///
/// # Safety
/// `store` must be live; non-null strings must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_direct_connect_json(
    store: *mut KfrCoreStoreHandle,
    endpoint_addr: *const c_char,
    passcode_or_null: *const c_char,
    pair_permanently: u8,
    client_display_name: *const c_char,
    client_platform_code: u8,
    timeout_ms: u32,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(store_ref) = (unsafe { store.as_ref() }) else {
            return to_owned_c_string(
                serde_json::to_string(&err_result("", "null store handle".into())).unwrap_or_default(),
            );
        };
        let ep = unsafe { cstr_to_str(endpoint_addr) }.unwrap_or("");
        let pass = unsafe { cstr_to_str(passcode_or_null) };
        let name = unsafe { cstr_to_str(client_display_name) }.unwrap_or("");
        let res = direct_connect(
            &store_ref.inner,
            ep,
            pass,
            pair_permanently != 0,
            name,
            decode_platform(client_platform_code),
            timeout_ms,
        );
        serde_json::to_string(&res)
            .map(to_owned_c_string)
            .unwrap_or(null_mut())
    }))
    .unwrap_or(null_mut())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::media_c_api::{kfr_media_client_connect, kfr_media_client_disconnect};

    fn tmp_store(label: &str) -> (PathBuf, Arc<KfrStateStore>) {
        let dir = std::env::temp_dir().join(format!(
            "kfr-unified-test-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Arc::new(KfrStateStore::open(Some(&dir)).unwrap());
        (dir, store)
    }

    #[test]
    fn pair_once_then_unattended_zero_code_reconnect_and_revoke() {
        let (host_dir, host_store) = tmp_store("host");
        let (client_dir, client_store) = tmp_store("client");

        // Enable 6-digit assist on host so initial pairing can succeed
        let mut prefs = host_store.snapshot().unwrap().preferences;
        prefs.allow_remote_assist = true;
        prefs.allow_unattended_paired = true;
        host_store.update_preferences(prefs).unwrap();

        let host = KfrCoreHostHandle::start(
            Arc::clone(&host_store),
            "127.0.0.1:0".parse().unwrap(),
            "127.0.0.1:0".parse().unwrap(),
            "Win-Arc-Host".into(),
            DevicePlatform::Windows,
            "246810",
            1920,
            1080,
            120,
            0x03,
            None,
            None,
            SendCtx(null_mut()),
        )
        .unwrap();

        let auth_ep = host.auth_addr().to_string();

        // 1. Before pairing, zero-code unattended attempt MUST be rejected
        let pre = direct_connect(
            &client_store,
            &auth_ep,
            None,
            false,
            "Mac-mini",
            DevicePlatform::Macos,
            4000,
        );
        assert!(pre.ok);
        assert!(!pre.accepted);
        assert!(pre.needs_passcode);
        assert_eq!(pre.reason.as_deref(), Some("unpaired_client"));

        // 2. First-time Direct Device pairing with 6-digit code (`pair_permanently = true`)
        let paired = direct_connect(
            &client_store,
            &auth_ep,
            Some("246810"),
            true,
            "Mac-mini",
            DevicePlatform::Macos,
            4000,
        );
        assert!(paired.ok);
        assert!(paired.accepted);
        assert!(paired.paired);
        assert!(paired.session_id.is_some());
        assert_eq!(paired.spki_sha256_hex, host_store.info().spki_sha256_hex);

        // 3. Turn OFF temporary Remote Assist on host — paired unattended device MUST STILL connect!
        host.set_assist_config(false, true, AssistCodePolicy::TempOnly, None, None)
            .unwrap();

        // 4. Zero-code unattended reconnect succeeds immediately with ZERO passcode!
        let unattended = direct_connect(
            &client_store,
            &auth_ep,
            None,
            false,
            "Mac-mini",
            DevicePlatform::Macos,
            4000,
        );
        assert!(unattended.ok);
        assert!(unattended.accepted);
        assert!(unattended.paired);
        let sid = unattended.session_id.clone().unwrap();

        // 5. Prove `:52889` media accepts the unattended session with the EXACT same SPKI & transfers an E2EE frame!
        struct ClientCtx {
            connected: AtomicBool,
            frames: AtomicUsize,
        }
        extern "C" fn on_frame(
            ctx: *mut c_void,
            _fid: u64,
            _pts: u64,
            _codec: u8,
            _flags: u8,
            _w: u16,
            _h: u16,
            _ptr: *const u8,
            len: u32,
        ) {
            if len > 0 {
                let c = unsafe { &*(ctx as *const ClientCtx) };
                c.frames.fetch_add(1, Ordering::SeqCst);
            }
        }
        extern "C" fn on_state(ctx: *mut c_void, state: u8, _detail: *const c_char) {
            if state == 2 {
                let c = unsafe { &*(ctx as *const ClientCtx) };
                c.connected.store(true, Ordering::SeqCst);
            }
        }
        let cctx = Box::new(ClientCtx {
            connected: AtomicBool::new(false),
            frames: AtomicUsize::new(0),
        });
        let ep_c = CString::new(unattended.media_endpoint.as_str()).unwrap();
        let pin_c = CString::new(unattended.spki_sha256_hex.as_str()).unwrap();
        let sid_c = CString::new(sid.as_str()).unwrap();
        let client_handle = unsafe {
            kfr_media_client_connect(
                ep_c.as_ptr(),
                pin_c.as_ptr(),
                sid_c.as_ptr(),
                1920,
                1080,
                60,
                12_000,
                0x03,
                1,
                Some(on_frame),
                Some(on_state),
                (&*cctx as *const ClientCtx) as *mut c_void,
            )
        };
        assert!(!client_handle.is_null());

        for _ in 0..50 {
            if cctx.connected.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(cctx.connected.load(Ordering::SeqCst));

        let payload = [0u8, 0, 0, 1, 0x67, 0x42, 0x00, 0x1F];
        assert_eq!(host.send_frame(1, 1000, 2, 1, 1920, 1080, &payload), 0);
        for _ in 0..50 {
            if cctx.frames.load(Ordering::SeqCst) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(cctx.frames.load(Ordering::SeqCst) >= 1);
        unsafe { kfr_media_client_disconnect(client_handle) };

        // 6. Revoke paired client -> immediate rejection on next zero-code attempt!
        let client_pub = client_store.info().ed25519_pub_hex;
        assert!(host_store.revoke_paired_client(&client_pub).unwrap());
        let revoked = direct_connect(
            &client_store,
            &auth_ep,
            None,
            false,
            "Mac-mini",
            DevicePlatform::Macos,
            4000,
        );
        assert!(revoked.ok);
        assert!(!revoked.accepted);
        assert!(revoked.needs_passcode);
        assert_eq!(revoked.reason.as_deref(), Some("unpaired_client"));

        host.stop();
        let _ = fs::remove_dir_all(&host_dir);
        let _ = fs::remove_dir_all(&client_dir);
    }

    #[test]
    fn remote_assist_ephemeral_code_does_not_persist_pairing() {
        let (host_dir, host_store) = tmp_store("assist-host");
        let (client_dir, client_store) = tmp_store("assist-client");

        let mut prefs = host_store.snapshot().unwrap().preferences;
        prefs.allow_remote_assist = true;
        host_store.update_preferences(prefs).unwrap();

        let host = KfrCoreHostHandle::start(
            Arc::clone(&host_store),
            "127.0.0.1:0".parse().unwrap(),
            "127.0.0.1:0".parse().unwrap(),
            "Host".into(),
            DevicePlatform::Windows,
            "135790",
            1280,
            720,
            60,
            0x03,
            None,
            None,
            SendCtx(null_mut()),
        )
        .unwrap();
        let auth_ep = host.auth_addr().to_string();

        // Remote Assist: pair_permanently = false
        let assist = direct_connect(
            &client_store,
            &auth_ep,
            Some("135790"),
            false,
            "Helper",
            DevicePlatform::Macos,
            4000,
        );
        assert!(assist.ok && assist.accepted && !assist.paired);
        assert!(host_store.snapshot().unwrap().paired_clients.is_empty());

        // Subsequent zero-code attempt MUST fail
        let retry = direct_connect(
            &client_store,
            &auth_ep,
            None,
            false,
            "Helper",
            DevicePlatform::Macos,
            4000,
        );
        assert!(retry.ok && !retry.accepted);
        assert_eq!(retry.reason.as_deref(), Some("unpaired_client"));

        host.stop();
        let _ = fs::remove_dir_all(&host_dir);
        let _ = fs::remove_dir_all(&client_dir);
    }
}
