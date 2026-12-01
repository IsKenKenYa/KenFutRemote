//! Loopback endpoints for the client-side GameStream relay bridge.

use std::net::{Ipv4Addr, SocketAddrV4};

pub use kfr_protocol::RELAY_SAFE_VIDEO_PACKET_SIZE;
use kfr_protocol::signal::TransportTier;

/// The client-facing port family; no host management endpoint is exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameStreamPorts {
    pub http_tcp: SocketAddrV4,
    pub https_tcp: SocketAddrV4,
    pub rtsp_tcp: SocketAddrV4,
    pub video_udp: SocketAddrV4,
    pub control_udp: SocketAddrV4,
    pub audio_udp: SocketAddrV4,
}

impl GameStreamPorts {
    pub const LOOPBACK: Self = Self {
        http_tcp: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47989),
        https_tcp: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47984),
        rtsp_tcp: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 48010),
        video_udp: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47998),
        control_udp: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47999),
        audio_udp: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 48000),
    };
}

/// Leave space for QUIC DATAGRAM encapsulation without changing other routes.
pub fn clamp_video_packet_size(tier: TransportTier, packet_size: u16) -> u16 {
    match tier {
        TransportTier::L2QuicRelay => packet_size.min(RELAY_SAFE_VIDEO_PACKET_SIZE),
        _ => packet_size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TransportTier::*;

    #[test]
    fn port_family_uses_only_ipv4_loopback() {
        let ports = GameStreamPorts::LOOPBACK;
        let endpoints = [
            ports.http_tcp,
            ports.https_tcp,
            ports.rtsp_tcp,
            ports.video_udp,
            ports.control_udp,
            ports.audio_udp,
        ];
        assert!(endpoints.iter().all(|addr| *addr.ip() == Ipv4Addr::LOCALHOST));
        assert_eq!(
            endpoints.map(|addr| addr.port()),
            [47989, 47984, 48010, 47998, 47999, 48000]
        );
    }

    #[test]
    fn only_quic_relay_caps_video_packets() {
        assert_eq!(clamp_video_packet_size(L2QuicRelay, 1400), 1024);
        assert_eq!(clamp_video_packet_size(L2QuicRelay, 1024), 1024);
        assert_eq!(clamp_video_packet_size(L2QuicRelay, 900), 900);
        assert_eq!(clamp_video_packet_size(L1DirectUdp, 1400), 1400);
        assert_eq!(clamp_video_packet_size(L3Tls443Fallback, 1400), 1400);
    }
}
