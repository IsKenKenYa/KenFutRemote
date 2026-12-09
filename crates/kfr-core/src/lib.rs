//! Shared client control plane and native stream boundary.

pub mod c_api;
pub mod diagnostics;
pub mod e2ee;
pub mod extensions;
pub mod local_ipc_client;
pub mod ffi;
pub mod local_bridge;
pub mod media_control;
pub mod policy;
pub mod session;
pub mod signaling;
pub mod store;
pub mod unified;
mod udp;
#[cfg(target_os = "windows")]
pub mod win_codec;
