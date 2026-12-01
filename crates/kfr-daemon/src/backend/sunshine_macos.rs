//! macOS M1 attaches to an independent Sunshine process. Upstream owns
//! ScreenCaptureKit capture, VideoToolbox encoding, and CGEvent/IOHID input.
//!
//! M2 can add a separate native, in-process backend without coupling capture
//! or input APIs to the M1 GameStream relay or changing this adapter.

use kfr_protocol::auth::DevicePlatform;

use super::{BackendError, HostPortFamily, HostStreamBackend, LoopbackHost};

pub struct SunshineMacosBackend {
    host: LoopbackHost,
}

impl SunshineMacosBackend {
    pub fn new(host: &str) -> Result<Self, BackendError> {
        Ok(Self {
            host: LoopbackHost::parse(host)?,
        })
    }
}

impl HostStreamBackend for SunshineMacosBackend {
    fn platform(&self) -> DevicePlatform {
        DevicePlatform::Macos
    }

    fn host(&self) -> LoopbackHost {
        self.host
    }

    fn ports(&self) -> HostPortFamily {
        HostPortFamily::default()
    }
}
