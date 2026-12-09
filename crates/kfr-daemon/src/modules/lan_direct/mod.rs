//! Offline LAN Direct IP bootstrap over QUIC and TLS 1.3.

mod bootstrap;
pub mod identity;
mod pin_store;

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use kfr_auth::{hash_password, verify_password};
use ring::digest;
use rustls::client::{
    Resumption,
    danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
};
use thiserror::Error;

pub use bootstrap::{
    LAN_DIRECT_ALPN, LanDirectHostProfile, LanDirectServerConfig, bootstrap_lan_direct,
    serve_lan_direct, serve_lan_direct_with_sessions,
};
pub use identity::{PersistentTlsIdentity, default_identity_dir, load_identity_files, load_or_generate_identity};
pub use pin_store::{SpkiMismatch, TofuPinStore, parse_spki_fingerprint};

pub const LAN_DIRECT_PORT: u16 = kfr_protocol::DEFAULT_LAN_DIRECT_PORT;
pub type SpkiFingerprint = [u8; 32];

/// Hashes the certificate's DER SubjectPublicKeyInfo, including its algorithm.
pub fn spki_sha256(certificate: &CertificateDer<'_>) -> Result<SpkiFingerprint, TlsError> {
    let certificate = ParsedCertificate::try_from(certificate)?;
    let spki = certificate.subject_public_key_info();
    let mut fingerprint = [0; 32];
    fingerprint.copy_from_slice(digest::digest(&digest::SHA256, spki.as_ref()).as_ref());
    Ok(fingerprint)
}

/// One endpoint's trust-on-first-use record. The caller persists `pin()`
/// under `endpoint()` for future runs and surfaces a mismatch to the user.
#[derive(Debug)]
pub struct LanDirect {
    endpoint: SocketAddr,
    pin: Mutex<Option<SpkiFingerprint>>,
    mismatch: OnceLock<SpkiMismatch>,
    provider: Arc<CryptoProvider>,
}

impl LanDirect {
    pub fn new(ip: IpAddr, stored_pin: Option<SpkiFingerprint>) -> Self {
        Self::with_endpoint(SocketAddr::new(ip, LAN_DIRECT_PORT), stored_pin)
    }

    pub fn with_endpoint(endpoint: SocketAddr, stored_pin: Option<SpkiFingerprint>) -> Self {
        Self {
            endpoint,
            pin: Mutex::new(stored_pin),
            mismatch: OnceLock::new(),
            provider: Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        }
    }

    pub fn endpoint(&self) -> SocketAddr {
        self.endpoint
    }

    pub fn pin(&self) -> Result<Option<SpkiFingerprint>, TlsError> {
        Ok(*self
            .pin
            .lock()
            .map_err(|_| TlsError::General("LAN Direct pin store unavailable".into()))?)
    }

