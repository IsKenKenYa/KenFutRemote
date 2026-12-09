//! Single-port (`:52888`) unified QUIC host, Ed25519 unattended pairing, and shared C ABI.

pub mod auth;
pub mod c_api;
pub mod client;
mod client_c_api;
pub mod host;
mod host_c_api;
pub mod media;
pub mod sidecar;
pub mod sidecar_ffi;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod wan_tests;
