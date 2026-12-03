//! Single-QUIC native media transport (`ALPN b"kfr-media-v1"`):
//! - Uses `quinn` + BBR congestion control + RFC 9221 `DATAGRAM`.
//! - Control bi-stream negotiates codec (`HEVC -> AV1 -> H.264`), chroma/HDR10, static FPS, and optional X25519 E2EE.
//! - Video frames travel over per-frame uni-streams (stale non-IDR frames cancel via `RESET_STREAM` -> zero cross-frame HOL).
//! - Input events (abs/rel mouse, keyboard) and Opus 48kHz audio travel over `QUIC DATAGRAM` (zero HOL).

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use kfr_core::e2ee::{E2eeKeyExchange, E2eeRole, E2eeSessionCipher, parse_x25519_hex};
use kfr_protocol::extensions::media::{
    AUDIO_CODEC_OPUS, DatagramPacket, FRAME_FLAG_ENCRYPTED, MAX_VIDEO_FRAME_BYTES, MediaAccept,
    MediaHello, SessionPermissions, VIDEO_FRAME_HEADER_LEN, VideoFrameHeader, negotiate_codec,
    status_code,
};
use kfr_protocol::stream::{ChromaFormat, VideoCodec};
use quinn::{Connection, TransportConfig, congestion::BbrConfig};

pub const MAX_CONTROL_JSON_BYTES: usize = 16 * 1024;
const DATAGRAM_RECV_BUFFER_BYTES: usize = 256 * 1024;
const E2EE_DATAGRAM_AAD: &[u8] = b"kfr-media-dgram-v1";

/// Builds a BBR + RFC 9221 DATAGRAM QUIC transport configuration tuned for low-latency media.
pub fn media_transport_config() -> Arc<TransportConfig> {
    let mut cfg = TransportConfig::default();
    cfg.congestion_controller_factory(Arc::new(BbrConfig::default()));
    cfg.datagram_receive_buffer_size(Some(DATAGRAM_RECV_BUFFER_BYTES));
    cfg.max_concurrent_bidi_streams(4u8.into());
    cfg.max_concurrent_uni_streams(64u8.into());
    Arc::new(cfg)
}

#[derive(Debug, Clone)]
pub struct HostMediaCapabilities {
    pub supported_codecs: Vec<VideoCodec>,
    pub allow_chroma_444: bool,
    pub allow_hdr10: bool,
    pub native_width: u32,
    pub native_height: u32,
    pub max_fps: u16,
    pub audio_supported: bool,
}

pub struct NegotiatedMediaSession {
    pub connection: Connection,
    pub accept: MediaAccept,
    pub e2ee: Option<Arc<E2eeSessionCipher>>,
}

