//! Windows M1 adapter for an independently managed Apollo process.

use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use async_trait::async_trait;
use kfr_protocol::auth::DevicePlatform;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout};

use super::{BackendError, HostPortFamily, HostStreamBackend, LoopbackHost, OtpGrant};

const LOGIN_PATH: &str = "/api/login";
const OTP_PATH: &str = "/api/otp";
const ADMIN_TIMEOUT: Duration = Duration::from_secs(5);
const OTP_TTL: Duration = Duration::from_secs(180);

/// Local HTTPS transport boundary. Implementations must connect only to `addr`,
/// verify the configured Apollo TLS identity, and never follow redirects, retry a
/// POST, or log credentials. The M1 daemon does not install a transport itself.
#[async_trait]
pub trait ApolloAdminTransport: Send + Sync {
    async fn post_json(
        &self,
        addr: SocketAddr,
        path: &'static str,
        body: &[u8],
        cookie: Option<&str>,
    ) -> io::Result<ApolloAdminResponse>;
}

/// HTTPS response fields used by the login and OTP APIs. May contain secrets.
pub struct ApolloAdminResponse {
    pub status: u16,
    /// Raw `Set-Cookie` header for `auth`, if present.
    pub set_cookie: Option<String>,
    pub body: Vec<u8>,
}

struct AdminClient {
    transport: Box<dyn ApolloAdminTransport>,
    username: String,
    password: String,
}

impl AdminClient {
    async fn post(
        &self,
        addr: SocketAddr,
        path: &'static str,
        body: &impl Serialize,
        cookie: Option<&str>,
    ) -> Result<ApolloAdminResponse, BackendError> {
        let body = serde_json::to_vec(body).map_err(|_| BackendError::AdminEncoding)?;
        let reply = timeout(
            ADMIN_TIMEOUT,
            self.transport.post_json(addr, path, &body, cookie),
        )
        .await
        .map_err(|_| BackendError::AdminTimeout(path))?
        .map_err(|_| BackendError::AdminTransport(path))?;
        if !(200..300).contains(&reply.status) {
            return Err(BackendError::AdminRejected {
                path,
                status: reply.status,
            });
        }
        Ok(reply)
    }
}

pub struct ApolloBackend {
    host: LoopbackHost,
    admin: Option<AdminClient>,
    // Serialize login and OTP issuance. The deadline survives a failed or cancelled POST.
    otp_slot: Mutex<Option<Instant>>,
}

impl ApolloBackend {
    /// Attach to the Apollo instance on the validated loopback host.
    pub fn new(admin_host: &str) -> Result<Self, BackendError> {
        Ok(Self {
            host: LoopbackHost::parse(admin_host)?,
            admin: None,
            otp_slot: Mutex::new(None),
        })
    }

    /// Enable OTP for this instance. Use one issuer per Apollo process, which has
    /// a single upstream slot shared with any other admin clients.
    pub fn with_admin(
        mut self,
        transport: impl ApolloAdminTransport + 'static,
        username: String,
        password: String,
    ) -> Self {
        self.admin = Some(AdminClient {
            transport: Box::new(transport),
            username,
            password,
        });
        self
    }
}

#[derive(Serialize)]
struct Login<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IssueOtp<'a> {
    passphrase: &'a str,
    device_name: &'a str,
}

#[derive(Deserialize)]
struct IssuedOtp {
    otp: String,
    status: bool,
}

