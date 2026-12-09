use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use kfr_protocol::extensions::media::{
    HostMediaCapabilities, MediaAccept, MediaHello, MediaRejectReason, SessionPermissions,
    negotiate_media_stream,
};
use quinn::{Connection, SendStream};
use tokio::{sync::OwnedSemaphorePermit, time::timeout};

use crate::{
    e2ee::{E2eeKeyExchange, E2eeRole, parse_x25519_hex},
    unified::sidecar::MediaSidecar,
};

use super::{
    MAX_CONTROL_JSON_BYTES, MediaHostContext, arbitration::MediaArbitrator,
    identity::{HYBRID_MARKER, sign_media_identity, verify_hello_identity}, session::stream_session,
    relay::OverlayPath,
};

const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const REJECT_DELIVERY_TIMEOUT: Duration = Duration::from_millis(800);

async fn read_hello(conn: &Connection) -> Option<(SendStream, Option<MediaSidecar<MediaHello>>)> {
    let (send, mut recv) = timeout(HELLO_TIMEOUT, conn.accept_bi()).await.ok()?.ok()?;
    let hello = timeout(HELLO_TIMEOUT, recv.read_to_end(MAX_CONTROL_JSON_BYTES))
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|raw| serde_json::from_slice(&raw).ok());
    Some((send, hello))
}