/// Host-side control handshake over the first QUIC bi-stream of a `kfr-media-v1` connection.
pub async fn accept_media_session(
    connection: Connection,
    caps: &HostMediaCapabilities,
) -> Result<NegotiatedMediaSession> {
    let (mut send, mut recv) = connection
        .accept_bi()
        .await
        .context("accepting media control bi-stream")?;
    let raw = recv
        .read_to_end(MAX_CONTROL_JSON_BYTES)
        .await
        .context("reading MediaHello")?;
    let hello: MediaHello = serde_json::from_slice(&raw).context("parsing MediaHello JSON")?;

    let negotiated_codec = negotiate_codec(&hello.supported_codecs, &caps.supported_codecs);
    let Some(codec) = negotiated_codec else {
        let reject = MediaAccept {
            accepted: false,
            codec: VideoCodec::H264,
            chroma: ChromaFormat::Yuv420,
            hdr10: false,
            width: caps.native_width,
            height: caps.native_height,
            target_fps: 60,
            static_fps: 5,
            bitrate_kbps: hello.bitrate_kbps,
            audio_enabled: false,
            audio_codec: AUDIO_CODEC_OPUS,
            permissions: SessionPermissions::NONE,
            e2ee_x25519_pub_hex: None,
            identity_pub_hex: None,
            identity_sig_hex: None,
            reason: Some(status_code::NO_COMMON_CODEC.into()),
        };
        send.write_all(&serde_json::to_vec(&reject)?).await?;
        send.finish()?;
        anyhow::bail!("no common codec between client and host");
    };

    // Intel QSV & cross-platform safety: 4:4:4 is enabled only for HEVC when both sides opt in.
    let chroma = if hello.allow_chroma_444 && caps.allow_chroma_444 && codec == VideoCodec::Hevc {
        ChromaFormat::Yuv444
    } else {
        ChromaFormat::Yuv420
    };
    let hdr10 = hello.allow_hdr10 && caps.allow_hdr10 && codec != VideoCodec::H264;
    let target_fps = hello.preferred_fps.min(caps.max_fps.max(1)).clamp(1, 240);
    let static_fps = hello.static_fps.clamp(1, 15);

    let (e2ee_pub_hex, e2ee_cipher) = match &hello.e2ee_x25519_pub_hex {
        Some(client_pub_hex) => {
            let client_pub = parse_x25519_hex(client_pub_hex)?;
            let host_kx = E2eeKeyExchange::generate()?;
            let host_pub_hex = host_kx.public_key_hex();
            let cipher = host_kx.complete(E2eeRole::Host, &client_pub, &hello.session_id)?;
            (Some(host_pub_hex), Some(Arc::new(cipher)))
        }
        None => (None, None),
    };

    let accept = MediaAccept {
        accepted: true,
        codec,
        chroma,
        hdr10,
        width: if hello.preferred_width == 0 {
            caps.native_width
        } else {
            hello.preferred_width.min(caps.native_width).max(1)
        },
        height: if hello.preferred_height == 0 {
            caps.native_height
        } else {
            hello.preferred_height.min(caps.native_height).max(1)
        },
        target_fps,
        static_fps,
        bitrate_kbps: hello.bitrate_kbps.clamp(1_000, 500_000),
        audio_enabled: hello.audio_opus_48k_stereo && caps.audio_supported,
        audio_codec: AUDIO_CODEC_OPUS,
        permissions: SessionPermissions::ALL,
        e2ee_x25519_pub_hex: e2ee_pub_hex,
        identity_pub_hex: None,
        identity_sig_hex: None,
        reason: None,
    };

    send.write_all(&serde_json::to_vec(&accept)?).await?;
    send.finish()?;
    Ok(NegotiatedMediaSession {
        connection,
        accept,
        e2ee: e2ee_cipher,
    })
}

/// Client-side control handshake over the first QUIC bi-stream of a `kfr-media-v1` connection.
pub async fn initiate_media_session(
    connection: Connection,
    mut hello: MediaHello,
    enable_e2ee: bool,
) -> Result<NegotiatedMediaSession> {
    let client_kx = if enable_e2ee {
        let kx = E2eeKeyExchange::generate()?;
        hello.e2ee_x25519_pub_hex = Some(kx.public_key_hex());
        Some(kx)
    } else {
        hello.e2ee_x25519_pub_hex = None;
        None
    };

    let (mut send, mut recv) = connection
        .open_bi()
        .await
        .context("opening media control bi-stream")?;
    send.write_all(&serde_json::to_vec(&hello)?).await?;
    send.finish()?;

    let raw = recv
        .read_to_end(MAX_CONTROL_JSON_BYTES)
        .await
        .context("reading MediaAccept")?;
    let accept: MediaAccept = serde_json::from_slice(&raw).context("parsing MediaAccept JSON")?;
    ensure!(
        accept.accepted,
        "host rejected media session: {}",
        accept.reason.as_deref().unwrap_or("unknown")
    );

    let e2ee = match (client_kx, &accept.e2ee_x25519_pub_hex) {
        (Some(kx), Some(host_hex)) => {
            let host_pub = parse_x25519_hex(host_hex)?;
            Some(Arc::new(kx.complete(
                E2eeRole::Client,
                &host_pub,
                &hello.session_id,
            )?))
        }
        (Some(_), None) => anyhow::bail!("client requested E2EE but host omitted X25519 key"),
        _ => None,
    };

    Ok(NegotiatedMediaSession {
        connection,
        accept,
        e2ee,
    })
}

fn frame_header_aad(header: &VideoFrameHeader) -> [u8; VIDEO_FRAME_HEADER_LEN] {
    let mut normalized = *header;
    normalized.payload_len = 0;
    normalized.encode()
}

