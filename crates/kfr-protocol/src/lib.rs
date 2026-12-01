//! Shared wire protocol and domain contracts for KenFutRemote.
//!
//! M1 active backbone:
//! - [`auth`]: Multi-tenant user/device ownership and friend-sharing ACLs.
//! - [`signal`]: Device presence, Ed25519 challenge auth, P2P candidate exchange, and relay tickets.
//! - [`stream`]: Session handshake and runtime capture parameters.
//!
//! M2+ reserved modules live cleanly under [`extensions`].

pub mod auth;
pub mod extensions;
pub mod signal;
pub mod stream;

/// Outer protocol version.
pub const PROTOCOL_VERSION: u16 = 1;

/// Default local bootstrap port for offline LAN Direct IP mode (M2+).
pub const DEFAULT_LAN_DIRECT_PORT: u16 = 52888;

/// Safe GameStream video packet size ceiling when tunneled over QUIC DATAGRAM relay.
pub const RELAY_SAFE_VIDEO_PACKET_SIZE: u16 = 1024;
