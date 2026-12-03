use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

use anyhow::{Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use kfr_protocol::extensions::media::MEDIA_ALPN;
use quinn::{Connection, Endpoint, crypto::rustls::QuicClientConfig};
use rustls::client::Resumption;

use super::{PinnedSpkiVerifier, media_transport_config};

pub const RELAY_DATAGRAM_HEADER_LEN: usize = 9;
pub(crate) const INPUT_CHANNEL: u8 = 1;
pub(crate) const AUDIO_CHANNEL: u8 = 2;

#[derive(Clone)]
pub enum RelayTrust {
    Roots(Arc<rustls::RootCertStore>),
    PinnedSpki([u8; 32]),
}

pub struct RelayParams {
    pub addr: SocketAddr,
    pub ticket_id: String,
    pub trust: RelayTrust,
}

pub async fn attach_relay(
    relay: SocketAddr,
    ticket_id_hex: &str,
    trust: RelayTrust,
) -> Result<(Connection, u64)> {
    ensure!(
        ticket_id_hex.len() == 64 && ticket_id_hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "malformed relay ticket"
    );
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let server_name = match &trust {
        // 本地测试证书的 SAN 为 localhost；IP pin 路径使用实际地址。
        RelayTrust::Roots(_) if relay.ip().is_loopback() => "localhost".to_owned(),
        _ => relay.ip().to_string(),
    };
    let mut tls = match trust {
        RelayTrust::Roots(roots) => builder.with_root_certificates(roots).with_no_client_auth(),
        RelayTrust::PinnedSpki(expected_pin) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedSpkiVerifier {
                expected_ip: relay.ip(),
                expected_pin,
                provider,
            }))
            .with_no_client_auth(),
    };
    tls.resumption = Resumption::disabled();
    tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(media_transport_config());
    let local = match relay {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    };
    let mut endpoint = Endpoint::client(local)?;
    endpoint.set_default_client_config(config);
    let conn = endpoint.connect(relay, &server_name)?.await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(ticket_id_hex.as_bytes()).await?;
    send.finish()?;
    let raw = recv.read_to_end(8).await?;
    let tag = u64::from_be_bytes(raw.as_slice().try_into()?);
    Ok((conn, tag))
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