/// Sends one encoded video frame over a dedicated QUIC unidirectional stream (zero cross-frame HOL).
pub async fn send_video_frame(
    connection: &Connection,
    mut header: VideoFrameHeader,
    payload: &[u8],
    e2ee: Option<&E2eeSessionCipher>,
) -> Result<()> {
    let wire_payload: Vec<u8> = if let Some(cipher) = e2ee {
        header.flags |= FRAME_FLAG_ENCRYPTED;
        let aad = frame_header_aad(&header);
        cipher.seal(&aad, payload)?
    } else {
        header.flags &= !FRAME_FLAG_ENCRYPTED;
        payload.to_vec()
    };

    ensure!(
        wire_payload.len() <= MAX_VIDEO_FRAME_BYTES,
        "video frame exceeds 8 MiB bound"
    );
    header.payload_len = wire_payload.len() as u32;

    let mut uni = connection.open_uni().await?;
    uni.write_all(&header.encode()).await?;
    uni.write_all(&wire_payload).await?;
    uni.finish()?;
    Ok(())
}

/// Receives the next video frame from an incoming QUIC unidirectional stream.
pub async fn recv_video_frame(
    connection: &Connection,
    e2ee: Option<&E2eeSessionCipher>,
) -> Result<(VideoFrameHeader, Vec<u8>)> {
    let mut uni = connection.accept_uni().await?;
    let mut hdr_buf = [0u8; VIDEO_FRAME_HEADER_LEN];
    uni.read_exact(&mut hdr_buf)
        .await
        .context("reading 26-byte VideoFrameHeader")?;
    let header = VideoFrameHeader::decode(&hdr_buf).context("invalid VideoFrameHeader")?;
    let mut wire = vec![0u8; header.payload_len as usize];
    uni.read_exact(&mut wire)
        .await
        .context("reading video frame payload")?;

    let payload = match e2ee {
        Some(cipher) => {
            ensure!(
                (header.flags & FRAME_FLAG_ENCRYPTED) != 0,
                "rejected unauthenticated plaintext frame inside E2EE media session"
            );
            let aad = frame_header_aad(&header);
            cipher.open(&aad, &wire)?
        }
        None => {
            ensure!(
                (header.flags & FRAME_FLAG_ENCRYPTED) == 0,
                "received encrypted frame without active E2EE cipher"
            );
            wire
        }
    };
    Ok((header, payload))
}

/// Sends an input event, Opus audio frame, or clock-sync packet over RFC 9221 `QUIC DATAGRAM`.
pub fn send_datagram_packet(
    connection: &Connection,
    packet: &DatagramPacket,
    e2ee: Option<&E2eeSessionCipher>,
) -> Result<()> {
    let raw = packet.encode();
    let wire = if let Some(cipher) = e2ee {
        cipher.seal(E2EE_DATAGRAM_AAD, &raw)?
    } else {
        raw
    };
    connection
        .send_datagram(Bytes::from(wire))
        .context("sending QUIC media datagram")
}

