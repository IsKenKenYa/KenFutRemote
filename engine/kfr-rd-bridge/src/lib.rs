mod api;
pub mod assembly;
mod config;
mod diagnostics;
mod ffi;
mod input;
#[cfg(target_os = "macos")]
mod mac_video;
pub mod multiproto;
mod rpc;
mod service;
mod session;
mod session_ui;

pub use ffi::*;

#[cfg(test)]
mod tests;

pub use service::initialize_host;
#[cfg(target_os = "macos")]
pub use service::{MACOS_AGENT_LABEL, MACOS_AGENT_PLIST};
