use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use kfr_protocol::{
    extensions::media::MEDIA_ALPN,
    signal::{PACKET_RELAY_ALPN, PathCandidates, RelayPeerRole, RelayReady},
};
use quinn::{
    Connection, Endpoint, RecvStream, SendStream, TransportConfig, crypto::rustls::QuicClientConfig,
};
use rustls::{client::Resumption, pki_types::ServerName};
use spki::{
    AlgorithmIdentifierRef, ObjectIdentifier, SubjectPublicKeyInfoRef,
    der::{Encode, asn1::BitStringRef},
};

use crate::extensions::{
    magicsock::{LocalPath, MagicSock, PATH_MTU, PacketRelay},
    websocket::{DerpSocket, dial_origin, origin_host},
};

use super::{PinnedSpkiVerifier, base_media_transport_config, media_transport_config};

pub const RELAY_DATAGRAM_HEADER_LEN: usize = 9;
pub(crate) const INPUT_CHANNEL: u8 = 1;
pub(crate) const AUDIO_CHANNEL: u8 = 2;

#[derive(Clone)]
pub enum RelayTrust {
    Roots(Arc<rustls::RootCertStore>),
    PinnedSpki([u8; 32]),
}

pub struct RelayParams {
    pub addr: RelayAddress,
    pub ticket_id: String,
    pub trust: RelayTrust,
}

pub enum RelayAddress {
    Quic(SocketAddr),
    Derp(String),
}

pub(crate) struct MediaRelayLink {
    pub connection: Connection,
    pub relay_tag: Option<u64>,
    pub path: Option<OverlayPath>,
}

pub(crate) struct OverlayPath {
    pub socket: Arc<MagicSock>,
    stun_host: String,
    streams: (SendStream, RecvStream),
}

const PATH_MARKER: &[u8; 1] = b"P";
const MAX_PATH_OFFER_BYTES: usize = 2_048;
const STUN_AND_QUIC_RELAY_PORT: u16 = 4_433;
const OUTER_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

impl OverlayPath {
    pub(crate) async fn upgrade(self, connection: &Connection) -> Result<()> {
        let (mut send, mut recv) = self.streams;
        let mut psk = [0; 32];
        connection
            .export_keying_material(&mut psk, b"kfr-magicsock-wireguard-psk-v1", b"")
            .map_err(|_| anyhow::anyhow!("deriving WireGuard session key from QUIC"))?;
        let addresses =
            tokio::net::lookup_host((self.stun_host.as_str(), STUN_AND_QUIC_RELAY_PORT))
                .await?
                .take(4)
                .collect::<Vec<_>>();
        let local = LocalPath::discover(&addresses).await?;
        send.write_all(&serde_json::to_vec(&local.offer())?).await?;
        send.finish()?;
        let remote: PathCandidates =
            serde_json::from_slice(&recv.read_to_end(MAX_PATH_OFFER_BYTES).await?)?;
        if !remote.candidate_addrs.is_empty() {
            self.socket.upgrade(local, remote, Some(psk))?;
        }
        Ok(())
    }
}

async fn open_path_exchange(
    conn: &Connection,
    role: RelayPeerRole,
) -> Result<(SendStream, RecvStream)> {
    match role {
        RelayPeerRole::Host => {
            let (send, mut recv) = conn.accept_bi().await?;
            let mut marker = [0; PATH_MARKER.len()];
            recv.read_exact(&mut marker).await?;
            ensure!(&marker == PATH_MARKER, "missing MagicSock path stream");
            Ok((send, recv))
        }
        RelayPeerRole::Client => {
            let (mut send, recv) = conn.open_bi().await?;
            send.write_all(PATH_MARKER).await?;
            Ok((send, recv))
        }
    }
}

impl RelayParams {
    pub(crate) async fn connect_media(
        self,
        host_ed25519: Option<&str>,
        host_config: Option<quinn::ServerConfig>,
    ) -> Result<MediaRelayLink> {
        let origin = match self.addr {
            RelayAddress::Quic(addr) => {
                let (connection, tag) = attach_relay(addr, &self.ticket_id, self.trust).await?;
                return Ok(MediaRelayLink {
                    connection,
                    relay_tag: Some(tag),
                    path: None,
                });
            }
            RelayAddress::Derp(origin) => origin,
        };
        let (stun_host, _) = origin_host(&origin)?;
        let role = if host_config.is_some() {
            RelayPeerRole::Host
        } else {
            RelayPeerRole::Client
        };
        let relay = connect_packet_relay(&origin, &stun_host, self.trust, &self.ticket_id).await?;
        let socket = MagicSock::start(relay, role);
        let mut endpoint = socket.endpoint(host_config)?;
        let connection = if role == RelayPeerRole::Host {
            endpoint
                .accept()
                .await
                .ok_or_else(|| anyhow::anyhow!("DERP media endpoint closed"))?
                .await?
        } else {
            let expected_host =
                host_ed25519.ok_or_else(|| anyhow::anyhow!("missing DERP host identity"))?;
            let ip = socket.peer_addr().ip();
            endpoint.set_default_client_config(pinned_media_config(
                ip.into(),
                ed25519_spki_pin(expected_host)?,
                overlay_transport_config(),
            )?);
            endpoint
                .connect(socket.peer_addr(), &ip.to_string())?
                .await?
        };
        let streams = open_path_exchange(&connection, role).await?;
        Ok(MediaRelayLink {
            connection,
            relay_tag: None,
            path: Some(OverlayPath {
                socket,
                stun_host,
                streams,
            }),
        })
    }
}

