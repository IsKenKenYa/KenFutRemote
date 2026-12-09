use std::{
    ffi::CString,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::Result;
use kfr_protocol::extensions::media::{
    DatagramPacket, MediaAccept, MediaHello,
    SessionControlMsg, SessionPermissions, status_code,
};
use quinn::ConnectionError;
use tokio::sync::Notify;

use crate::e2ee::{E2eeChannel, HybridClientExchange, parse_x25519_hex};
use crate::udp::bind_quic_endpoint;
use crate::unified::sidecar::{MediaRegistration, MediaSidecar};
use crate::extensions::magicsock::{MagicSock, PunchDiagnostics, Route};
use crate::media_control::{
    ActiveMediaLink, AudioCallbackSlot, ControlCallbackSlot,
    read_control_stream_json,
};

use super::{
    E2EE_DATAGRAM_AAD, KfrMediaClientStateCb, KfrMediaFrameCb, MAX_CONTROL_JSON_BYTES,
    OpusAudioDecoder, RELAY_ATTACH_TIMEOUT, SendCtx,
    codecs_from_mask,
    identity::{CHANNELS_MARKER, HYBRID_MARKER, sign_media_identity, supports_separated_channels, take_media_identity, verify_accept_identity},
    media_runtime, media_transport_config,
    relay::{AUDIO_CHANNEL, RelayParams, media_datagram_payload, pinned_media_config},
    telemetry::ClientTiming,
    video_receive::receive_video,
};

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
    overlay: Arc<Mutex<Option<Arc<MagicSock>>>>,
    initial_route: Option<Route>,
    pub(crate) sidecar_mux: Arc<AtomicBool>,
}

