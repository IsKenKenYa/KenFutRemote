//! Live cross-machine single-QUIC media C ABI (`ALPN b"kfr-media-v1"`) shared by macOS and Windows.
//!
//! Security & safety invariants:
//! - Client strictly enforces TLS 1.3 SPKI SHA-256 TOFU pinning BEFORE sending `MediaHello`.
//! - Host strictly requires `MediaHello.session_id` to match a 60s single-use token authorized
//!   by `:52888` bootstrap (`kfr_media_host_authorize_session`) — fail-closed otherwise.
//! - Inner-layer E2EE (X25519 + HKDF-SHA256 + ChaCha20-Poly1305 + 64-packet anti-replay + full-header AAD).
//! - Stop / disconnect closes QUIC, drains & joins the worker task before freeing the handle so
//!   callbacks never fire after `kfr_media_host_stop` / `kfr_media_client_disconnect` returns.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use bytes::Bytes;
use kfr_protocol::extensions::media::{
    DatagramPacket, FRAME_FLAG_ENCRYPTED, MAX_VIDEO_FRAME_BYTES, MEDIA_ALPN, MediaAccept,
    MediaHello, SessionControlMsg, VIDEO_FRAME_HEADER_LEN, VideoFrameHeader, negotiate_codec,
};
use kfr_protocol::stream::{ChromaFormat, VideoCodec};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Connection, Endpoint, TransportConfig, congestion::BbrConfig};
use ring::digest;
use rustls::client::{
    Resumption,
    danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject};
use rustls::server::ParsedCertificate;
use rustls::{CertificateError, DigitallySignedStruct, Error as TlsError, SignatureScheme};
use tokio::runtime::Runtime;
use tokio::sync::{Notify, mpsc};

use crate::e2ee::{E2eeKeyExchange, E2eeRole, parse_x25519_hex};
use crate::media_control::{
    ActiveMediaLink, AudioCallbackSlot, ControlCallbackSlot, read_control_stream_json,
};

const MAX_CONTROL_JSON_BYTES: usize = 16 * 1024;
const DATAGRAM_RECV_BUFFER_BYTES: usize = 256 * 1024;
const DATAGRAM_SEND_BUFFER_BYTES: usize = 256 * 1024;
const E2EE_DATAGRAM_AAD: &[u8] = b"kfr-media-dgram-v1";
const SESSION_TOKEN_TTL: Duration = Duration::from_secs(60);
const MAX_AUTHORIZED_SESSIONS: usize = 32;
const HOST_FRAME_QUEUE_CAPACITY: usize = 8;
const STREAM_RECV_WINDOW_BYTES: u32 = 16 * 1024 * 1024;
const CONN_RECV_WINDOW_BYTES: u32 = 32 * 1024 * 1024;
const CONN_SEND_WINDOW_BYTES: u64 = 32 * 1024 * 1024;

pub type KfrMediaInputCb =
    extern "C" fn(ctx: *mut c_void, packet_type: u8, a: i32, b: i32, c: i32, d: i32);
pub type KfrMediaHostSessionCb = extern "C" fn(
    ctx: *mut c_void,
    state: u8,
    codec: u8,
    width: u32,
    height: u32,
    fps: u16,
    bitrate_kbps: u32,
);
pub type KfrMediaFrameCb = extern "C" fn(
    ctx: *mut c_void,
    frame_id: u64,
    pts_us: u64,
    codec: u8,
    flags: u8,
    width: u16,
    height: u16,
    payload: *const u8,
    payload_len: u32,
);
pub type KfrMediaClientStateCb =
    extern "C" fn(ctx: *mut c_void, state: u8, detail_utf8: *const c_char);

#[derive(Clone, Copy)]
pub(crate) struct SendCtx(pub(crate) *mut c_void);
// SAFETY: Caller keeps `user_ctx` valid until stop/disconnect returns and handles thread safety.
unsafe impl Send for SendCtx {}
unsafe impl Sync for SendCtx {}

pub(crate) fn media_runtime() -> Result<&'static Runtime> {
    static RT: OnceLock<Result<Runtime, String>> = OnceLock::new();
    match RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("kfr-media-quic")
            .build()
            .map_err(|e| e.to_string())
    }) {
        Ok(rt) => Ok(rt),
        Err(msg) => Err(anyhow!("failed to start kfr-media runtime: {msg}")),
    }
}

unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

pub(crate) fn codec_from_code(code: u8) -> Option<VideoCodec> {
    match code {
        1 => Some(VideoCodec::H264),
        2 => Some(VideoCodec::Hevc),
        3 => Some(VideoCodec::Av1),
        _ => None,
    }
}

fn codec_to_code(codec: VideoCodec) -> u8 {
    match codec {
        VideoCodec::H264 => 1,
        VideoCodec::Hevc => 2,
        VideoCodec::Av1 => 3,
    }
}

pub(crate) fn codecs_from_mask(mask: u8) -> Vec<VideoCodec> {
    let mut out = Vec::new();
    // Respect Q11 preference order: HEVC -> AV1 -> H.264
    if (mask & 0x02) != 0 {
        out.push(VideoCodec::Hevc);
    }
    if (mask & 0x04) != 0 {
        out.push(VideoCodec::Av1);
    }
    if (mask & 0x01) != 0 {
        out.push(VideoCodec::H264);
    }
    if out.is_empty() {
        out.push(VideoCodec::Hevc);
        out.push(VideoCodec::H264);
    }
    out
}