async fn connect_packet_relay(
    origin: &str,
    hostname: &str,
    trust: RelayTrust,
    ticket: &str,
) -> Result<PacketRelay> {
    let quic = async {
        let relay = tokio::net::lookup_host((hostname, STUN_AND_QUIC_RELAY_PORT))
            .await?
            .next()
            .ok_or_else(|| anyhow::anyhow!("relay host has no UDP address"))?;
        connect_relay_quic(relay, hostname, trust.clone(), PACKET_RELAY_ALPN).await
    };
    let quic = tokio::time::timeout(OUTER_CONNECT_TIMEOUT, quic);
    let tcp = dial_origin(origin, trust.clone());
    tokio::pin!(quic, tcp);
    tokio::select! {
        biased;
        result = &mut quic => match result {
            Ok(Ok(connection)) => {
                redeem_packet_ticket(connection, ticket).await
            }
            _ => Ok(DerpSocket::redeem(origin, tcp.await?, ticket).await?.into()),
        },
        result = &mut tcp => match result {
            Ok(tls) => match DerpSocket::redeem(origin, tls, ticket).await {
                Ok(socket) => Ok(socket.into()),
                Err(error) if websocket_route_missing(&error) => {
                    // 此状态由路由返回，服务端没有兑换票据。
                    redeem_packet_ticket(quic.await??, ticket).await
                }
                Err(error) => Err(error),
            },
            Err(tcp_error) => {
                let connection = quic.await?.map_err(|quic_error| {
                    quic_error.context(format!("TCP relay handshake failed: {tcp_error}"))
                })?;
                redeem_packet_ticket(connection, ticket).await
            }
        },
    }
}

fn websocket_route_missing(error: &anyhow::Error) -> bool {
    use tokio_tungstenite::tungstenite::{Error, http::StatusCode};
    matches!(error.downcast_ref::<Error>(), Some(Error::Http(response))
        if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED))
}

fn ed25519_spki_pin(public: &str) -> Result<[u8; 32]> {
    let mut raw = [0; 32];
    hex::decode_to_slice(public, &mut raw)?;
    let spki = SubjectPublicKeyInfoRef {
        algorithm: AlgorithmIdentifierRef {
            oid: ObjectIdentifier::new("1.3.101.112")
                .map_err(|error| anyhow::anyhow!("invalid Ed25519 OID: {error}"))?,
            parameters: None,
        },
        subject_public_key: BitStringRef::from_bytes(&raw)?,
    };
    let mut pin = [0; 32];
    pin.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, &spki.to_der()?).as_ref());
    Ok(pin)
}

pub(crate) fn overlay_transport_config() -> Arc<TransportConfig> {
    let mut config = base_media_transport_config();
    config.initial_mtu(PATH_MTU).mtu_discovery_config(None);
    Arc::new(config)
}

pub(super) fn pinned_media_config(
    name: ServerName<'static>,
    pin: [u8; 32],
    transport: Arc<TransportConfig>,
) -> Result<quinn::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(PinnedSpkiVerifier {
        expected_name: name,
        expected_pin: pin,
        provider: provider.clone(),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.resumption = Resumption::disabled();
    tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(transport);
    Ok(config)
}

pub async fn attach_relay(
    relay: SocketAddr,
    ticket_id_hex: &str,
    trust: RelayTrust,
) -> Result<(Connection, u64)> {
    let server_name = match &trust {
        // 本地测试证书的 SAN 为 localhost；IP pin 路径使用实际地址。
        RelayTrust::Roots(_) if relay.ip().is_loopback() => "localhost".to_owned(),
        _ => relay.ip().to_string(),
    };
    let conn = connect_relay_quic(relay, &server_name, trust, MEDIA_ALPN).await?;
    let tag = redeem_quic_ticket(&conn, ticket_id_hex).await?;
    Ok((conn, tag))
}

async fn connect_relay_quic(
    relay: SocketAddr,
    server_name: &str,
    trust: RelayTrust,
    alpn: &[u8],
) -> Result<Connection> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let mut tls = match trust {
        RelayTrust::Roots(roots) => builder.with_root_certificates(roots).with_no_client_auth(),
        RelayTrust::PinnedSpki(expected_pin) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedSpkiVerifier {
                expected_name: ServerName::try_from(server_name.to_owned())?,
                expected_pin,
                provider,
            }))
            .with_no_client_auth(),
    };
    tls.resumption = Resumption::disabled();
    tls.alpn_protocols = vec![alpn.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(media_transport_config());
    let local = match relay {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    };
    let mut endpoint = Endpoint::client(local)?;
    endpoint.set_default_client_config(config);
    Ok(endpoint.connect(relay, server_name)?.await?)
}

