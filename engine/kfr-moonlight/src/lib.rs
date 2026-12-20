mod identity;
mod session;
mod web;

use std::ffi::{CStr, c_char};

pub use identity::{ClientIdentity, HostCertificate};
pub use session::{
    AudioConfig, AudioEvent, GamepadEvent, MoonlightSession, SessionCallbacks, SessionSlot,
    VideoFrame,
};
pub use web::{LaunchResult, launch_desktop, pair_with_host};

pub const H264: i32 = 0x0001;
pub const H264_444: i32 = 0x0004;
pub const H265: i32 = 0x0100;
pub const H265_MAIN10: i32 = 0x0200;
pub const H265_444: i32 = 0x0400;
pub const H265_MAIN10_444: i32 = 0x0800;
pub const AV1_MAIN8: i32 = 0x1000;
pub const AV1_MAIN10: i32 = 0x2000;
pub const AV1_HIGH8_444: i32 = 0x4000;
pub const AV1_HIGH10_444: i32 = 0x8000;

#[derive(Clone)]
pub struct StreamConfig {
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bitrate_kbps: i32,
    pub hdr: bool,
    pub chroma_444: bool,
    pub virtual_display: bool,
    pub video_format_mask: i32,
    pub remote_input_aes_key: [u8; 16],
    pub remote_input_aes_iv: [u8; 16],
}

impl StreamConfig {
    pub fn new(width: i32, height: i32, fps: i32, bitrate_kbps: i32) -> Result<Self> {
        let mut key = [0; 16];
        let mut iv = [0; 16];
        openssl::rand::rand_bytes(&mut key)?;
        openssl::rand::rand_bytes(&mut iv[..4])?;
        Ok(Self {
            width,
            height,
            fps,
            bitrate_kbps,
            hdr: false,
            chroma_444: false,
            virtual_display: false,
            video_format_mask: H264 | H265,
            remote_input_aes_key: key,
            remote_input_aes_iv: iv,
        })
    }

    fn validate(&self) -> Result<()> {
        if !(1..=i32::from(i16::MAX)).contains(&self.width)
            || !(1..=i32::from(i16::MAX)).contains(&self.height)
            || self.fps <= 0
            || self.bitrate_kbps <= 0
            || self.video_format_mask == 0
            || self.remote_input_aes_iv[4..].iter().any(|byte| *byte != 0)
        {
            return Err(Error::Protocol("Invalid Moonlight stream configuration"));
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Moonlight connection cancelled")]
    Cancelled,
    #[error("{0}")]
    Protocol(&'static str),
    #[error("Moonlight {0} failed ({1})")]
    Native(&'static str, i32),
    #[error("{0}")]
    Pin(String),
    #[error("GameStream HTTP request failed")]
    Http(#[source] reqwest::Error),
    #[error("Moonlight config IO failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Moonlight certificate or key error: {0}")]
    Crypto(#[from] openssl::error::ErrorStack),
}

impl Error {
    fn http(error: reqwest::Error) -> Self {
        // /launch 的查询参数含会话密钥，不把 URL 保留在错误链里。
        Self::Http(error.without_url())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

unsafe extern "C" {
    fn LiGetLaunchUrlQueryParameters() -> *const c_char;
}

pub fn launch_url_query_parameters() -> &'static str {
    // C 库返回静态的 ASCII 参数字符串。
    unsafe { CStr::from_ptr(LiGetLaunchUrlQueryParameters()) }
        .to_str()
        .unwrap_or_default()
}