pub(crate) fn media_transport_config() -> Arc<TransportConfig> {
    let mut cfg = TransportConfig::default();
    cfg.congestion_controller_factory(Arc::new(BbrConfig::default()));
    cfg.datagram_receive_buffer_size(Some(DATAGRAM_RECV_BUFFER_BYTES));
    cfg.datagram_send_buffer_size(DATAGRAM_SEND_BUFFER_BYTES);
    cfg.stream_receive_window(STREAM_RECV_WINDOW_BYTES.into());
    cfg.receive_window(CONN_RECV_WINDOW_BYTES.into());
    cfg.send_window(CONN_SEND_WINDOW_BYTES);
    cfg.max_concurrent_bidi_streams(32u8.into());
    cfg.max_concurrent_uni_streams(256u32.into());
    cfg.keep_alive_interval(Some(Duration::from_secs(5)));
    cfg.max_idle_timeout(Some(Duration::from_secs(20).try_into().expect("valid idle timeout")));
    Arc::new(cfg)
}

fn spki_sha256(cert: &CertificateDer<'_>) -> Result<[u8; 32], TlsError> {
    let parsed = ParsedCertificate::try_from(cert)?;
    let spki = parsed.subject_public_key_info();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, spki.as_ref()).as_ref());
    Ok(out)
}

fn parse_spki_hex(hex: &str) -> Result<[u8; 32]> {
    let trimmed = hex.trim();
    ensure!(trimmed.len() == 64, "SPKI SHA-256 pin must be 64 hex chars");
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(trimmed.as_bytes().chunks_exact(2)) {
        let hi = char::from(pair[0])
            .to_digit(16)
            .context("invalid hex in SPKI pin")?;
        let lo = char::from(pair[1])
            .to_digit(16)
            .context("invalid hex in SPKI pin")?;
        *slot = ((hi << 4) | lo) as u8;
    }
    Ok(out)
}

