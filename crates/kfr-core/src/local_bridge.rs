//! Packet-size helpers for QUIC DATAGRAM relay encapsulation.

pub use kfr_protocol::RELAY_SAFE_VIDEO_PACKET_SIZE;
use kfr_protocol::signal::TransportTier;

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
    fn only_quic_relay_caps_video_packets() {
        assert_eq!(clamp_video_packet_size(L2QuicRelay, 1400), 1024);
        assert_eq!(clamp_video_packet_size(L2QuicRelay, 1024), 1024);
        assert_eq!(clamp_video_packet_size(L2QuicRelay, 900), 900);
        assert_eq!(clamp_video_packet_size(L1DirectUdp, 1400), 1400);
        assert_eq!(clamp_video_packet_size(L3Tls443Fallback, 1400), 1400);
    }
}