async fn redeem_quic_ticket(conn: &Connection, ticket_id_hex: &str) -> Result<u64> {
    let raw = write_ticket(conn, ticket_id_hex)
        .await?
        .read_to_end(8)
        .await?;
    Ok(u64::from_be_bytes(raw.as_slice().try_into()?))
}

async fn redeem_packet_ticket(connection: Connection, ticket: &str) -> Result<PacketRelay> {
    let bytes = write_ticket(&connection, ticket)
        .await?
        .read_to_end(128)
        .await?;
    let ready: RelayReady = serde_json::from_slice(&bytes)?;
    Ok(PacketRelay::Quic {
        connection,
        peer_ip: ready.peer_ip,
    })
}

async fn write_ticket(conn: &Connection, ticket_id_hex: &str) -> Result<RecvStream> {
    ensure!(
        ticket_id_hex.len() == 64 && ticket_id_hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "malformed relay ticket"
    );
    let (mut send, recv) = conn.open_bi().await?;
    send.write_all(ticket_id_hex.as_bytes()).await?;
    send.finish()?;
    Ok(recv)
}

pub fn wrap_relay_datagram(tag: u64, channel: u8, payload: &[u8]) -> Bytes {
    let mut bytes = BytesMut::with_capacity(RELAY_DATAGRAM_HEADER_LEN + payload.len());
    bytes.put_u64(tag);
    bytes.put_u8(channel);
    bytes.extend_from_slice(payload);
    bytes.freeze()
}

pub fn unwrap_relay_datagram(bytes: &[u8]) -> Option<(u64, u8, &[u8])> {
    let tag = u64::from_be_bytes(*bytes.first_chunk::<8>()?);
    let channel = *bytes.get(8)?;
    if !matches!(channel, INPUT_CHANNEL | AUDIO_CHANNEL) {
        return None;
    }
    Some((tag, channel, &bytes[RELAY_DATAGRAM_HEADER_LEN..]))
}

pub(crate) fn media_datagram_payload(bytes: &[u8], tag: Option<u64>, channel: u8) -> Option<&[u8]> {
    if let Some(expected_tag) = tag {
        let (actual_tag, actual_channel, payload) = unwrap_relay_datagram(bytes)?;
        return (actual_tag == expected_tag && actual_channel == channel).then_some(payload);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_datagram_round_trip_and_truncated_headers() {
        let tag = 0x0102_0304_0506_0708;
        let bytes = wrap_relay_datagram(tag, INPUT_CHANNEL, b"media");
        assert_eq!(&bytes[..9], &[1, 2, 3, 4, 5, 6, 7, 8, 1]);
        assert_eq!(
            unwrap_relay_datagram(&bytes),
            Some((tag, INPUT_CHANNEL, &b"media"[..]))
        );
        for len in 0..RELAY_DATAGRAM_HEADER_LEN {
            assert_eq!(unwrap_relay_datagram(&bytes[..len]), None);
        }
        assert_eq!(
            unwrap_relay_datagram(&wrap_relay_datagram(tag, 0, b"media")),
            None
        );
    }

    #[test]
    fn media_datagram_payload_rejects_wrong_tag_and_channel() {
        let bytes = wrap_relay_datagram(7, AUDIO_CHANNEL, b"audio");
        assert_eq!(
            media_datagram_payload(&bytes, Some(7), AUDIO_CHANNEL),
            Some(&b"audio"[..])
        );
        assert_eq!(media_datagram_payload(&bytes, Some(8), AUDIO_CHANNEL), None);
        assert_eq!(media_datagram_payload(&bytes, Some(7), INPUT_CHANNEL), None);
        assert_eq!(
            media_datagram_payload(b"direct", None, AUDIO_CHANNEL),
            Some(&b"direct"[..])
        );
    }
}