#[derive(Debug)]
struct PinnedSpkiVerifier {
    expected_ip: std::net::IpAddr,
    expected_pin: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedSpkiVerifier {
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
        let actual = spki_sha256(end_entity)?;
        if actual != self.expected_pin {
            return Err(TlsError::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("kfr-media-v1 requires TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn frame_header_aad(header: &VideoFrameHeader) -> [u8; VIDEO_FRAME_HEADER_LEN] {
    let mut normalized = *header;
    normalized.payload_len = 0;
    normalized.encode()
}

pub(crate) struct OutgoingFrame {
    pub(crate) header: VideoFrameHeader,
    pub(crate) payload: Vec<u8>,
}

// MARK: - Host Handle & Async Loop

pub struct KfrMediaHostHandle {
    #[cfg_attr(not(test), allow(dead_code))]
    local_addr: SocketAddr,
    authorized: Arc<Mutex<HashMap<String, Instant>>>,
    active_sender: Arc<Mutex<Option<mpsc::Sender<OutgoingFrame>>>>,
    shutdown: Arc<Notify>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl KfrMediaHostHandle {
    fn start(
        bind_addr: SocketAddr,
        cert_path: &Path,
        key_path: &Path,
        native_w: u32,
        native_h: u32,
        max_fps: u16,
        codecs_mask: u8,
        on_input: Option<KfrMediaInputCb>,
        on_session: Option<KfrMediaHostSessionCb>,
        user_ctx: SendCtx,
    ) -> Result<Self> {
        let chain = CertificateDer::pem_file_iter(cert_path)
            .context("opening media host cert chain")?
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("reading media host cert chain")?;
        let key = PrivateKeyDer::from_pem_file(key_path).context("reading media host key")?;

        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
        tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
        tls.send_tls13_tickets = 0;

        let mut quic_cfg = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        quic_cfg.transport_config(media_transport_config());

        let rt = media_runtime()?;
        let _guard = rt.enter();
        let endpoint = Endpoint::server(quic_cfg, bind_addr)
            .with_context(|| format!("binding kfr-media-v1 host at {bind_addr}"))?;
        let local_addr = endpoint.local_addr()?;

        let authorized = Arc::new(Mutex::new(HashMap::<String, Instant>::new()));
        let active_sender = Arc::new(Mutex::new(None::<mpsc::Sender<OutgoingFrame>>));
        let shutdown = Arc::new(Notify::new());

        let auth_clone = Arc::clone(&authorized);
        let sender_clone = Arc::clone(&active_sender);
        let shut_clone = Arc::clone(&shutdown);
        let supported_codecs = codecs_from_mask(codecs_mask);

        let worker = rt.spawn(async move {
            loop {
                tokio::select! {
                    _ = shut_clone.notified() => break,
                    incoming = endpoint.accept() => {
                        let Some(incoming) = incoming else { break };
                        let Ok(conn) = incoming.await else { continue };
                        run_host_connection(
                            conn,
                            &auth_clone,
                            &sender_clone,
                            None,
                            None,
                            &shut_clone,
                            &supported_codecs,
                            native_w,
                            native_h,
                            max_fps,
                            on_input,
                            on_session,
                            user_ctx,
                        ).await;
                    }
                }
            }
            if let Ok(mut guard) = sender_clone.lock() {
                *guard = None;
            }
            endpoint.close(0u8.into(), b"media host stopping");
            endpoint.wait_idle().await;
        });

        Ok(Self {
            local_addr,
            authorized,
            active_sender,
            shutdown,
            worker: Mutex::new(Some(worker)),
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_host_connection(
    conn: Connection,
    authorized: &Arc<Mutex<HashMap<String, Instant>>>,
    active_sender: &Arc<Mutex<Option<mpsc::Sender<OutgoingFrame>>>>,
    active_link: Option<&ActiveMediaLink>,
    control_cb: Option<&ControlCallbackSlot>,
    shutdown: &Arc<Notify>,
    host_codecs: &[VideoCodec],
    native_w: u32,
    native_h: u32,
    max_fps: u16,
    on_input: Option<KfrMediaInputCb>,
    on_session: Option<KfrMediaHostSessionCb>,
    user_ctx: SendCtx,
) {
    let Ok((mut send, mut recv)) = tokio::time::timeout(Duration::from_secs(5), conn.accept_bi())
        .await
        .ok()
        .and_then(|r| r.ok())
        .ok_or(())
    else {
        conn.close(1u8.into(), b"missing control bi-stream");
        return;
    };

    let Ok(raw) = recv.read_to_end(MAX_CONTROL_JSON_BYTES).await else {
        return;
    };
    let Ok(hello) = serde_json::from_slice::<MediaHello>(&raw) else {
        return;
    };

    // Fail-closed authorization check: consume single-use token issued by `:52888` bootstrap.
    let now = Instant::now();
    let is_authorized = authorized
        .lock()
        .map(|mut map| {
            map.retain(|_, exp| *exp > now);
            map.remove(&hello.session_id).is_some()
        })
        .unwrap_or(false);

    if !is_authorized {
        let reject = MediaAccept {
            accepted: false,
            codec: VideoCodec::H264,
            chroma: ChromaFormat::Yuv420,
            hdr10: false,
            width: native_w,
            height: native_h,
            target_fps: 60,
            static_fps: 5,
            bitrate_kbps: hello.bitrate_kbps,
            audio_enabled: false,
            e2ee_x25519_pub_hex: None,
            reason: Some("unauthorized_session".into()),
        };
        if let Ok(bytes) = serde_json::to_vec(&reject) {
            let _ = send.write_all(&bytes).await;
            let _ = send.finish();
        }
        conn.close(2u8.into(), b"unauthorized session");
        return;
    }

    let Some(codec) = negotiate_codec(&hello.supported_codecs, host_codecs) else {
        let reject = MediaAccept {
            accepted: false,
            codec: VideoCodec::H264,
            chroma: ChromaFormat::Yuv420,
            hdr10: false,
            width: native_w,
            height: native_h,
            target_fps: 60,
            static_fps: 5,
            bitrate_kbps: hello.bitrate_kbps,
            audio_enabled: false,
            e2ee_x25519_pub_hex: None,
            reason: Some("no_common_codec".into()),
        };
        if let Ok(bytes) = serde_json::to_vec(&reject) {
            let _ = send.write_all(&bytes).await;
            let _ = send.finish();
        }
        return;
    };

    let (e2ee_pub_hex, e2ee_cipher) = match &hello.e2ee_x25519_pub_hex {
        Some(client_hex) => {
            let Ok(client_pub) = parse_x25519_hex(client_hex) else {
                return;
            };
            let Ok(host_kx) = E2eeKeyExchange::generate() else {
                return;
            };
            let pub_hex = host_kx.public_key_hex();
            let Ok(cipher) = host_kx.complete(E2eeRole::Host, &client_pub, &hello.session_id) else {
                return;
            };
            (Some(pub_hex), Some(Arc::new(cipher)))
        }
        None => (None, None),
    };

    let max_w = native_w.max(640);
    let max_h = native_h.max(360);
    let neg_w = if hello.preferred_width == 0 {
        max_w
    } else {
        hello.preferred_width.min(max_w).max(640)
    };
    let neg_h = if hello.preferred_height == 0 {
        max_h
    } else {
        hello.preferred_height.min(max_h).max(360)
    };
    let accept = MediaAccept {
        accepted: true,
        codec,
        chroma: ChromaFormat::Yuv420,
        hdr10: false,
        width: neg_w,
        height: neg_h,
        target_fps: hello.preferred_fps.clamp(30, max_fps.max(30)),
        static_fps: hello.static_fps.clamp(1, 15),
        bitrate_kbps: hello.bitrate_kbps.clamp(1_000, 500_000),
        audio_enabled: hello.audio_opus_48k_stereo,
        e2ee_x25519_pub_hex: e2ee_pub_hex,
        reason: None,
    };
    if let Ok(bytes) = serde_json::to_vec(&accept) {
        if send.write_all(&bytes).await.is_err() || send.finish().is_err() {
            return;
        }
    }

    let (tx, mut rx) = mpsc::channel::<OutgoingFrame>(HOST_FRAME_QUEUE_CAPACITY);
    if let Ok(mut guard) = active_sender.lock() {
        *guard = Some(tx);
    }
    if let Some(link) = active_link
        && let Ok(mut guard) = link.lock()
    {
        *guard = Some((conn.clone(), e2ee_cipher.clone()));
    }

    if let Some(cb) = on_session {
        cb(
            user_ctx.0,
            1, // client_connected
            codec_to_code(accept.codec),
            accept.width,
            accept.height,
            accept.target_fps,
            accept.bitrate_kbps,
        );
    }

    // Run incoming mouse/keyboard DATAGRAM dispatch concurrently so writing large IDR video
    // keyframes never stalls interactive input delivery.
    let dgram_conn = conn.clone();
    let dgram_cipher = e2ee_cipher.clone();
    let dgram_shutdown = Arc::clone(&shutdown);
    let input_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = dgram_shutdown.notified() => break,
                _ = dgram_conn.closed() => break,
                dgram = dgram_conn.read_datagram() => {
                    let Ok(raw_dgram) = dgram else { break };
                    let plain = if let Some(cipher) = dgram_cipher.as_deref() {
                        match cipher.open(E2EE_DATAGRAM_AAD, &raw_dgram) {
                            Ok(pt) => pt,
                            Err(_) => continue,
                        }
                    } else {
                        raw_dgram.to_vec()
                    };
                    if let Some(pkt) = DatagramPacket::decode(&plain) {
                        dispatch_input_cb(on_input, user_ctx, pkt);
                    }
                }
            }
        }
    });

    // Concurrent control bi-stream reader (clipboard, PLI keyframe requests, live quality/display switch).
    let ctrl_conn = conn.clone();
    let ctrl_cipher = e2ee_cipher.clone();
    let ctrl_shutdown = Arc::clone(shutdown);
    let ctrl_slot = control_cb.cloned();
    let ctrl_ctx = user_ctx;
    let ctrl_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = ctrl_shutdown.notified() => break,
                _ = ctrl_conn.closed() => break,
                incoming_bi = ctrl_conn.accept_bi() => {
                    let Ok((_send, recv)) = incoming_bi else { break };
                    if let Some((text, parsed)) = read_control_stream_json(recv, ctrl_cipher.as_deref()).await {
                        if matches!(parsed, SessionControlMsg::RequestKeyframe { .. })
                            && let Some(cb) = on_session
                        {
                            let raw_ctx = ctrl_ctx;
                            cb(raw_ctx.0, 3, 0, 0, 0, 0, 0); // force IDR immediately
                        }
                        if let Some(slot) = ctrl_slot.as_ref() {
                            slot.notify_json(&text);
                        }
                    }
                }
            }
        }
    });

    loop {
        tokio::select! {
            _ = shutdown.notified() => {
                conn.close(0u8.into(), b"host shutting down");
                break;
            }
            _ = conn.closed() => break,
            maybe_frame = rx.recv() => {
                let Some(mut frame) = maybe_frame else { break };
                let wire = if let Some(cipher) = e2ee_cipher.as_deref() {
                    frame.header.flags |= FRAME_FLAG_ENCRYPTED;
                    let aad = frame_header_aad(&frame.header);
                    match cipher.seal(&aad, &frame.payload) {
                        Ok(ct) => ct,
                        Err(_) => continue,
                    }
                } else {
                    frame.header.flags &= !FRAME_FLAG_ENCRYPTED;
                    frame.payload
                };
                if wire.len() > MAX_VIDEO_FRAME_BYTES {
                    continue;
                }
                frame.header.payload_len = wire.len() as u32;
                if let Ok(mut uni) = conn.open_uni().await {
                    let hdr = frame.header.encode();
                    if uni.write_all(&hdr).await.is_ok() && uni.write_all(&wire).await.is_ok() {
                        let _ = uni.finish();
                    }
                }
            }
        }
    }

    input_task.abort();
    ctrl_task.abort();
    let _ = input_task.await;
    let _ = ctrl_task.await;

    if let Some(link) = active_link
        && let Ok(mut guard) = link.lock()
    {
        *guard = None;
    }
    if let Ok(mut guard) = active_sender.lock() {
        *guard = None;
    }
    if let Some(cb) = on_session {
        cb(user_ctx.0, 2, 0, 0, 0, 0, 0); // client_disconnected
    }
}

fn dispatch_input_cb(cb: Option<KfrMediaInputCb>, ctx: SendCtx, pkt: DatagramPacket) {
    let Some(cb) = cb else { return };
    match pkt {
        DatagramPacket::MouseAbs { x_norm, y_norm } => {
            cb(ctx.0, 0x01, i32::from(x_norm), i32::from(y_norm), 0, 0)
        }
        DatagramPacket::MouseRel { dx, dy } => cb(ctx.0, 0x02, i32::from(dx), i32::from(dy), 0, 0),
        DatagramPacket::MouseButton { button, pressed } => {
            cb(ctx.0, 0x03, i32::from(button), i32::from(pressed), 0, 0)
        }
        DatagramPacket::MouseWheel { dx, dy } => {
            cb(ctx.0, 0x04, i32::from(dx), i32::from(dy), 0, 0)
        }
        DatagramPacket::KeyEvent {
            scancode,
            pressed,
            modifiers,
        } => cb(
            ctx.0,
            0x05,
            i32::from(scancode),
            i32::from(pressed),
            i32::from(modifiers),
            0,
        ),
        _ => {}
    }
}

// MARK: - Client Handle & Async Loop

pub struct KfrMediaClientHandle {
    pub(crate) conn: ActiveMediaLink,
    pub(crate) control_cb: ControlCallbackSlot,
    pub(crate) audio_cb: AudioCallbackSlot,
    shutdown: Arc<Notify>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

fn notify_client_state(cb: Option<KfrMediaClientStateCb>, ctx: SendCtx, state: u8, detail: &str) {
    if let Some(cb) = cb
        && let Ok(cstr) = CString::new(detail)
    {
        cb(ctx.0, state, cstr.as_ptr());
    }
}

impl KfrMediaClientHandle {
    #[allow(clippy::too_many_arguments)]
    fn connect(
        endpoint_addr: SocketAddr,
        spki_pin: [u8; 32],
        session_id: String,
        pref_w: u32,
        pref_h: u32,
        pref_fps: u16,
        bitrate_kbps: u32,
        codecs_mask: u8,
        enable_e2ee: bool,
        on_frame: Option<KfrMediaFrameCb>,
        on_state: Option<KfrMediaClientStateCb>,
        user_ctx: SendCtx,
    ) -> Result<Self> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = Arc::new(PinnedSpkiVerifier {
            expected_ip: endpoint_addr.ip(),
            expected_pin: spki_pin,
            provider: Arc::clone(&provider),
        });
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        tls.resumption = Resumption::disabled();
        tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];