/// Receives one input/audio/clock-sync packet from RFC 9221 `QUIC DATAGRAM`.
pub async fn recv_datagram_packet(
    connection: &Connection,
    e2ee: Option<&E2eeSessionCipher>,
) -> Result<DatagramPacket> {
    let wire = connection.read_datagram().await?;
    let raw = if let Some(cipher) = e2ee {
        cipher.open(E2EE_DATAGRAM_AAD, &wire)?
    } else {
        wire.to_vec()
    };
    DatagramPacket::decode(&raw).context("decoding binary DatagramPacket")
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};

    use kfr_protocol::extensions::media::{FRAME_FLAG_IDR, MEDIA_ALPN};
    use quinn::Endpoint;
    use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};

    use super::*;
    use crate::modules::lan_direct::{LanDirect, load_or_generate_identity};

    #[tokio::test]
    async fn single_quic_media_loopback_transfers_e2ee_video_input_and_opus_audio() {
        let dir = std::env::temp_dir().join(format!(
            "kfr-media-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let identity = load_or_generate_identity(&dir).unwrap();

        let mut server_tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(identity.cert_chain, identity.private_key)
        .unwrap();
        server_tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];

        let mut server_quic =
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(server_tls).unwrap()));
        server_quic.transport_config(media_transport_config());

        let server_ep =
            Endpoint::server(server_quic, SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let addr = server_ep.local_addr().unwrap();

        let host_task = tokio::spawn(async move {
            let incoming = server_ep.accept().await.unwrap();
            let conn = incoming.await.unwrap();
            let caps = HostMediaCapabilities {
                supported_codecs: vec![VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1],
                allow_chroma_444: true,
                allow_hdr10: true,
                native_width: 320,
                native_height: 200,
                max_fps: 24,
                audio_supported: true,
            };
            let session = accept_media_session(conn, &caps).await.unwrap();
            assert_eq!(session.accept.codec, VideoCodec::Hevc);
            assert_eq!(session.accept.chroma, ChromaFormat::Yuv444);

            // Send an E2EE-protected Annex-B HEVC IDR frame over a dedicated uni-stream
            let frame_hdr = VideoFrameHeader {
                frame_id: 1,
                pts_us: 1000,
                codec: VideoCodec::Hevc,
                flags: FRAME_FLAG_IDR,
                width: 320,
                height: 200,
                payload_len: 0,
            };
            let sample_annex_b = b"\x00\x00\x00\x01\x40\x01\x0c\x01\xff\xffHEVC-IDR-FRAME";
            send_video_frame(
                &session.connection,
                frame_hdr,
                sample_annex_b,
                session.e2ee.as_deref(),
            )
            .await
            .unwrap();

            // Send an Opus 48kHz stereo datagram
            let opus = DatagramPacket::OpusAudioFrame {
                seq: 1,
                timestamp_us: 20_000,
                payload: vec![0xFC, 0x11, 0x22, 0x33],
            };
            send_datagram_packet(&session.connection, &opus, session.e2ee.as_deref()).unwrap();

            // Receive mouse input datagram from client
            let input = recv_datagram_packet(&session.connection, session.e2ee.as_deref())
                .await
                .unwrap();
            assert_eq!(
                input,
                DatagramPacket::MouseAbs {
                    x_norm: 32768,
                    y_norm: 32768
                }
            );
            session.connection.closed().await;
        });

        // Client connects with TOFU pin verification
        let tofu = Arc::new(LanDirect::with_endpoint(addr, Some(identity.fingerprint)));
        let mut client_tls = tofu.client_config().unwrap();
        client_tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
        let mut client_quic =
            quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(client_tls).unwrap()));
        client_quic.transport_config(media_transport_config());

        let mut client_ep =
            Endpoint::client(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        client_ep.set_default_client_config(client_quic);
        let conn = client_ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();

        let hello = MediaHello {
            session_id: "media-sess-1".into(),
            supported_codecs: vec![VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1],
            allow_chroma_444: true,
            allow_hdr10: false,
            preferred_width: 2560,
            preferred_height: 1440,
            preferred_fps: 120,
            static_fps: 5,
            bitrate_kbps: 24_000,
            audio_opus_48k_stereo: true,
            e2ee_x25519_pub_hex: None,
            identity_pub_hex: None,
            identity_sig_hex: None,
        };
        let session = initiate_media_session(conn, hello, true).await.unwrap();
        assert!(session.e2ee.is_some());
        assert_eq!(session.accept.target_fps, 24);
        assert_eq!((session.accept.width, session.accept.height), (320, 200));

        let (hdr, payload) = recv_video_frame(&session.connection, session.e2ee.as_deref())
            .await
            .unwrap();
        assert_eq!(hdr.frame_id, 1);
        assert!(hdr.is_idr());
        assert_eq!(payload, b"\x00\x00\x00\x01\x40\x01\x0c\x01\xff\xffHEVC-IDR-FRAME");

        let audio = recv_datagram_packet(&session.connection, session.e2ee.as_deref())
            .await
            .unwrap();
        assert!(matches!(audio, DatagramPacket::OpusAudioFrame { seq: 1, .. }));

        send_datagram_packet(
            &session.connection,
            &DatagramPacket::MouseAbs {
                x_norm: 32768,
                y_norm: 32768,
            },
            session.e2ee.as_deref(),
        )
        .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        session.connection.close(0u8.into(), b"done");
        host_task.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