fn auth_cookie(reply: &ApolloAdminResponse) -> Result<&str, BackendError> {
    reply
        .set_cookie
        .as_deref()
        .and_then(|header| header.split(';').next())
        .filter(|pair| {
            pair.strip_prefix("auth=").is_some_and(|value| {
                !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        })
        .ok_or(BackendError::AdminResponse(LOGIN_PATH))
}

fn generate_passphrase() -> Result<String, BackendError> {
    let mut random = [0u8; 32];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut random)
        .map_err(|_| BackendError::OtpRandomness)?;
    let mut passphrase = String::with_capacity(random.len() * 2);
    for byte in random {
        write!(passphrase, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(passphrase)
}

#[async_trait]
impl HostStreamBackend for ApolloBackend {
    fn platform(&self) -> DevicePlatform {
        DevicePlatform::Windows
    }

    fn host(&self) -> LoopbackHost {
        self.host
    }

    fn ports(&self) -> HostPortFamily {
        HostPortFamily::default()
    }

    async fn issue_otp(&self, device_name: &str) -> Result<OtpGrant, BackendError> {
        let admin = self.admin.as_ref().ok_or(BackendError::OtpUnavailable)?;
        let mut slot = self
            .otp_slot
            .try_lock()
            .map_err(|_| BackendError::OtpBusy)?;
        if slot.is_some_and(|until| Instant::now() < until) {
            return Err(BackendError::OtpBusy);
        }

        let passphrase = generate_passphrase()?;
        let addr = self.host.addr(self.ports().admin_https);
        let login = admin
            .post(
                addr,
                LOGIN_PATH,
                &Login {
                    username: &admin.username,
                    password: &admin.password,
                },
                None,
            )
            .await?;
        let cookie = auth_cookie(&login)?;

        let expires_at = Instant::now() + OTP_TTL;
        // If the reply is lost, the upstream OTP may still have been created.
        *slot = Some(expires_at + ADMIN_TIMEOUT);
        let reply = admin
            .post(
                addr,
                OTP_PATH,
                &IssueOtp {
                    passphrase: &passphrase,
                    device_name,
                },
                Some(cookie),
            )
            .await?;
        let issued: IssuedOtp = serde_json::from_slice(&reply.body)
            .map_err(|_| BackendError::AdminResponse(OTP_PATH))?;
        if !issued.status
            || issued.otp.len() != 4
            || !issued.otp.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(BackendError::AdminResponse(OTP_PATH));
        }

        // Keep the local slot until the upstream OTP is guaranteed to expire.
        *slot = Some(Instant::now() + OTP_TTL);
        Ok(OtpGrant {
            otp: issued.otp,
            passphrase,
            expires_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use tokio::sync::Notify;

    use super::*;

    #[test]
    fn admin_hosts_are_exact_loopback_names() {
        for host in ["127.0.0.1", "::1", "localhost", "LOCALHOST"] {
            let backend = ApolloBackend::new(host).unwrap();
            assert!(backend.host().addr(47990).ip().is_loopback());
        }
        for host in [
            "0.0.0.0",
            "127.0.0.2",
            "localhost.example",
            "127.0.0.1:80",
            " localhost",
            "8.8.8.8",
        ] {
            assert!(matches!(
                ApolloBackend::new(host),
                Err(BackendError::NonLoopbackHost)
            ));
        }
    }

    #[derive(Clone, Default)]
    struct FakeAdmin {
        calls: Arc<Mutex<Vec<&'static str>>>,
        otp_entered: Option<Arc<Notify>>,
        reject_login: bool,
    }

    #[async_trait]
    impl ApolloAdminTransport for FakeAdmin {
        async fn post_json(
            &self,
            addr: SocketAddr,
            path: &'static str,
            body: &[u8],
            cookie: Option<&str>,
        ) -> io::Result<ApolloAdminResponse> {
            assert_eq!(addr, "[::1]:47990".parse().unwrap());
            self.calls.lock().unwrap().push(path);
            let body: Value = serde_json::from_slice(body).unwrap();
            match path {
                LOGIN_PATH => {
                    assert_eq!(cookie, None);
                    assert_eq!(body, json!({"username": "admin", "password": "test"}));
                    Ok(ApolloAdminResponse {
                        status: if self.reject_login { 401 } else { 200 },
                        set_cookie: Some("auth=TestCookie; Secure; Path=/".into()),
                        body: vec![],
                    })
                }
                OTP_PATH => {
                    assert_eq!(cookie, Some("auth=TestCookie"));
                    assert_eq!(body["deviceName"], "test client");
                    assert_eq!(body["passphrase"].as_str().unwrap().len(), 64);
                    if let Some(entered) = &self.otp_entered {
                        entered.notify_one();
                        return pending().await;
                    }
                    Ok(ApolloAdminResponse {
                        status: 200,
                        set_cookie: None,
                        body: br#"{"status":true,"otp":"0123"}"#.to_vec(),
                    })
                }
                _ => panic!("unexpected endpoint"),
            }
        }
    }

    fn backend(admin: FakeAdmin) -> ApolloBackend {
        ApolloBackend::new("::1")
            .unwrap()
            .with_admin(admin, "admin".into(), "test".into())
    }

    #[tokio::test]
    async fn logs_in_then_issues_a_redacted_grant_and_keeps_the_slot() {
        let admin = FakeAdmin::default();
        let backend = backend(admin.clone());
        let grant = backend.issue_otp("test client").await.unwrap();
        assert_eq!(grant.otp(), "0123");
        assert!(!grant.is_expired());
        assert!(grant.expires_at() <= Instant::now() + OTP_TTL);
        let debug = format!("{grant:?}");
        assert!(debug.contains("[redacted]"));
        assert!(!debug.contains("\"0123\""));
        assert!(!debug.contains(grant.passphrase()));
        assert!(matches!(
            backend.issue_otp("test client").await,
            Err(BackendError::OtpBusy)
        ));
        assert_eq!(*admin.calls.lock().unwrap(), [LOGIN_PATH, OTP_PATH]);

        *backend.otp_slot.lock().await = Some(Instant::now());
        assert!(backend.issue_otp("test client").await.is_ok());
    }

    #[tokio::test]
    async fn cancelled_otp_post_keeps_the_slot_and_blocks_concurrent_issue() {
        let otp_entered = Arc::new(Notify::new());
        let backend = Arc::new(backend(FakeAdmin {
            otp_entered: Some(otp_entered.clone()),
            ..FakeAdmin::default()
        }));
        let worker = tokio::spawn({
            let backend = backend.clone();
            async move { backend.issue_otp("test client").await }
        });
        timeout(ADMIN_TIMEOUT, otp_entered.notified())
            .await
            .unwrap();
        assert!(matches!(
            backend.issue_otp("test client").await,
            Err(BackendError::OtpBusy)
        ));
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        assert!(matches!(
            backend.issue_otp("test client").await,
            Err(BackendError::OtpBusy)
        ));
    }

    #[tokio::test]
    async fn rejected_login_does_not_post_otp_or_reserve_the_slot() {
        let admin = FakeAdmin {
            reject_login: true,
            ..FakeAdmin::default()
        };
        let backend = backend(admin.clone());
        for _ in 0..2 {
            assert!(matches!(
                backend.issue_otp("test client").await,
                Err(BackendError::AdminRejected {
                    path: LOGIN_PATH,
                    status: 401
                })
            ));
        }
        assert_eq!(*admin.calls.lock().unwrap(), [LOGIN_PATH, LOGIN_PATH]);
    }
}