        let mut quic_cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        quic_cfg.transport_config(media_transport_config());

        let rt = media_runtime()?;
        let _guard = rt.enter();
        let local_addr = match endpoint_addr {
            SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
        };
        let mut endpoint = Endpoint::client(local_addr)?;
        endpoint.set_default_client_config(quic_cfg);

        let conn_slot = Arc::new(Mutex::new(None));
        let control_cb = ControlCallbackSlot::default();
        let audio_cb = AudioCallbackSlot::default();
        let shutdown = Arc::new(Notify::new());
        let conn_clone = Arc::clone(&conn_slot);
        let ctrl_clone = control_cb.clone();
        let audio_clone = audio_cb.clone();
        let shut_clone = Arc::clone(&shutdown);
        let supported_codecs = codecs_from_mask(codecs_mask);

        let worker = rt.spawn(async move {
            notify_client_state(on_state, user_ctx, 1, "正在建立 QUIC/TLS 1.3 媒体加密连接…");

            let server_name = endpoint_addr.ip().to_string();
            let connecting = match endpoint.connect(endpoint_addr, &server_name) {
                Ok(c) => c,
                Err(err) => {
                    notify_client_state(on_state, user_ctx, 4, &format!("QUIC 拨号失败：{err}"));
                    return;
                }
            };
            let connection = match tokio::time::timeout(Duration::from_secs(5), connecting).await {
                Ok(Ok(c)) => c,
                Ok(Err(err)) => {
                    notify_client_state(
                        on_state,
                        user_ctx,
                        4,
                        &format!("远端媒体端口 (:52888) TLS/SPKI 握手失败：{err}"),
                    );
                    return;
                }
                Err(_) => {
                    notify_client_state(
                        on_state,
                        user_ctx,
                        4,
                        "连接远端媒体端口 (:52888) 超时，请确认对端已启动 KFR 主机并放行 UDP 52888。",
                    );
                    return;
                }
            };

            let (client_kx, pub_hex) = if enable_e2ee {
                match E2eeKeyExchange::generate() {
                    Ok(kx) => {
                        let h = kx.public_key_hex();
                        (Some(kx), Some(h))
                    }
                    Err(err) => {
                        notify_client_state(on_state, user_ctx, 4, &format!("E2EE 初始化失败：{err}"));
                        return;
                    }
                }
            } else {
                (None, None)
            };

            let hello = MediaHello {
                session_id: session_id.clone(),
                supported_codecs,
                allow_chroma_444: false,
                allow_hdr10: false,
                preferred_width: pref_w,
                preferred_height: pref_h,
                preferred_fps: pref_fps,
                static_fps: 5,
                bitrate_kbps,
                audio_opus_48k_stereo: true,
                e2ee_x25519_pub_hex: pub_hex,
            };

            let accept: MediaAccept = match async {
                let (mut send, mut recv) = connection.open_bi().await?;
                send.write_all(&serde_json::to_vec(&hello)?).await?;
                send.finish()?;
                let raw = recv.read_to_end(MAX_CONTROL_JSON_BYTES).await?;
                Ok::<_, anyhow::Error>(serde_json::from_slice::<MediaAccept>(&raw)?)
            }
            .await
            {
                Ok(a) => a,
                Err(err) => {
                    notify_client_state(on_state, user_ctx, 4, &format!("媒体协商失败：{err}"));
                    connection.close(1u8.into(), b"handshake failed");
                    return;
                }
            };

            if !accept.accepted {
                let reason = accept.reason.as_deref().unwrap_or("host rejected");
                notify_client_state(on_state, user_ctx, 4, &format!("被控端拒绝媒体连接：{reason}"));
                connection.close(2u8.into(), b"rejected");
                return;
            }

            let e2ee = match (client_kx, &accept.e2ee_x25519_pub_hex) {
                (Some(kx), Some(host_hex)) => {
                    match parse_x25519_hex(host_hex)
                        .and_then(|pub_key| kx.complete(E2eeRole::Client, &pub_key, &session_id))
                    {
                        Ok(c) => Some(Arc::new(c)),
                        Err(err) => {
                            notify_client_state(on_state, user_ctx, 4, &format!("E2EE 协商失败：{err}"));
                            return;
                        }
                    }
                }
                (Some(_), None) => {
                    notify_client_state(on_state, user_ctx, 4, "被控端未返回 E2EE 公钥，已中止连接");
                    return;
                }
                _ => None,
            };

            if let Ok(mut guard) = conn_clone.lock() {
                *guard = Some((connection.clone(), e2ee.clone()));
            }
            notify_client_state(
                on_state,
                user_ctx,
                2,
                &format!(
                    "已建立 kfr-media-v1 加密串流 ({:?} {}x{} @ {} FPS)",
                    accept.codec, accept.width, accept.height, accept.target_fps
                ),
            );

            // Concurrent client control bi-stream & audio DATAGRAM receivers (zero video HOL blocking).
            let c_bi_conn = connection.clone();
            let c_bi_e2ee = e2ee.clone();
            let c_bi_shut = Arc::clone(&shut_clone);
            let c_bi_cb = ctrl_clone.clone();
            let client_ctrl_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = c_bi_shut.notified() => break,
                        _ = c_bi_conn.closed() => break,
                        incoming_bi = c_bi_conn.accept_bi() => {
                            let Ok((_send, recv)) = incoming_bi else { break };
                            if let Some((text, _parsed)) = read_control_stream_json(recv, c_bi_e2ee.as_deref()).await {
                                c_bi_cb.notify_json(&text);
                            }
                        }
                    }
                }
            });

            let c_dg_conn = connection.clone();
            let c_dg_e2ee = e2ee.clone();
            let c_dg_shut = Arc::clone(&shut_clone);
            let c_dg_audio = audio_clone.clone();
            let client_audio_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = c_dg_shut.notified() => break,
                        _ = c_dg_conn.closed() => break,
                        dgram = c_dg_conn.read_datagram() => {
                            let Ok(raw_dgram) = dgram else { break };
                            let plain = if let Some(cipher) = c_dg_e2ee.as_deref() {
                                match cipher.open(E2EE_DATAGRAM_AAD, &raw_dgram) {
                                    Ok(pt) => pt,
                                    Err(_) => continue,
                                }
                            } else {
                                raw_dgram.to_vec()
                            };
                            if let Some(DatagramPacket::OpusAudioFrame { seq, timestamp_us, payload }) =
                                DatagramPacket::decode(&plain)
                            {
                                c_dg_audio.dispatch_encoded_audio(seq, timestamp_us, &payload);
                            }
                        }
                    }
                }
            });

            loop {
                tokio::select! {
                    _ = shut_clone.notified() => {
                        connection.close(0u8.into(), b"client disconnect");
                        break;
                    }
                    _ = connection.closed() => break,
                    incoming_uni = connection.accept_uni() => {
                        let Ok(mut uni) = incoming_uni else { break };
                        let mut hdr_buf = [0u8; VIDEO_FRAME_HEADER_LEN];
                        if uni.read_exact(&mut hdr_buf).await.is_err() {
                            continue;
                        }
                        let Some(header) = VideoFrameHeader::decode(&hdr_buf) else {
                            continue;
                        };
                        let mut wire = vec![0u8; header.payload_len as usize];
                        if uni.read_exact(&mut wire).await.is_err() {
                            continue;
                        }
                        let payload = match e2ee.as_deref() {
                            Some(cipher) => {
                                if (header.flags & FRAME_FLAG_ENCRYPTED) == 0 {
                                    continue;
                                }
                                let aad = frame_header_aad(&header);
                                match cipher.open(&aad, &wire) {
                                    Ok(pt) => pt,
                                    Err(_) => continue,
                                }
                            }
                            None => {
                                if (header.flags & FRAME_FLAG_ENCRYPTED) != 0 {
                                    continue;
                                }
                                wire
                            }
                        };
                        if let Some(cb) = on_frame {
                            cb(
                                user_ctx.0,
                                header.frame_id,
                                header.pts_us,
                                codec_to_code(header.codec),
                                header.flags,
                                header.width,
                                header.height,
                                payload.as_ptr(),
                                payload.len() as u32,
                            );
                        }
                    }
                }
            }

            client_ctrl_task.abort();
            client_audio_task.abort();
            let _ = client_ctrl_task.await;
            let _ = client_audio_task.await;

            if let Ok(mut guard) = conn_clone.lock() {
                *guard = None;
            }
            endpoint.wait_idle().await;
            notify_client_state(on_state, user_ctx, 3, "远控媒体会话已断开");
        });

        Ok(Self {
            conn: conn_slot,
            control_cb,
            audio_cb,
            shutdown,
            worker: Mutex::new(Some(worker)),
        })
    }
}

