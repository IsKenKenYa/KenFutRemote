//! M1 GameStream routes for an authenticated QUIC session. This module plans
//! the local destinations only; relay attachment, channel framing, and packet
//! forwarding are not wired up. The host's management API is never routed.

use std::net::SocketAddr;

use kfr_protocol::RELAY_SAFE_VIDEO_PACKET_SIZE;

use crate::backend::{HostPortFamily, HostStreamBackend, LoopbackHost};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameStreamChannel {
    Http,
    Https,
    Rtsp,
    Video,
    Control,
    Audio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuicCarrier {
    BidirectionalStream,
    Datagram { payload_ceiling: Option<u16> },
}

impl QuicCarrier {
    /// QUIC DATAGRAM payload budget, before accounting for any channel framing.
    pub fn datagram_limit(self, connection: &quinn::Connection) -> Option<usize> {
        let Self::Datagram { payload_ceiling } = self else {
            return None;
        };
        let max = connection.max_datagram_size()?;
        Some(payload_ceiling.map_or(max, |ceiling| max.min(usize::from(ceiling))))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeRoute {
    pub local_target: SocketAddr,
    pub carrier: QuicCarrier,
}

pub struct QuicBridge {
    host: LoopbackHost,
    ports: HostPortFamily,
}

impl QuicBridge {
    pub fn new(backend: &dyn HostStreamBackend) -> Self {
        Self {
            host: backend.host(),
            ports: backend.ports(),
        }
    }

    pub fn route(&self, channel: GameStreamChannel) -> Option<BridgeRoute> {
        use GameStreamChannel::*;
        use QuicCarrier::*;

        let media = Datagram {
            payload_ceiling: None,
        };
        let (port, carrier) = match channel {
            Http => (self.ports.http, BidirectionalStream),
            Https => (self.ports.https, BidirectionalStream),
            Rtsp => (self.ports.rtsp, BidirectionalStream),
            Video => (
                self.ports.video,
                Datagram {
                    payload_ceiling: Some(RELAY_SAFE_VIDEO_PACKET_SIZE),
                },
            ),
            Control => (self.ports.control, media),
            Audio => (self.ports.audio, media),
        };
        (port != self.ports.admin_https).then(|| BridgeRoute {
            local_target: self.host.addr(port),
            carrier,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::apollo::ApolloBackend;

    #[test]
    fn routes_only_gamestream_ports_over_the_expected_quic_carriers() {
        use GameStreamChannel::*;
        use QuicCarrier::*;

        let backend = ApolloBackend::new("127.0.0.1").unwrap();
        let bridge = QuicBridge::new(&backend);
        assert_eq!(backend.ports().admin_https, 47990);
        for (channel, port, carrier) in [
            (Http, 47989, BidirectionalStream),
            (Https, 47984, BidirectionalStream),
            (Rtsp, 48010, BidirectionalStream),
            (
                Video,
                47998,
                Datagram {
                    payload_ceiling: Some(1024),
                },
            ),
            (
                Control,
                47999,
                Datagram {
                    payload_ceiling: None,
                },
            ),
            (
                Audio,
                48000,
                Datagram {
                    payload_ceiling: None,
                },
            ),
        ] {
            let route = bridge.route(channel).unwrap();
            assert_eq!(route.local_target, LoopbackHost::IPV4.addr(port));
            assert_eq!(route.carrier, carrier);
        }
    }

    #[test]
    fn blocks_routes_to_the_admin_port() {
        let mut bridge = QuicBridge::new(&ApolloBackend::new("::1").unwrap());
        bridge.ports.https = bridge.ports.admin_https;
        assert_eq!(bridge.route(GameStreamChannel::Https), None);
    }
}