    /// Connect to `endpoint()` and use its IP address as the TLS server name.
    /// A pin is established only after the peer proves possession of its key.
    pub fn client_config(self: &Arc<Self>) -> Result<ClientConfig, TlsError> {
        let mut config = ClientConfig::builder_with_provider(Arc::clone(&self.provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(self.clone())
            .with_no_client_auth();
        config.resumption = Resumption::disabled();
        Ok(config)
    }

    fn check_fingerprint(
        &self,
        expected: SpkiFingerprint,
        presented: SpkiFingerprint,
    ) -> Result<(), TlsError> {
        if expected == presented {
            return Ok(());
        }
        // Keep the local verification failure when Quinn translates it to an alert.
        let _ = self.mismatch.set(SpkiMismatch {
            endpoint: self.endpoint,
            expected,
            presented,
        });
        Err(TlsError::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ))
    }
}

impl ServerCertVerifier for LanDirect {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if *server_name != ServerName::IpAddress(self.endpoint.ip().into()) {
            return Err(TlsError::InvalidCertificate(
                CertificateError::NotValidForName,
            ));
        }
        let fingerprint = spki_sha256(end_entity)?;
        if let Some(pin) = self.pin()? {
            self.check_fingerprint(pin, fingerprint)?;
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("LAN Direct requires TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let proof = verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )?;
        let fingerprint = spki_sha256(cert)?;
        let mut pin = self
            .pin
            .lock()
            .map_err(|_| TlsError::General("LAN Direct pin store unavailable".into()))?;
        // Recheck while holding the lock so simultaneous first connections
        // using different keys cannot both establish trust for one endpoint.
        self.check_fingerprint(*pin.get_or_insert(fingerprint), fingerprint)?;
        Ok(proof)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

const MAX_PASSCODE_FAILURES: u8 = 5;
const PASSCODE_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BootstrapError {
    #[error("passcode must contain exactly six ASCII digits")]
    InvalidPasscode,
    #[error("could not initialize the passcode verifier")]
    RandomUnavailable,
    #[error("incorrect passcode")]
    IncorrectPasscode,
    #[error("too many failed attempts; retry in {0:?}")]
    RateLimited(Duration),
    #[error("incoming remote assist is currently disabled by the host")]
    IncomingDisabled,
}

/// Use a single verifier for the listener so reconnecting cannot reset the
/// attempt counter. Verify passcodes received over the authenticated TLS stream.
pub struct BootstrapVerifier {
    expected: String,
    incoming_enabled: bool,
    failures: u8,
    window_started: Option<Instant>,
    locked_at: Option<Instant>,
}

impl BootstrapVerifier {
    pub fn new(passcode: &str) -> Result<Self, BootstrapError> {
        if passcode.len() != 6 || !passcode.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(BootstrapError::InvalidPasscode);
        }
        let expected = hash_password(passcode).map_err(|_| BootstrapError::RandomUnavailable)?;
        Ok(Self {
            expected,
            incoming_enabled: true,
            failures: 0,
            window_started: None,
            locked_at: None,
        })
    }

    pub fn is_incoming_enabled(&self) -> bool {
        self.incoming_enabled
    }

    pub fn set_incoming_enabled(&mut self, enabled: bool) {
        self.incoming_enabled = enabled;
    }

    /// Live-rotates the 6-digit passcode while preserving any active rate-limit lockout.
    pub fn rotate_passcode(&mut self, passcode: &str) -> Result<(), BootstrapError> {
        if passcode.len() != 6 || !passcode.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(BootstrapError::InvalidPasscode);
        }
        self.expected = hash_password(passcode).map_err(|_| BootstrapError::RandomUnavailable)?;
        Ok(())
    }

    /// Verifies the Argon2id PHC hash with a constant-time output comparison.
    /// Malformed and incorrect inputs consume the same attempt budget.
    pub fn verify(&mut self, passcode: &str) -> Result<(), BootstrapError> {
        self.verify_at(passcode, Instant::now())
    }

    fn verify_at(&mut self, passcode: &str, now: Instant) -> Result<(), BootstrapError> {
        if !self.incoming_enabled {
            return Err(BootstrapError::IncomingDisabled);
        }
        if let Some(locked_at) = self.locked_at {
            let elapsed = now.saturating_duration_since(locked_at);
            if elapsed < PASSCODE_WINDOW {
                return Err(BootstrapError::RateLimited(PASSCODE_WINDOW - elapsed));
            }
            self.locked_at = None;
            self.window_started = None;
            self.failures = 0;
        }
        if passcode.len() == 6 && verify_password(passcode, &self.expected) {
            self.window_started = None;
            self.failures = 0;
            return Ok(());
        }

        if self
            .window_started
            .is_none_or(|start| now.saturating_duration_since(start) >= PASSCODE_WINDOW)
        {
            self.window_started = Some(now);
            self.failures = 0;
        }
        self.failures += 1;
        if self.failures == MAX_PASSCODE_FAILURES {
            self.locked_at = Some(now);
        }
        Err(BootstrapError::IncorrectPasscode)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::net::Ipv4Addr;

    use rustls::pki_types::{PrivateKeyDer, pem::PemObject};
    use rustls::{ClientConnection, ProtocolVersion, ServerConfig, ServerConnection};

    use super::*;

    const CERTIFICATE: &[u8] =
        include_bytes!("../../../../kfr-server/tests/fixtures/localhost-test-cert.pem");
    const PRIVATE_KEY: &[u8] =
        include_bytes!("../../../../kfr-server/tests/fixtures/localhost-test-key.pem");
    const FINGERPRINT: SpkiFingerprint = [
        0x24, 0xd5, 0xa3, 0x4b, 0xdd, 0x29, 0x52, 0x30, 0xdf, 0xad, 0x86, 0x1e, 0x0b, 0xe0, 0xed,
        0xe6, 0xbe, 0xe8, 0x6b, 0xce, 0x7a, 0x7c, 0x58, 0x80, 0x4d, 0x7e, 0xa9, 0x0a, 0xae, 0x3c,
        0xa2, 0x5d,
    ];

    fn handshake(
        lan: &Arc<LanDirect>,
        version: &'static rustls::SupportedProtocolVersion,
    ) -> Result<(), TlsError> {
        let server_config = ServerConfig::builder_with_provider(lan.provider.clone())
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(CERTIFICATE).unwrap()],
                PrivateKeyDer::from_pem_slice(PRIVATE_KEY).unwrap(),
            )
            .unwrap();

        let mut server = ServerConnection::new(Arc::new(server_config)).unwrap();
        let mut client = ClientConnection::new(
            Arc::new(lan.client_config().unwrap()),
            ServerName::IpAddress(lan.endpoint().ip().into()),
        )
        .unwrap();
        while client.is_handshaking() || server.is_handshaking() {
            let mut traffic = Vec::new();
            if client.wants_write() {
                client.write_tls(&mut traffic).unwrap();
                server.read_tls(&mut Cursor::new(&traffic)).unwrap();
                server.process_new_packets()?;
            }
            if server.wants_write() {
                traffic.clear();
                server.write_tls(&mut traffic).unwrap();
                client.read_tls(&mut Cursor::new(&traffic)).unwrap();
                client.process_new_packets()?;
            }
            assert!(!traffic.is_empty());
        }
        assert_eq!(client.protocol_version(), Some(ProtocolVersion::TLSv1_3));
        Ok(())
    }