// MARK: - Exported C ABI Symbols

/// # Safety
/// String pointers must be valid NUL-terminated UTF-8 strings for the duration of this call.
/// `user_ctx` must remain valid until `kfr_media_host_stop` returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_host_start(
    bind_addr: *const c_char,
    cert_pem_path: *const c_char,
    key_pem_path: *const c_char,
    native_w: u32,
    native_h: u32,
    max_fps: u16,
    codecs_mask: u8,
    on_input: Option<KfrMediaInputCb>,
    on_session: Option<KfrMediaHostSessionCb>,
    user_ctx: *mut c_void,
) -> *mut KfrMediaHostHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(bind_s), Some(cert_s), Some(key_s)) = (
            unsafe { cstr_to_str(bind_addr) },
            unsafe { cstr_to_str(cert_pem_path) },
            unsafe { cstr_to_str(key_pem_path) },
        ) else {
            return null_mut();
        };
        let Ok(addr) = bind_s.parse::<SocketAddr>() else {
            return null_mut();
        };
        match KfrMediaHostHandle::start(
            addr,
            Path::new(cert_s),
            Path::new(key_s),
            native_w,
            native_h,
            max_fps,
            codecs_mask,
            on_input,
            on_session,
            SendCtx(user_ctx),
        ) {
            Ok(host) => Box::into_raw(Box::new(host)),
            Err(_) => null_mut(),
        }
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be a live handle returned by `kfr_media_host_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_host_authorize_session(
    handle: *mut KfrMediaHostHandle,
    session_id: *const c_char,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(host) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(sid) = (unsafe { cstr_to_str(session_id) }) else {
            return -2;
        };
        if sid.is_empty() || sid.len() > 128 {
            return -2;
        }
        let Ok(mut map) = host.authorized.lock() else {
            return -3;
        };
        let now = Instant::now();
        map.retain(|_, exp| *exp > now);
        if map.len() >= MAX_AUTHORIZED_SESSIONS
            && let Some(oldest_key) = map.iter().min_by_key(|(_, exp)| *exp).map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
        map.insert(sid.to_owned(), now + SESSION_TOKEN_TTL);
        0
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must be live and `payload_ptr` must point to `payload_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_host_send_frame(
    handle: *mut KfrMediaHostHandle,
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
        let Some(host) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(codec_enum) = codec_from_code(codec) else {
            return -5;
        };
        if payload_ptr.is_null() || payload_len == 0 || (payload_len as usize) > MAX_VIDEO_FRAME_BYTES {
            return -6;
        }
        let sender = host.active_sender.lock().ok().and_then(|g| g.clone());
        let Some(tx) = sender else {
            return -4; // no active remote client
        };
        let payload = unsafe { std::slice::from_raw_parts(payload_ptr, payload_len as usize) }.to_vec();
        let frame = OutgoingFrame {
            header: VideoFrameHeader {
                frame_id,
                pts_us,
                codec: codec_enum,
                flags,
                width,
                height,
                payload_len,
            },
            payload,
        };
        match tx.try_send(frame) {
            Ok(()) => 0,
            Err(mpsc::error::TrySendError::Full(_)) => 1, // non-blocking drop on congestion
            Err(mpsc::error::TrySendError::Closed(_)) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must come from `kfr_media_host_start` and be stopped once with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_host_stop(handle: *mut KfrMediaHostHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let host = unsafe { Box::from_raw(handle) };
        host.shutdown.notify_waiters();
        if let Ok(mut guard) = host.worker.lock()
            && let Some(join) = guard.take()
            && let Ok(rt) = media_runtime()
        {
            let _ = rt.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(2), join).await;
            });
        }
    }));
}

