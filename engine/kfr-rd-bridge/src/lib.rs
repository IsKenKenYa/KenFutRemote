mod api;
mod config;
mod diagnostics;
mod ffi;
mod input;
#[cfg(target_os = "macos")]
mod mac_video;
mod rpc;
mod session;
mod session_ui;

pub use ffi::*;

#[cfg(test)]
mod tests;

#[cfg(windows)]
pub fn load_windows_service_account() -> Result<(), &'static str> {
    api::sync_same_account_secret()
}