async fn reject(
    conn: &Connection,
    mut send: SendStream,
    caps: &HostMediaCapabilities,
    w: u32,
    h: u32,
    reason: MediaRejectReason,
) {
    let response = MediaAccept::reject(reason, caps, w, h);
    // 对端可能提前关闭连接；即使未收到确认，也要在限定时间内结束拒绝握手。
    let _ = timeout(REJECT_DELIVERY_TIMEOUT, async {
        send.write_all(&serde_json::to_vec(&response)?).await?;
        send.finish()?;
        // QUIC CONNECTION_CLOSE 不保证交付尚未确认的 STREAM 数据。
        send.stopped().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await;
    let code = match reason {
        MediaRejectReason::ViewPermissionDenied => 3u8,
        MediaRejectReason::PreemptedByOwner => 4u8,
        _ => 2u8,
    };
    conn.close(code.into(), reason.as_str().as_bytes());
}

pub(super) async fn reject_connection(
    conn: Connection,
    caps: &HostMediaCapabilities,
    w: u32,
    h: u32,
    reason: MediaRejectReason,
) {
    if let Some((send, _)) = read_hello(&conn).await {
        reject(&conn, send, caps, w, h, reason).await;
    } else {
        conn.close(2u8.into(), reason.as_str().as_bytes());
    }
}

pub(crate) async fn run_host_connection(
    conn: Connection,
    host: &Arc<MediaHostContext>,
    arbitrator: &MediaArbitrator,
    permit: OwnedSemaphorePermit,
) {
    serve_relay_connection(conn, None, None, host, arbitrator, permit).await;
}

pub(crate) async fn serve_relay_connection(
    conn: Connection,
    relay_tag: Option<u64>,
    path: Option<OverlayPath>,
    host: &Arc<MediaHostContext>,
    arbitrator: &MediaArbitrator,
    permit: OwnedSemaphorePermit,
) {
    let Some((mut send, hello)) = read_hello(&conn).await else {
        conn.close(
            2u8.into(),
            MediaRejectReason::InvalidAuth.as_str().as_bytes(),
        );
        return;
    };
    let Some(MediaSidecar { media: hello, sidecar_mux }) = hello else {
        reject(
            &conn,
            send,
            &host.caps,
            host.native_w,
            host.native_h,
            MediaRejectReason::InvalidAuth,
        )
        .await;
        return;
    };
    let now = Instant::now();
    let authorized = host.authorized.lock().ok().and_then(|mut map| {
        map.retain(|_, session| session.expires > now);
        map.remove(&hello.session_id)
    });
    let Some(authorized) = authorized else {
        reject(
            &conn,
            send,
            &host.caps,
            host.native_w,
            host.native_h,
            MediaRejectReason::UnauthorizedSession,
        )
        .await;
        return;
    };
    let Some(negotiated) = negotiate_media_stream(
        &hello.supported_codecs,
        hello.allow_chroma_444,
        hello.allow_hdr10,
        &host.caps,
    ) else {
        reject(
            &conn,
            send,
            &host.caps,
            host.native_w,
            host.native_h,
            MediaRejectReason::NoCommonCodec,
        )
        .await;
        return;
    };
    let effective = authorized.max_permissions.clamp_to(host.gate.snapshot());
    if !effective.allows_view() {
        reject(
            &conn,
            send,
            &host.caps,
            host.native_w,
            host.native_h,
            MediaRejectReason::ViewPermissionDenied,
        )
        .await;
        return;
    }
    let relay = relay_tag.is_some() || path.is_some();
    if !verify_hello_identity(&hello, authorized.client_ed25519_pub_hex.as_deref(), relay)
        || (relay && host.identity.is_none())
    {
        reject(&conn, send, &host.caps, host.native_w, host.native_h, MediaRejectReason::IdentityMismatch).await;
        return;
    }
    let e2ee = hello
        .e2ee_x25519_pub_hex
        .as_deref()
        .map(|client_hex| {
            let client_pub = parse_x25519_hex(client_hex)?;
            let host_kx = E2eeKeyExchange::generate()?;
            let mut pub_hex = host_kx.public_key_hex();
            let separated = super::identity::supports_separated_channels(client_hex);
            if separated {
                pub_hex.push(super::identity::CHANNELS_MARKER);
            }
            let (cipher, ct) = match hello.e2ee_mlkem768_ek_hex.as_deref() {
                Some(ek) => {
                    let (cipher, ct) = host_kx.accept_hybrid(&client_pub, ek, &hello.session_id)?;
                    pub_hex.push(HYBRID_MARKER);
                    (cipher, Some(ct))
                }
                None => (host_kx.complete(E2eeRole::Host, &client_pub, &hello.session_id)?, None),
            };
            let cipher = cipher.with_channel_separation(separated);
            Ok::<_, anyhow::Error>((pub_hex, Arc::new(cipher), ct))
        })
        .transpose();
    let (e2ee_pub_hex, e2ee_cipher, kem_ct) = match e2ee {
        Ok(Some((pub_hex, cipher, ct))) => (Some(pub_hex), Some(cipher), ct),
        Ok(None) => (None, None, None),
        Err(_) => {
            reject(
                &conn,
                send,
                &host.caps,
                host.native_w,
                host.native_h,
                MediaRejectReason::InvalidAuth,
            )
            .await;
            return;
        }
    };
    let (identity_pub_hex, identity_sig_hex, kem_sig) = match (&host.identity, &e2ee_pub_hex) {
        (Some(identity), Some(exchange)) if hello.identity_pub_hex.is_some() =>
            sign_media_identity(identity, &hello.session_id, exchange, kem_ct.as_deref()),
        _ => (None, None, None),
    };
    let neg_w = if hello.preferred_width == 0 {
        host.native_w
    } else {
        hello.preferred_width.min(host.native_w).max(1)
    };
    let neg_h = if hello.preferred_height == 0 {
        host.native_h
    } else {
        hello.preferred_height.min(host.native_h).max(1)
    };
    let accept = MediaAccept {
        accepted: true,
        codec: negotiated.codec,
        chroma: negotiated.chroma,
        hdr10: negotiated.hdr10,
        width: neg_w,
        height: neg_h,
        target_fps: hello.preferred_fps.min(host.max_fps.max(1)).clamp(1, 240),
        static_fps: hello
            .static_fps
            .clamp(1, 15)
            .min(host.caps.default_static_fps.max(1)),
        bitrate_kbps: hello.bitrate_kbps.clamp(1_000, 500_000),
        audio_enabled: hello.audio_opus_48k_stereo && effective.grants(SessionPermissions::AUDIO),
        audio_codec: negotiated.audio_codec,
        permissions: effective,
        e2ee_x25519_pub_hex: e2ee_pub_hex,
        e2ee_mlkem768_ct_hex: kem_ct,
        e2ee_mlkem768_sig_hex: kem_sig,
        identity_pub_hex,
        identity_sig_hex,
        reason: None,
    };
    let claim = match arbitrator.claim(&authorized.client_device_id, &hello.session_id).await {
        Ok(claim) => claim,
        Err(reason) => {
            reject(&conn, send, &host.caps, host.native_w, host.native_h, reason).await;
            return;
        }
    };
    // Legacy Relay 会终止媒体 TLS；只有端到端 QUIC 可承载 Sidecar。
    let response = MediaSidecar { media: accept, sidecar_mux: sidecar_mux && relay_tag.is_none() };
    let sent = tokio::select! {
        biased;
        _ = claim.cancel.notified() => {
            conn.close(4u8.into(), MediaRejectReason::PreemptedByOwner.as_str().as_bytes());
            return;
        }
        sent = timeout(HELLO_TIMEOUT, async {
            send.write_all(&serde_json::to_vec(&response)?).await?;
            send.finish()?;
            Ok::<_, anyhow::Error>(())
        }) => sent,
    };
    if !matches!(sent, Ok(Ok(()))) {
        return;
    }
    if let Ok(mut sidecar_map) = host.sidecar_sessions.lock() {
        sidecar_map.retain(|_, s| s.expires > now);
        let mut active = authorized.clone();
        active.expires = now + if active.paired {
            Duration::from_secs(3600)
        } else {
            Duration::from_secs(600)
        };
        sidecar_map.insert(hello.session_id.clone(), active);
    }
    if let Some(path) = path {
        let conn = conn.clone();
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
    drop(permit);
    stream_session(
        (conn, relay_tag),
        &hello.session_id,
        host,
        &claim.cancel,
        response,
        authorized.max_permissions,
        e2ee_cipher,
    )
    .await;
}