/// # Safety
/// All string pointers must be valid NUL-terminated UTF-8 strings. `user_ctx` must remain valid
/// until `kfr_media_client_disconnect` returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_client_connect(
    endpoint_addr: *const c_char,
    spki_pin_hex: *const c_char,
    session_id: *const c_char,
    pref_w: u32,
    pref_h: u32,
    pref_fps: u16,
    bitrate_kbps: u32,
    codecs_mask: u8,
    enable_e2ee: u8,
    on_frame: Option<KfrMediaFrameCb>,
    on_state: Option<KfrMediaClientStateCb>,
    user_ctx: *mut c_void,
) -> *mut KfrMediaClientHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(ep_s), Some(pin_s), Some(sid_s)) = (
            unsafe { cstr_to_str(endpoint_addr) },
            unsafe { cstr_to_str(spki_pin_hex) },
            unsafe { cstr_to_str(session_id) },
        ) else {
            return null_mut();
        };
        let Ok(addr) = ep_s.parse::<SocketAddr>() else {
            return null_mut();
        };
        let Ok(pin) = parse_spki_hex(pin_s) else {
            return null_mut();
        };
        if sid_s.is_empty() || sid_s.len() > 128 {
            return null_mut();
        }
        match KfrMediaClientHandle::connect(
            addr,
            pin,
            sid_s.to_owned(),
            pref_w,
            pref_h,
            pref_fps,
            bitrate_kbps,
            codecs_mask,
            enable_e2ee != 0,
            on_frame,
            on_state,
            SendCtx(user_ctx),
        ) {
            Ok(client) => Box::into_raw(Box::new(client)),
            Err(_) => null_mut(),
        }
    }))
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be a live handle returned by `kfr_media_client_connect`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_client_send_input(
    handle: *mut KfrMediaClientHandle,
    packet_type: u8,
    a: i32,
    b: i32,
    c: i32,
    _d: i32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let pkt = match packet_type {
            0x01 => DatagramPacket::MouseAbs {
                x_norm: a.clamp(0, 65535) as u16,
                y_norm: b.clamp(0, 65535) as u16,
            },
            0x02 => DatagramPacket::MouseRel {
                dx: a.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                dy: b.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            },
            0x03 => DatagramPacket::MouseButton {
                button: (a & 0xFF) as u8,
                pressed: b != 0,
            },
            0x04 => DatagramPacket::MouseWheel {
                dx: a.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                dy: b.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            },
            0x05 => DatagramPacket::KeyEvent {
                scancode: (a & 0xFFFF) as u16,
                pressed: b != 0,
                modifiers: (c & 0xFF) as u8,
            },
            _ => return -5,
        };
        let active = client.conn.lock().ok().and_then(|g| g.clone());
        let Some((conn, e2ee)) = active else {
            return -4;
        };
        let encoded = pkt.encode();
        let wire = if let Some(cipher) = e2ee.as_deref() {
            match cipher.seal(E2EE_DATAGRAM_AAD, &encoded) {
                Ok(ct) => ct,
                Err(_) => return -7,
            }
        } else {
            encoded
        };
        match conn.send_datagram(Bytes::from(wire)) {
            Ok(()) => 0,
            Err(_) => -8,
        }
    }))
    .unwrap_or(-99)
}