impl KfrMediaClientHandle {
    pub(crate) fn route_tag(&self) -> Option<&'static str> {
        let (hybrid, relay) = {
            let active = self.conn.lock().ok()?;
            let (_, cipher, relay_tag) = active.as_ref()?;
            (cipher.as_ref().is_some_and(|cipher| cipher.uses_hybrid_key_exchange()), relay_tag.is_some())
        };
        let route = self.overlay.lock().ok()?.as_ref()
            .map(|socket| socket.route()).or(self.initial_route)
            .or(relay.then_some(Route::QuicRelay));
        Some(route.map_or("QUIC", |route| route.tag(hybrid)))
    }

    pub(crate) fn granted_permissions(&self) -> SessionPermissions {
        SessionPermissions(
            self.permissions
                .load(std::sync::atomic::Ordering::Acquire),
        )
    }

    pub(crate) fn punch_diagnostics(&self) -> Option<PunchDiagnostics> {
        self.overlay.lock().ok()?.as_ref().map(|socket| socket.diagnostics())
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
            let quic_cfg = pinned_media_config(endpoint_addr.ip().into(), spki_pin, media_transport_config())?;
            let local_addr = match endpoint_addr {
                SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
                SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
            };
            let mut endpoint = bind_quic_endpoint(local_addr, None)?;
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
        let overlay = Arc::new(Mutex::new(None));
        let overlay_worker = overlay.clone();
        let initial_route = relay.is_none().then(|| Route::direct(endpoint_addr.ip())).flatten();
        let sidecar_mux = Arc::new(AtomicBool::new(false));
        let sidecar_mux_worker = sidecar_mux.clone();
        let worker = rt.spawn(async move {
            notify_client_state(on_state, user_ctx, 1, status_code::MEDIA_SESSION_CONNECTING);

            let is_relay = relay.is_some();
            let identity = take_media_identity(&session_id);
            let trusted_host = identity.as_ref().and_then(|id| id.host_pub_hex.as_deref());
            if is_relay && trusted_host.is_none() {
                notify_client_state(on_state, user_ctx, 4, status_code::RELAY_IDENTITY_UNTRUSTED);
                return;
            }
            if !is_relay && identity.as_ref().is_some_and(|id| id.host_spki != spki_pin) {
                notify_client_state(on_state, user_ctx, 4, status_code::IDENTITY_MISMATCH);
                return;
            }
            let (connection, relay_tag, path) = if let Some(relay) = relay {
                let attached = tokio::select! {
                    _ = shut_clone.notified() => return,
                    result = tokio::time::timeout(RELAY_ATTACH_TIMEOUT, relay.connect_media(trusted_host, None)) => result.map_err(anyhow::Error::from).and_then(|r| r),
                };
                match attached {
                    Ok(link) => (link.connection, link.relay_tag, link.path),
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
                    Ok(Ok(c)) => (c, None, None),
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

            // 只有固定 SPKI 的直连可以省去内层加密。可切换到中转的连接全程保留内层加密。
            let (client_kx, pub_hex, kem_key) = if enable_e2ee || is_relay {
                match HybridClientExchange::generate() {
                    Ok((kx, kem_key)) => {
                        let mut public = kx.public_key_hex();
                        public.push(CHANNELS_MARKER);
                        public.push(HYBRID_MARKER);
                        (Some(kx), Some(public), Some(kem_key))
                    }
                    Err(_) => {
                        notify_client_state(on_state, user_ctx, 4, status_code::E2EE_NEGOTIATION_FAILED);
                        return;
                    }
                }
            } else {
                (None, None, None)
            };

            let (identity_pub_hex, identity_sig_hex, kem_sig) = match (&identity, &pub_hex) {
                (Some(id), Some(exchange)) => sign_media_identity(&id.local, &session_id, exchange, kem_key.as_deref()),
                _ => (None, None, None),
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
                e2ee_mlkem768_ek_hex: kem_key,
                e2ee_mlkem768_sig_hex: kem_sig,
                identity_pub_hex,
                identity_sig_hex,
            };

            let negotiation = async {
                let (mut send, mut recv) = connection.open_bi().await?;
                send.write_all(&serde_json::to_vec(&MediaSidecar { media: hello, sidecar_mux: true })?).await?;
                send.finish()?;
                let raw = recv.read_to_end(MAX_CONTROL_JSON_BYTES).await?;
                Ok::<_, anyhow::Error>(serde_json::from_slice::<MediaSidecar<MediaAccept>>(&raw)?)
            };
            let outcome = tokio::select! {
                _ = shut_clone.notified() => return,
                result = negotiation => result,
            };
            let MediaSidecar { media: accept, sidecar_mux: multiplex } = match outcome {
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
                        | status_code::E2EE_NEGOTIATION_FAILED | status_code::IDENTITY_MISMATCH
                    )) => code,
                    _ => status_code::MEDIA_SESSION_REJECTED,
                };
                notify_client_state(on_state, user_ctx, 4, code);
                connection.close(2u8.into(), b"rejected");
                return;
            }

            if !verify_accept_identity(&accept, &session_id, trusted_host, is_relay) {
                let reason = if is_relay { status_code::RELAY_IDENTITY_UNTRUSTED } else { status_code::IDENTITY_MISMATCH };
                notify_client_state(on_state, user_ctx, 4, reason);
                connection.close(2u8.into(), b"identity mismatch");
                return;
            }
            let e2ee = match (client_kx, &accept.e2ee_x25519_pub_hex) {
                (Some(kx), Some(host_hex)) => {
                    match parse_x25519_hex(host_hex)
                        .and_then(|pub_key| kx.complete(&pub_key, accept.e2ee_mlkem768_ct_hex.as_deref(), &session_id))
                    {
                        Ok(c) => Some(Arc::new(c.with_channel_separation(supports_separated_channels(host_hex)))),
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

            let multiplex = multiplex && relay_tag.is_none();
            let registration = multiplex.then(|| MediaRegistration::new(&session_id, &connection));
            sidecar_mux_worker.store(multiplex, Ordering::Release);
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
            if let Some(path) = path {
                *overlay_worker.lock().expect("media route lock poisoned") = Some(path.socket.clone());
                let conn = connection.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = conn.closed() => {}
                        result = path.upgrade(&conn) => {
                            if let Err(error) = result {
                                tracing::trace!(%error, "media WireGuard exchange ended");
                            }
                        }
                    }
                });
            }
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
                            if let Some((text, parsed)) = read_control_stream_json(recv, c_bi_e2ee.as_deref()).await {
                                if let SessionControlMsg::SessionPermissions { permissions } = parsed {
                                    permissions_clone.store(permissions.0, std::sync::atomic::Ordering::Release);
                                }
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
                            let decrypted;
                            let plain = if let Some(cipher) = c_dg_e2ee.as_deref() {
                                decrypted = match cipher.open_channel(E2eeChannel::Audio, E2EE_DATAGRAM_AAD, payload) {
                                    Ok(pt) => pt,
                                    Err(_) => continue,
                                };
                                decrypted.as_slice()
                            } else {
                                payload
                            };
                            if let Some(DatagramPacket::OpusAudioFrame { seq, timestamp_us, payload }) =
                                DatagramPacket::decode(plain)
                            {
                                c_dg_audio.dispatch_encoded_audio(seq, timestamp_us, &payload);
                            }
                        }
                    }
                }
            });

            receive_video(
                &connection, &shut_clone, (e2ee.as_ref(), multiplex), accept.target_fps, on_frame, user_ctx, &timing_clone,
            ).await;

            drop(registration);
            *overlay_worker.lock().expect("media route lock poisoned") = None;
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
            overlay,
            initial_route,
            sidecar_mux,
        })
    }
}
