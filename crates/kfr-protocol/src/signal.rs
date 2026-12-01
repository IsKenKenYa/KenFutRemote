//! Signaling control messages, 3-tier transport selection, and short-lived relay tickets.

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

/// Role bound inside a short-lived relay ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayPeerRole {
    Host,
    Client,
}

/// Three-tier connectivity fallback order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportTier {
    /// L1: LAN / IPv6 / STUN / P2P native GameStream UDP direct path.
    L1DirectUdp,
    /// L2: Single-port QUIC relay (BBR + unreliable DATAGRAM for media, reliable streams for TCP).
    L2QuicRelay,
    /// L3: Standard TLS 443 relay fallback when UDP is blocked (M2+).
    L3Tls443Fallback,
}

/// Ephemeral Ed25519 authentication challenge for device presence registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthChallenge {
    pub device_id: String,
    pub nonce_hex: String,
    pub expires_at_unix: i64,
}

/// Short-lived ticket authorizing a host or client to attach to a QUIC relay session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayTicket {
    pub ticket_id: String,
    pub session_id: String,
    pub tenant_id: String,
    pub host_device_id: String,
    pub client_device_id: String,
    pub requesting_user_id: String,
    pub role: RelayPeerRole,
    pub allow_datagrams: bool,
    pub allow_reliable_streams: bool,
    pub max_bitrate_kbps: u32,
    pub expires_at_unix: i64,
}

impl RelayTicket {
    pub fn is_expired(&self, now_unix: i64) -> bool {
        now_unix >= self.expires_at_unix
    }
}

/// Signaling control messages exchanged between endpoints and `kfr-server`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignalMessage {
    RequestChallenge {
        device_id: String,
        public_key_ed25519: String,
    },
    ChallengeIssued(AuthChallenge),
    VerifyChallenge {
        device_id: String,
        nonce_hex: String,
        signature_ed25519_hex: String,
        lan_candidates: Vec<SocketAddr>,
    },
    SessionOffer {
        session_id: String,
        from_user_id: String,
        from_device_id: String,
        target_device_id: String,
        candidate_addrs: Vec<SocketAddr>,
    },
    SessionAnswer {
        session_id: String,
        accepted: bool,
        candidate_addrs: Vec<SocketAddr>,
        reject_reason: Option<String>,
    },
    RelayTicketIssued(RelayTicket),
}
