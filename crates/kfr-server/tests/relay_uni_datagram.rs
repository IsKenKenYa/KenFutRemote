use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use kfr_core::unified::media::relay::{
    RelayTrust, attach_relay, unwrap_relay_datagram, wrap_relay_datagram,
};
use kfr_protocol::{
    extensions::media::{DatagramPacket, MEDIA_ALPN, VIDEO_FRAME_HEADER_LEN, VideoFrameHeader},
    signal::{RelayPeerRole, RelayTicket},
    stream::VideoCodec,
};
use kfr_server::{relay, signal::RelayTickets};
use quinn::{Connection, Endpoint, ServerConfig, crypto::rustls::QuicServerConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

struct RelaySession {
    endpoint: Endpoint,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
    host: Connection,
    client: Connection,
    tag: u64,
}

impl RelaySession {
    async fn start(host_allows_streams: bool) -> Self {
        let (endpoint, trust) = relay_endpoint();
        let addr = endpoint.local_addr().unwrap();
        let tickets = RelayTickets::new(true);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let host_ticket = RelayTicket {
            ticket_id: "a1".repeat(32),
            session_id: "session".into(),
            tenant_id: "default".into(),
            host_device_id: "host".into(),
            client_device_id: "client".into(),
            requesting_user_id: "user".into(),
            role: RelayPeerRole::Host,
            allow_datagrams: true,
            allow_reliable_streams: host_allows_streams,
            max_bitrate_kbps: 20_000,
            expires_at_unix: now + 30,
        };
        let client_ticket = RelayTicket {
            ticket_id: "b2".repeat(32),
            role: RelayPeerRole::Client,
            allow_reliable_streams: true,
            ..host_ticket.clone()
        };
        tickets
            .insert_pair(&host_ticket, &client_ticket, false, now)
            .unwrap();
        let server = tokio::spawn(relay::serve_endpoint(endpoint.clone(), tickets, None));
        let ((host, tag), (client, client_tag)) = tokio::try_join!(
            attach_relay(addr, &host_ticket.ticket_id, trust.clone()),
            attach_relay(addr, &client_ticket.ticket_id, trust),
        )
        .unwrap();
        assert_eq!(tag, client_tag);
        Self {
            endpoint,
            server,
            host,
            client,
            tag,
        }
    }

    async fn close(self) {
        self.client.close(0u8.into(), b"test finished");
        self.host.close(0u8.into(), b"test finished");
        self.endpoint.close(0u8.into(), b"test finished");
        self.endpoint.wait_idle().await;
        self.server.await.unwrap().unwrap();
    }
}

fn relay_endpoint() -> (Endpoint, RelayTrust) {
    let cert =
        CertificateDer::from_pem_slice(include_bytes!("fixtures/localhost-test-cert.pem")).unwrap();
    let key =
        PrivateKeyDer::from_pem_slice(include_bytes!("fixtures/localhost-test-key.pem")).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)
    .unwrap();
    tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
    let config = ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).unwrap()));
    (
        relay::bind("127.0.0.1:0".parse().unwrap(), config).unwrap(),
        RelayTrust::Roots(Arc::new(roots)),
    )
}

#[tokio::test]
async fn relay_forwards_video_uni_streams_datagrams_and_stream_errors() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let session = RelaySession::start(true).await;
        let (host, client, tag) = (&session.host, &session.client, session.tag);
        let header = VideoFrameHeader {
            frame_id: 42,
            pts_us: 123_456,
            codec: VideoCodec::H264,
            flags: 0,
            width: 1280,
            height: 720,
            payload_len: 160 * 1024,
        };
        let payload = vec![0xAB; header.payload_len as usize];
        // 正常串流由 host 发送视频，中转的两个方向都需要通过验证。
        for (from, to) in [(client, host), (host, client)] {
            let mut send = from.open_uni().await.unwrap();
            send.write_all(&header.encode()).await.unwrap();
            send.write_all(&payload).await.unwrap();
            send.finish().unwrap();
            let mut recv = to.accept_uni().await.unwrap();
            let mut wire_header = [0; VIDEO_FRAME_HEADER_LEN];
            recv.read_exact(&mut wire_header).await.unwrap();
            assert_eq!(VideoFrameHeader::decode(&wire_header), Some(header));
            assert_eq!(recv.read_to_end(payload.len()).await.unwrap(), payload);
        }

        let mut send = client.open_uni().await.unwrap();
        send.write_all(b"start").await.unwrap();
        let mut recv = host.accept_uni().await.unwrap();
        let mut start = [0; 5];
        recv.read_exact(&mut start).await.unwrap();
        assert_eq!(&start, b"start");

        // 视频流尚未结束时，DATAGRAM 仍然可以双向传输。
        let mouse = DatagramPacket::MouseAbs {
            x_norm: 123,
            y_norm: 456,
        };
        let audio = DatagramPacket::OpusAudioFrame {
            seq: 1,
            timestamp_us: 456,
            payload: vec![1, 2, 3],
        };
        for (from, to, channel, packet) in [(client, host, 1, mouse), (host, client, 2, audio)] {
            from.send_datagram(wrap_relay_datagram(tag, channel, &packet.encode()))
                .unwrap();
            let raw = to.read_datagram().await.unwrap();
            let (actual_tag, actual_channel, bytes) = unwrap_relay_datagram(&raw).unwrap();
            assert_eq!((actual_tag, actual_channel), (tag, channel));
            assert_eq!(DatagramPacket::decode(bytes), Some(packet));
        }

        send.reset(37u8.into()).unwrap();
        assert_eq!(
            recv.read_chunk(8192, true).await.unwrap_err(),
            quinn::ReadError::Reset(37u8.into())
        );

        let mut send = host.open_uni().await.unwrap();
        send.write_all(b"start").await.unwrap();
        let mut recv = client.accept_uni().await.unwrap();
        recv.read_exact(&mut start).await.unwrap();
        recv.stop(38u8.into()).unwrap();
        assert_eq!(send.stopped().await.unwrap(), Some(38u8.into()));
        session.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn relay_rejects_uni_streams_when_either_ticket_disallows_reliable_streams() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let session = RelaySession::start(false).await;
        for from in [&session.host, &session.client] {
            let mut send = from.open_uni().await.unwrap();
            send.write_all(b"video").await.unwrap();
            assert_eq!(send.stopped().await.unwrap(), Some(1u8.into()));
        }
        session.close().await;
    })
    .await
    .unwrap();
}