    #[test]
    fn fingerprints_der_spki_and_rejects_malformed_certificates() {
        let cert = CertificateDer::from_pem_slice(CERTIFICATE).unwrap();
        assert_eq!(spki_sha256(&cert).unwrap(), FINGERPRINT);
        assert_ne!(
            digest::digest(&digest::SHA256, cert.as_ref()).as_ref(),
            FINGERPRINT
        );
        assert!(spki_sha256(&CertificateDer::from(&[0x30, 0][..])).is_err());
    }

    #[test]
    fn tofu_pins_after_tls13_key_proof_and_rejects_key_changes() {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let lan = Arc::new(LanDirect::new(ip, None));
        assert_eq!(lan.endpoint(), SocketAddr::new(ip, 52_888));
        let cert = CertificateDer::from_pem_slice(CERTIFICATE).unwrap();
        let now = UnixTime::now();
        assert!(
            lan.verify_server_cert(&cert, &[], &ServerName::IpAddress(ip.into()), &[], now)
                .is_ok()
        );
        assert_eq!(lan.pin().unwrap(), None);
        assert!(matches!(
            lan.verify_server_cert(
                &cert,
                &[],
                &ServerName::IpAddress(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)).into()),
                &[],
                now
            ),
            Err(TlsError::InvalidCertificate(
                CertificateError::NotValidForName
            ))
        ));

        assert!(handshake(&lan, &rustls::version::TLS12).is_err());
        assert_eq!(lan.pin().unwrap(), None);
        handshake(&lan, &rustls::version::TLS13).unwrap();
        assert_eq!(lan.pin().unwrap(), Some(FINGERPRINT));

        let restored = Arc::new(LanDirect::with_endpoint(
            "127.0.0.1:50000".parse().unwrap(),
            lan.pin().unwrap(),
        ));
        handshake(&restored, &rustls::version::TLS13).unwrap();
        assert_eq!(restored.pin().unwrap(), Some(FINGERPRINT));

        let mismatch = Arc::new(LanDirect::new(ip, Some([42; 32])));
        assert!(matches!(
            handshake(&mismatch, &rustls::version::TLS13),
            Err(TlsError::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure
            ))
        ));
        assert_eq!(mismatch.pin().unwrap(), Some([42; 32]));
    }

    #[test]
    fn verifies_exact_six_digit_passcodes_with_leading_zero() {
        for malformed in [
            "12345",
            "1234567",
            "12e456",
            "１２３４５６",
            " 12345",
            "12345\n",
        ] {
            assert!(matches!(
                BootstrapVerifier::new(malformed),
                Err(BootstrapError::InvalidPasscode)
            ));
        }
        let mut verifier = BootstrapVerifier::new("001234").unwrap();
        assert_eq!(
            verifier.verify("01234"),
            Err(BootstrapError::IncorrectPasscode)
        );
        assert_eq!(
            verifier.verify("00123a"),
            Err(BootstrapError::IncorrectPasscode)
        );
        assert_eq!(
            verifier.verify("001235"),
            Err(BootstrapError::IncorrectPasscode)
        );
        assert_eq!(verifier.verify("001234"), Ok(()));
        assert_eq!(
            verifier.verify("001234 "),
            Err(BootstrapError::IncorrectPasscode)
        );
    }

    #[test]
    fn rate_limit_survives_correct_attempts_and_counts_invalid_input() {
        let mut verifier = BootstrapVerifier::new("123456").unwrap();
        let start = Instant::now();
        for attempt in 0..MAX_PASSCODE_FAILURES {
            let now = start + Duration::from_secs(u64::from(attempt));
            assert_eq!(
                verifier.verify_at("wrong", now),
                Err(BootstrapError::IncorrectPasscode)
            );
        }
        let last_failure = start + Duration::from_secs(u64::from(MAX_PASSCODE_FAILURES - 1));
        assert_eq!(
            verifier.verify_at("123456", last_failure),
            Err(BootstrapError::RateLimited(PASSCODE_WINDOW))
        );
        let eligible = last_failure + PASSCODE_WINDOW;
        assert_eq!(
            verifier.verify_at("123456", eligible - Duration::from_millis(1)),
            Err(BootstrapError::RateLimited(Duration::from_millis(1)))
        );
        assert_eq!(verifier.verify_at("123456", eligible), Ok(()));
        assert_eq!(
            verifier.verify_at("wrong", eligible),
            Err(BootstrapError::IncorrectPasscode)
        );
        assert_eq!(
            verifier.verify_at("wrong", eligible + PASSCODE_WINDOW),
            Err(BootstrapError::IncorrectPasscode)
        );
        assert_eq!(verifier.failures, 1);
    }
}
