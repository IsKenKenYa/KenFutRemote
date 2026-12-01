//! Loopback-only contracts for independent streaming hosts.

pub mod apollo;
pub mod sunshine_macos;

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use async_trait::async_trait;
use kfr_protocol::auth::DevicePlatform;
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

/// The local TCP and UDP ports used by the streaming process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostPortFamily {
    pub http: u16,
    pub https: u16,
    pub admin_https: u16,
    pub rtsp: u16,
    pub video: u16,
    pub control: u16,
    pub audio: u16,
}

impl Default for HostPortFamily {
    fn default() -> Self {
        Self {
            http: 47989,
            https: 47984,
            admin_https: 47990,
            rtsp: 48010,
            video: 47998,
            control: 47999,
            audio: 48000,
        }
    }
}

/// A validated local destination. `localhost` is normalized without a DNS lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopbackHost(IpAddr);

impl LoopbackHost {
    pub const IPV4: Self = Self(IpAddr::V4(Ipv4Addr::LOCALHOST));

    /// Accepts `127.0.0.1`, bare `::1`, or `localhost` (IPv4).
    pub fn parse(host: &str) -> Result<Self, BackendError> {
        match host {
            "127.0.0.1" => Ok(Self::IPV4),
            "::1" => Ok(Self(IpAddr::V6(Ipv6Addr::LOCALHOST))),
            name if name.eq_ignore_ascii_case("localhost") => Ok(Self::IPV4),
            _ => Err(BackendError::NonLoopbackHost),
        }
    }

    pub fn addr(self, port: u16) -> SocketAddr {
        SocketAddr::new(self.0, port)
    }
}

/// Short-lived pairing credentials. Deliver only to the authorized client over an
/// authenticated, encrypted channel. The upstream process enforces one-time use.
pub struct OtpGrant {
    otp: String,
    passphrase: String,
    expires_at: Instant,
}

impl OtpGrant {
    pub fn otp(&self) -> &str {
        &self.otp
    }

    pub fn passphrase(&self) -> &str {
        &self.passphrase
    }

    pub fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }
}

impl fmt::Debug for OtpGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OtpGrant")
            .field("otp", &"[redacted]")
            .field("passphrase", &"[redacted]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("host must be 127.0.0.1, ::1, or localhost")]
    NonLoopbackHost,
    #[error("streaming host is not ready at {addr}: {source}")]
    HostNotReady { addr: SocketAddr, source: io::Error },
    #[error("this streaming backend uses standard PIN pairing, not OTP")]
    OtpUnsupported,
    #[error("no Apollo admin client is configured")]
    OtpUnavailable,
    #[error("the OTP slot is occupied")]
    OtpBusy,
    #[error("could not generate a pairing passphrase")]
    OtpRandomness,
    #[error("could not encode the admin request")]
    AdminEncoding,
    #[error("local admin POST {0} failed")]
    AdminTransport(&'static str),
    #[error("local admin POST {0} timed out")]
    AdminTimeout(&'static str),
    #[error("local admin POST {path} returned HTTP {status}")]
    AdminRejected { path: &'static str, status: u16 },
    #[error("local admin POST {0} returned an invalid or unsuccessful reply")]
    AdminResponse(&'static str),
}

#[async_trait]
pub trait HostStreamBackend: Send + Sync {
    fn platform(&self) -> DevicePlatform;
    fn host(&self) -> LoopbackHost;
    fn ports(&self) -> HostPortFamily;

    /// Checks the externally managed host's TCP listener; does not start or stop it.
    async fn check_ready(&self) -> Result<(), BackendError> {
        let addr = self.host().addr(self.ports().http);
        timeout(Duration::from_secs(2), TcpStream::connect(addr))
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
            .map(|_| ())
            .map_err(|source| BackendError::HostNotReady { addr, source })
    }

    /// Issues pairing credentials only after the caller has authorized the peer.
    async fn issue_otp(&self, _device_name: &str) -> Result<OtpGrant, BackendError> {
        Err(BackendError::OtpUnsupported)
    }
}
