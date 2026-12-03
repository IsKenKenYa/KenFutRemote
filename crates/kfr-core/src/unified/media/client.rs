use std::{
    ffi::CString,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use kfr_protocol::extensions::media::{
    DatagramPacket, FRAME_FLAG_ENCRYPTED, FRAME_FLAG_IDR, MEDIA_ALPN, MediaAccept, MediaHello,
    SessionControlMsg, SessionPermissions, VIDEO_FRAME_HEADER_LEN, VideoFrameHeader, status_code,
};
use quinn::{Connection, ConnectionError, Endpoint, RecvStream, crypto::rustls::QuicClientConfig};
use rustls::client::Resumption;
use tokio::{sync::Notify, time::timeout};

use crate::e2ee::{E2eeKeyExchange, E2eeRole, E2eeSessionCipher, parse_x25519_hex};
use crate::media_control::{
    ActiveMediaLink, AudioCallbackSlot, ControlCallbackSlot, E2EE_CONTROL_AAD,
    read_control_stream_json,
};

use super::{
    E2EE_DATAGRAM_AAD, KfrMediaClientStateCb, KfrMediaFrameCb, MAX_CONTROL_JSON_BYTES,
    OpusAudioDecoder, PinnedSpkiVerifier, RELAY_ATTACH_TIMEOUT, SendCtx, codec_to_code,
    codecs_from_mask, frame_header_aad,
    frame_window::frame_budget,
    media_runtime, media_transport_config,
    relay::{AUDIO_CHANNEL, RelayParams, attach_relay, media_datagram_payload},
    telemetry::{ClientTiming, timing_now_us},
};

const VIDEO_READ_TIMEOUT_MARGIN: Duration = Duration::from_millis(10);
const KEYFRAME_REQUEST_LOSS_THRESHOLD: u64 = 3;
const KEYFRAME_REQUEST_MIN_INTERVAL: Duration = Duration::from_millis(100);
const KEYFRAME_REQUEST_TIMEOUT: Duration = Duration::from_millis(5);

/// What the controlling user asked for; the host converts this into the authoritative
/// `MediaAccept` after clamping it against its own capabilities and permission bitmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientMediaPreferences {
    pub preferred_width: u32,
    pub preferred_height: u32,
    pub preferred_fps: u16,
    pub static_fps: u16,
    pub bitrate_kbps: u32,
    pub codecs_mask: u8,
    pub allow_chroma_444: bool,
    pub allow_hdr10: bool,
}

impl Default for ClientMediaPreferences {
    fn default() -> Self {
        Self {
            preferred_width: 0,
            preferred_height: 0,
            preferred_fps: 60,
            static_fps: 5,
            bitrate_kbps: 24_000,
            codecs_mask: 0x07,
            allow_chroma_444: true,
            allow_hdr10: true,
        }
    }
}

