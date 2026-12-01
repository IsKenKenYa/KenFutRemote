//! Self-hosted device signaling, access control, and QUIC relay.

pub mod api;
pub mod auth;
pub mod extensions;
pub mod relay;
pub mod signal;
pub mod storage;

pub(crate) fn unix_now() -> i64 {
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs() as i64
}