/// # Safety
/// `handle` must come from `kfr_media_client_connect` and be disconnected once with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_media_client_disconnect(handle: *mut KfrMediaClientHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let client = unsafe { Box::from_raw(handle) };
        client.shutdown.notify_waiters();
        if let Ok(mut guard) = client.worker.lock()
            && let Some(join) = guard.take()
            && let Ok(rt) = media_runtime()
        {
            let _ = rt.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(2), join).await;
            });
        }
    }));
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    fn test_cert_paths() -> (PathBuf, PathBuf, String) {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let cert = manifest.join("../kfr-server/tests/fixtures/localhost-test-cert.pem");
        let key = manifest.join("../kfr-server/tests/fixtures/localhost-test-key.pem");
        let chain = CertificateDer::pem_file_iter(&cert)
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        let fp = spki_sha256(&chain[0]).unwrap();
        let hex: String = fp.iter().map(|b| format!("{b:02x}")).collect();
        (cert, key, hex)
    }

    #[test]
    fn media_c_api_enforces_spki_and_session_auth_and_transfers_e2ee_frames_and_input() {
        let (cert, key, pin_hex) = test_cert_paths();
        let cert_c = CString::new(cert.to_string_lossy().as_ref()).unwrap();
        let key_c = CString::new(key.to_string_lossy().as_ref()).unwrap();
        let bind_c = CString::new("127.0.0.1:0").unwrap();

        struct HostCtx {
            connected: AtomicBool,
            input_count: AtomicUsize,
            last_x: Mutex<i32>,
        }
        extern "C" fn on_host_input(
            ctx: *mut c_void,
            packet_type: u8,
            a: i32,
            _b: i32,
            _c: i32,
            _d: i32,
        ) {
            let hc = unsafe { &*(ctx as *const HostCtx) };
            if packet_type == 0x01 {
                *hc.last_x.lock().unwrap() = a;
                hc.input_count.fetch_add(1, Ordering::SeqCst);
            }
        }
        extern "C" fn on_host_session(
            ctx: *mut c_void,
            state: u8,
            _codec: u8,
            _w: u32,
            _h: u32,
            _fps: u16,
            _br: u32,
        ) {
            let hc = unsafe { &*(ctx as *const HostCtx) };
            if state == 1 {
                hc.connected.store(true, Ordering::SeqCst);
            }
        }

        let host_ctx = Box::new(HostCtx {
            connected: AtomicBool::new(false),
            input_count: AtomicUsize::new(0),
            last_x: Mutex::new(0),
        });
        let host = unsafe {
            kfr_media_host_start(
                bind_c.as_ptr(),
                cert_c.as_ptr(),
                key_c.as_ptr(),
                2560,
                1440,
                144,
                0x03,
                Some(on_host_input),
                Some(on_host_session),
                (&*host_ctx as *const HostCtx) as *mut c_void,
            )
        };
        assert!(!host.is_null());
        let addr_str = unsafe { (*host).local_addr.to_string() };
        let ep_c = CString::new(addr_str).unwrap();
        let pin_c = CString::new(pin_hex).unwrap();
        let bad_pin_c = CString::new("00".repeat(32)).unwrap();

        struct ClientCtx {
            streaming: AtomicBool,
            errored: AtomicBool,
            frames: AtomicUsize,
            last_payload: Mutex<Vec<u8>>,
        }
        extern "C" fn on_client_frame(
            ctx: *mut c_void,
            _fid: u64,
            _pts: u64,
            _codec: u8,
            _flags: u8,
            _w: u16,
            _h: u16,
            ptr: *const u8,
            len: u32,
        ) {
            let cc = unsafe { &*(ctx as *const ClientCtx) };
            let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            *cc.last_payload.lock().unwrap() = slice.to_vec();
            cc.frames.fetch_add(1, Ordering::SeqCst);
        }
        extern "C" fn on_client_state(ctx: *mut c_void, state: u8, _detail: *const c_char) {
            let cc = unsafe { &*(ctx as *const ClientCtx) };
            if state == 2 {
                cc.streaming.store(true, Ordering::SeqCst);
            } else if state == 4 {
                cc.errored.store(true, Ordering::SeqCst);
            }
        }

        // 1. Unauthorized session must be rejected fail-closed.
        let unauth_ctx = Box::new(ClientCtx {
            streaming: AtomicBool::new(false),
            errored: AtomicBool::new(false),
            frames: AtomicUsize::new(0),
            last_payload: Mutex::new(Vec::new()),
        });
        let unauth_sid = CString::new("unauth-sess").unwrap();
        let c_unauth = unsafe {
            kfr_media_client_connect(
                ep_c.as_ptr(),
                pin_c.as_ptr(),
                unauth_sid.as_ptr(),
                1920,
                1080,
                120,
                20_000,
                0x03,
                1,
                Some(on_client_frame),
                Some(on_client_state),
                (&*unauth_ctx as *const ClientCtx) as *mut c_void,
            )
        };
        for _ in 0..40 {
            if unauth_ctx.errored.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(unauth_ctx.errored.load(Ordering::SeqCst));
        assert!(!unauth_ctx.streaming.load(Ordering::SeqCst));
        unsafe { kfr_media_client_disconnect(c_unauth) };

        // 2. Wrong SPKI pin must fail TLS handshake before sending MediaHello.
        let badpin_ctx = Box::new(ClientCtx {
            streaming: AtomicBool::new(false),
            errored: AtomicBool::new(false),
            frames: AtomicUsize::new(0),
            last_payload: Mutex::new(Vec::new()),
        });
        let c_badpin = unsafe {
            kfr_media_client_connect(
                ep_c.as_ptr(),
                bad_pin_c.as_ptr(),
                unauth_sid.as_ptr(),
                1920,
                1080,
                120,
                20_000,
                0x03,
                1,
                Some(on_client_frame),
                Some(on_client_state),
                (&*badpin_ctx as *const ClientCtx) as *mut c_void,
            )
        };
        for _ in 0..40 {
            if badpin_ctx.errored.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(badpin_ctx.errored.load(Ordering::SeqCst));
        unsafe { kfr_media_client_disconnect(c_badpin) };

        // 3. Authorized session + matching SPKI pin + E2EE transfers real frame + input.
        let ok_sid = CString::new("sess-authorized-e2ee-1").unwrap();
        assert_eq!(
            unsafe { kfr_media_host_authorize_session(host, ok_sid.as_ptr()) },
            0
        );
        let ok_ctx = Box::new(ClientCtx {
            streaming: AtomicBool::new(false),
            errored: AtomicBool::new(false),
            frames: AtomicUsize::new(0),
            last_payload: Mutex::new(Vec::new()),
        });
        let c_ok = unsafe {
            kfr_media_client_connect(
                ep_c.as_ptr(),
                pin_c.as_ptr(),
                ok_sid.as_ptr(),
                2560,
                1440,
                144,
                50_000,
                0x03,
                1,
                Some(on_client_frame),
                Some(on_client_state),
                (&*ok_ctx as *const ClientCtx) as *mut c_void,
            )
        };
        for _ in 0..60 {
            if ok_ctx.streaming.load(Ordering::SeqCst) && host_ctx.connected.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(ok_ctx.streaming.load(Ordering::SeqCst));
        assert!(host_ctx.connected.load(Ordering::SeqCst));

        let sample_annexb = vec![0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0xDE, 0xAD, 0xBE, 0xEF];
        assert_eq!(
            unsafe {
                kfr_media_host_send_frame(
                    host,
                    1,
                    16_666,
                    2,
                    0x01,
                    2560,
                    1440,
                    sample_annexb.as_ptr(),
                    sample_annexb.len() as u32,
                )
            },
            0
        );
        assert_eq!(
            unsafe { kfr_media_client_send_input(c_ok, 0x01, 32768, 16384, 0, 0) },
            0
        );

        for _ in 0..40 {
            if ok_ctx.frames.load(Ordering::SeqCst) >= 1
                && host_ctx.input_count.load(Ordering::SeqCst) >= 1
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(ok_ctx.frames.load(Ordering::SeqCst), 1);
        assert_eq!(*ok_ctx.last_payload.lock().unwrap(), sample_annexb);
        assert_eq!(host_ctx.input_count.load(Ordering::SeqCst), 1);
        assert_eq!(*host_ctx.last_x.lock().unwrap(), 32768);

        unsafe {
            kfr_media_client_disconnect(c_ok);
            kfr_media_host_stop(host);
        }
    }
}