pub struct KfrMediaClientHandle {
    pub(crate) conn: ActiveMediaLink,
    pub(crate) control_cb: ControlCallbackSlot,
    pub(crate) audio_cb: AudioCallbackSlot,
    /// Bitmap granted by the host for this session, readable by the native shell.
    pub(crate) permissions: Arc<std::sync::atomic::AtomicU16>,
    pub(super) timing: Arc<Mutex<ClientTiming>>,
    pub(super) shutdown: Arc<Notify>,
    pub(super) worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl KfrMediaClientHandle {
    pub(crate) fn granted_permissions(&self) -> SessionPermissions {
        SessionPermissions(
            self.permissions
                .load(std::sync::atomic::Ordering::Acquire),
        )
    }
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
    pub(crate) fn connect(
        endpoint_addr: SocketAddr,
        spki_pin: [u8; 32],
        relay: Option<RelayParams>,
        session_id: String,
        prefs: ClientMediaPreferences,
        enable_e2ee: bool,
        on_frame: Option<KfrMediaFrameCb>,
        on_state: Option<KfrMediaClientStateCb>,
        user_ctx: SendCtx,
    ) -> Result<Self> {
        let rt = media_runtime()?;
        let _guard = rt.enter();
        let endpoint = if relay.is_none() {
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
            let local_addr = match endpoint_addr {
                SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
                SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
            };
            let mut endpoint = Endpoint::client(local_addr)?;
            endpoint.set_default_client_config(quic_cfg);
            Some(endpoint)
        } else {
            None
        };

        let conn_slot = Arc::new(Mutex::new(None));
        let control_cb = ControlCallbackSlot::default();
        let audio_cb = AudioCallbackSlot::default();
        let permissions = Arc::new(std::sync::atomic::AtomicU16::new(0));
        let permissions_clone = Arc::clone(&permissions);
        let shutdown = Arc::new(Notify::new());
        let conn_clone = Arc::clone(&conn_slot);
        let ctrl_clone = control_cb.clone();
        let audio_clone = audio_cb.clone();
        let shut_clone = Arc::clone(&shutdown);
        let supported_codecs = codecs_from_mask(prefs.codecs_mask);

        let timing = Arc::new(Mutex::new(ClientTiming::default()));
        let timing_clone = Arc::clone(&timing);
        let worker = rt.spawn(async move {
            notify_client_state(on_state, user_ctx, 1, status_code::MEDIA_SESSION_CONNECTING);

            let (connection, relay_tag) = if let Some(relay) = relay {
                let attached = tokio::select! {
                    _ = shut_clone.notified() => return,
                    result = tokio::time::timeout(RELAY_ATTACH_TIMEOUT, attach_relay(relay.addr, &relay.ticket_id, relay.trust)) => result.map_err(anyhow::Error::from).and_then(|r| r),
                };
                match attached {
                    Ok((connection, tag)) => (connection, Some(tag)),
                    Err(err) => {
                        let code = match err.downcast_ref::<ConnectionError>() {
                            Some(ConnectionError::TimedOut) => status_code::RELAY_TIMEOUT,
                            Some(ConnectionError::TransportError(_)) => status_code::RELAY_TLS_FAILED,
                            _ if err.is::<tokio::time::error::Elapsed>() => status_code::RELAY_TIMEOUT,
                            _ if err.is::<quinn::ConnectError>() || err.is::<rustls::Error>() => status_code::RELAY_TLS_FAILED,
                            _ => status_code::RELAY_ATTACH_FAILED,
                        };
                        notify_client_state(on_state, user_ctx, 4, code);
                        return;
                    }
                }
            } else {
                let Some(endpoint) = endpoint.as_ref() else { return };
                let server_name = endpoint_addr.ip().to_string();
                let connecting = match endpoint.connect(endpoint_addr, &server_name) {
                    Ok(c) => c,
                    Err(_) => {
                        notify_client_state(on_state, user_ctx, 4, status_code::TLS_HANDSHAKE_FAILED);
                        return;
                    }
                };
                let connected = tokio::select! {
                    _ = shut_clone.notified() => return,
                    result = tokio::time::timeout(Duration::from_secs(5), connecting) => result,
                };
                match connected {
                    Ok(Ok(c)) => (c, None),
                    Ok(Err(err)) => {
                        let code = match err {
                            // PinnedSpkiVerifier 的 ApplicationVerificationFailure 对应 TLS AccessDenied。
                            ConnectionError::TransportError(err)
                                if err.code == quinn::TransportErrorCode::crypto(rustls::AlertDescription::AccessDenied.into()) => status_code::TLS_SPKI_MISMATCH,
                            ConnectionError::TimedOut => status_code::MEDIA_CONNECT_TIMEOUT,
                            _ => status_code::TLS_HANDSHAKE_FAILED,
                        };
                        notify_client_state(on_state, user_ctx, 4, code);
                        return;
                    }
                    Err(_) => {
                        notify_client_state(on_state, user_ctx, 4, status_code::MEDIA_CONNECT_TIMEOUT);
                        return;
                    }
                }
            };

            let (client_kx, pub_hex) = if enable_e2ee {
                match E2eeKeyExchange::generate() {
                    Ok(kx) => {
                        let h = kx.public_key_hex();
                        (Some(kx), Some(h))
                    }
                    Err(_) => {
                        notify_client_state(on_state, user_ctx, 4, status_code::E2EE_NEGOTIATION_FAILED);
                        return;
                    }
                }
            } else {
                (None, None)
            };

            let hello = MediaHello {
                session_id: session_id.clone(),
                supported_codecs,
                allow_chroma_444: prefs.allow_chroma_444,
                allow_hdr10: prefs.allow_hdr10,
                preferred_width: prefs.preferred_width,
                preferred_height: prefs.preferred_height,
                preferred_fps: prefs.preferred_fps,
                static_fps: prefs.static_fps,
                bitrate_kbps: prefs.bitrate_kbps,
                audio_opus_48k_stereo: true,
                e2ee_x25519_pub_hex: pub_hex,
            };

            let negotiation = async {
                let (mut send, mut recv) = connection.open_bi().await?;
                send.write_all(&serde_json::to_vec(&hello)?).await?;
                send.finish()?;
                let raw = recv.read_to_end(MAX_CONTROL_JSON_BYTES).await?;
                Ok::<_, anyhow::Error>(serde_json::from_slice::<MediaAccept>(&raw)?)
            };
            let outcome = tokio::select! {
                _ = shut_clone.notified() => return,
                result = negotiation => result,
            };
            let accept: MediaAccept = match outcome {
                Ok(a) => a,
                Err(_) => {
                    notify_client_state(on_state, user_ctx, 4, status_code::MEDIA_NEGOTIATION_FAILED);
                    connection.close(1u8.into(), b"handshake failed");
                    return;
                }
            };

            if !accept.accepted {
                let code = match accept.reason.as_deref() {
                    Some(code @ (
                        status_code::UNAUTHORIZED_SESSION | status_code::INVALID_AUTH
                        | status_code::NO_COMMON_CODEC | status_code::HOST_BUSY | status_code::QUEUE_FULL
                        | status_code::VIEW_PERMISSION_DENIED | status_code::PREEMPTED_BY_OWNER
                        | status_code::E2EE_NEGOTIATION_FAILED
                    )) => code,
                    _ => status_code::MEDIA_SESSION_REJECTED,
                };
                notify_client_state(on_state, user_ctx, 4, code);
                connection.close(2u8.into(), b"rejected");
                return;
            }

            let e2ee = match (client_kx, &accept.e2ee_x25519_pub_hex) {
                (Some(kx), Some(host_hex)) => {
                    match parse_x25519_hex(host_hex)
                        .and_then(|pub_key| kx.complete(E2eeRole::Client, &pub_key, &session_id))
                    {
                        Ok(c) => Some(Arc::new(c)),
                        Err(_) => {
                            notify_client_state(on_state, user_ctx, 4, status_code::E2EE_NEGOTIATION_FAILED);
                            return;
                        }
                    }
                }
                (Some(_), None) => {
                    notify_client_state(on_state, user_ctx, 4, status_code::E2EE_NEGOTIATION_FAILED);
                    return;
                }
                _ => None,
            };

            if let Ok(mut guard) = conn_clone.lock() {
                *guard = Some((connection.clone(), e2ee.clone(), relay_tag));
            }

            // Install the Opus decoder before the connection is announced as ready so the first
            // audio DATAGRAM is never dropped for lack of a decoder.
            if accept.audio_enabled {
                match OpusAudioDecoder::new() {
                    Ok(decoder) => {
                        if audio_clone.install_decoder(decoder).is_err() {
                            notify_client_state(on_state, user_ctx, 4, status_code::AUDIO_DECODER_INIT_FAILED);
                        }
                    }
                    Err(_) => {
                        notify_client_state(on_state, user_ctx, 4, status_code::AUDIO_DECODER_INIT_FAILED);
                    }
                }
            }
            permissions_clone.store(accept.permissions.0, std::sync::atomic::Ordering::Release);
            notify_client_state(on_state, user_ctx, 2, status_code::MEDIA_SESSION_READY);

            // Concurrent client control bi-stream & audio DATAGRAM receivers (zero video HOL blocking).
            let c_bi_conn = connection.clone();
            let c_bi_e2ee = e2ee.clone();
            let c_bi_cb = ctrl_clone.clone();
            let client_ctrl_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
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
            let c_dg_audio = audio_clone.clone();
            let client_audio_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = c_dg_conn.closed() => break,
                        dgram = c_dg_conn.read_datagram() => {
                            let Ok(raw_dgram) = dgram else { break };
                            let Some(payload) = media_datagram_payload(&raw_dgram, relay_tag, AUDIO_CHANNEL) else { continue };
                            let plain = if let Some(cipher) = c_dg_e2ee.as_deref() {
                                match cipher.open(E2EE_DATAGRAM_AAD, payload) {
                                    Ok(pt) => pt,
                                    Err(_) => continue,
                                }
                            } else {
                                payload.to_vec()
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

            receive_video(
                &connection, &shut_clone, e2ee.as_deref(), accept.target_fps, on_frame, user_ctx, &timing_clone,
            ).await;

            client_ctrl_task.abort();
            client_audio_task.abort();
            let _ = client_ctrl_task.await;
            let _ = client_audio_task.await;

            if let Ok(mut guard) = conn_clone.lock() {
                *guard = None;
            }
            // Release the Opus decoder with the session so a reconnect always starts from a
            // clean decoder state instead of replaying the previous stream's history.
            audio_clone.clear_decoder();
            if let Some(endpoint) = endpoint {
                endpoint.wait_idle().await;
            }
            notify_client_state(on_state, user_ctx, 3, status_code::MEDIA_SESSION_CLOSED);
        });

        Ok(Self {
            conn: conn_slot,
            control_cb,
            audio_cb,
            permissions,
            timing,
            shutdown,
            worker: Mutex::new(Some(worker)),
        })
    }
}

pub(super) async fn receive_video(
    connection: &Connection,
    shutdown: &Notify,
    cipher: Option<&E2eeSessionCipher>,
    target_fps: u16,
    on_frame: Option<KfrMediaFrameCb>,
    user_ctx: SendCtx,
    timing: &Mutex<ClientTiming>,
) {
    let read_timeout = frame_budget(target_fps) * 2 + VIDEO_READ_TIMEOUT_MARGIN;
    let mut consecutive_loss = 0u64;
    let mut lost_frames = 0u64;
    let mut last_pli_at: Option<Instant> = None;
    let mut pli_failures = 0u64;
    tokio::select! {
        biased;
        _ = shutdown.notified() => connection.close(0u8.into(), b"client disconnect"),
        _ = connection.closed() => {}
        _ = async {
            while let Ok(uni) = connection.accept_uni().await {
                let recv_first_pkt_us = timing_now_us();
                let Some((header, payload, assembly_done_us)) = read_video_frame(uni, cipher, read_timeout).await else {
                    timing.lock().expect("client timing lock poisoned").session.record_dropped(1);
                    consecutive_loss += 1;
                    lost_frames += 1;
                    let now = Instant::now();
                    if consecutive_loss >= KEYFRAME_REQUEST_LOSS_THRESHOLD
                        && last_pli_at.is_none_or(|last| now - last >= KEYFRAME_REQUEST_MIN_INTERVAL)
                    {
                        last_pli_at = Some(now);
                        let request = send_frame_loss_pli(connection, cipher);
                        if !matches!(timeout(KEYFRAME_REQUEST_TIMEOUT, request).await, Ok(Ok(()))) {
                            pli_failures += 1;
                        }
                    }
                    continue;
                };
                if header.flags & FRAME_FLAG_IDR != 0 {
                    consecutive_loss = 0;
                }
                if let Some(cb) = on_frame {
                    timing.lock().expect("client timing lock poisoned")
                        .record_received(header.frame_id, recv_first_pkt_us, assembly_done_us);
                    let raw_ctx = user_ctx;
                    cb(
                        raw_ctx.0,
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
        } => {}
    }
    if lost_frames > 0 {
        eprintln!("video_frames_lost={lost_frames} pli_failures={pli_failures}");
    }
}

async fn read_video_frame(
    mut uni: RecvStream,
    cipher: Option<&E2eeSessionCipher>,
    read_timeout: Duration,
) -> Option<(VideoFrameHeader, Vec<u8>, u64)> {
    let mut hdr_buf = [0u8; VIDEO_FRAME_HEADER_LEN];
    timeout(read_timeout, uni.read_exact(&mut hdr_buf))
        .await
        .ok()?
        .ok()?;
    let header = VideoFrameHeader::decode(&hdr_buf)?;
    let mut wire = vec![0u8; header.payload_len as usize];
    timeout(read_timeout, uni.read_exact(&mut wire))
        .await
        .ok()?
        .ok()?;
    let assembly_done_us = timing_now_us();
    let payload = match (cipher, header.flags & FRAME_FLAG_ENCRYPTED != 0) {
        (Some(cipher), true) => cipher.open(&frame_header_aad(&header), &wire).ok()?,
        (None, false) => wire,
        _ => return None,
    };
    Some((header, payload, assembly_done_us))
}

async fn send_frame_loss_pli(
    connection: &Connection,
    cipher: Option<&E2eeSessionCipher>,
) -> Result<()> {
    let json = serde_json::to_vec(&SessionControlMsg::RequestKeyframe {
        reason: "frame_loss".into(),
    })?;
    let wire = match cipher {
        Some(cipher) => cipher.seal(E2EE_CONTROL_AAD, &json)?,
        None => json,
    };
    let (mut send, _recv) = connection.open_bi().await?;
    send.write_all(&wire).await?;
    send.finish()?;
    Ok(())
}
