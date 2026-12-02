use std::fs;

use rustls::pki_types::pem::PemObject;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::*;
use crate::modules::lan_direct::{SpkiMismatch, TofuPinStore};

const CERT: &[u8] =
    include_bytes!("../../../../../kfr-server/tests/fixtures/localhost-test-cert.pem");
const KEY: &[u8] =
    include_bytes!("../../../../../kfr-server/tests/fixtures/localhost-test-key.pem");
const ALTERNATE_IDENTITY: &[u8] =
    include_bytes!("../../../../tests/fixtures/lan-direct-alternate-test-identity.pem");
const PASSCODE: &str = "001234";
const TIMEOUT: Duration = Duration::from_secs(5);

struct Server {
    addr: SocketAddr,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Server {
    fn start(bind: SocketAddr, cert: &[u8], key: &[u8]) -> Self {
        let cert = CertificateDer::from_pem_slice(cert).unwrap();
        let key = PrivateKeyDer::from_pem_slice(key).unwrap();
        let config = LanDirectServerConfig::new(vec![cert], key).unwrap();
        let endpoint = Endpoint::server(config.quic, bind).unwrap();
        let addr = endpoint.local_addr().unwrap();
        let host = LanDirectHostProfile {
            display_name: "Loopback host".into(),
            platform: DevicePlatform::Windows,
            gamestream_port: 47989,
        };
        let verifier = Arc::new(Mutex::new(BootstrapVerifier::new(PASSCODE).unwrap()));
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(serve_endpoint(
            endpoint,
            config.fingerprint,
            host,
            verifier,
            None,
            async {
                let _ = signal.await;
            },
        ));
        Self {
            addr,
            shutdown,
            task,
        }
    }

    fn loopback() -> Self {
        Self::start((Ipv4Addr::LOCALHOST, 0).into(), CERT, KEY)
    }

    async fn stop(self) {
        self.shutdown.send(()).unwrap();
        timeout(TIMEOUT, self.task).await.unwrap().unwrap();
    }
}

fn request(passcode: &str) -> LanBootstrapRequest {
    LanBootstrapRequest {
        passcode: passcode.into(),
        client_device_id: "loopback-client".into(),
        client_platform: DevicePlatform::Macos,
        client_display_name: None,
        client_ed25519_pub_hex: None,
        pair_permanently: false,
        auth_timestamp_unix: None,
        auth_nonce_hex: None,
        auth_signature_hex: None,
    }
}

#[tokio::test]
async fn first_connection_establishes_tofu_and_accepts_passcode() {
    let server = Server::loopback();
    let (response, pin) = bootstrap_lan_direct(server.addr, None, &request(PASSCODE), TIMEOUT)
        .await
        .unwrap();
    assert!(response.accepted);
    assert_eq!(response.reason, None);
    assert_eq!(response.host_display_name, "Loopback host");
    assert_eq!(response.host_platform, DevicePlatform::Windows);
    assert_eq!(response.gamestream_port, 47989);
    assert_eq!(
        response.spki_sha256_hex,
        "24d5a34bdd295230dfad861e0be0ede6bee86bce7a7c58804d7ea90aae3ca25d"
    );
    assert_eq!(response.spki_sha256_hex, encode_hex(&pin));
    let id = response.session_id.unwrap();
    assert_eq!(id.len(), 32);
    assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    server.stop().await;
}

#[tokio::test]
async fn reconnect_accepts_matching_pin_from_disk() {
    let server = Server::loopback();
    let (first, pin) = bootstrap_lan_direct(server.addr, None, &request(PASSCODE), TIMEOUT)
        .await
        .unwrap();

    let suffix = rand::generate::<[u8; 16]>(&rand::SystemRandom::new())
        .unwrap()
        .expose();
    let path = std::env::temp_dir().join(format!("kfr-lan-pins-{}.json", encode_hex(&suffix)));
    let mut pins = TofuPinStore::load(&path).unwrap();
    assert_eq!(pins.pin(server.addr), None);
    pins.record(server.addr, pin).unwrap();
    pins.save(&path).unwrap();
    let mut pins = TofuPinStore::load(&path).unwrap();
    let wire: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({server.addr.to_string(): first.spki_sha256_hex})
    );
    fs::remove_file(&path).unwrap();

    assert_eq!(
        pins.record(server.addr, [0; 32]),
        Err(SpkiMismatch {
            endpoint: server.addr,
            expected: pin,
            presented: [0; 32],
        })
    );
    let (second, reconnected_pin) = bootstrap_lan_direct(
        server.addr,
        pins.pin(server.addr),
        &request(PASSCODE),
        TIMEOUT,
    )
    .await
    .unwrap();
    assert!(second.accepted);
    assert_eq!(pin, reconnected_pin);
    assert_ne!(first.session_id, second.session_id);
    server.stop().await;
}

#[tokio::test]
async fn reconnect_rejects_changed_server_key_during_tls() {
    let original = Server::loopback();
    let (_, pin) = bootstrap_lan_direct(original.addr, None, &request(PASSCODE), TIMEOUT)
        .await
        .unwrap();
    let addr = original.addr;
    original.stop().await;
    let replacement = Server::start(addr, ALTERNATE_IDENTITY, ALTERNATE_IDENTITY);
    let error = bootstrap_lan_direct(addr, Some(pin), &request(PASSCODE), TIMEOUT)
        .await
        .unwrap_err();
    let changed_cert = CertificateDer::from_pem_slice(ALTERNATE_IDENTITY).unwrap();
    assert_eq!(
        error.downcast_ref::<SpkiMismatch>(),
        Some(&SpkiMismatch {
            endpoint: addr,
            expected: pin,
            presented: spki_sha256(&changed_cert).unwrap(),
        })
    );
    replacement.stop().await;
}

#[tokio::test]
async fn five_bad_passcodes_lock_out_even_a_correct_reconnect() {
    let server = Server::loopback();
    for _ in 0..5 {
        let (response, _) = bootstrap_lan_direct(server.addr, None, &request("001235"), TIMEOUT)
            .await
            .unwrap();
        assert!(!response.accepted);
        assert_eq!(response.reason.as_deref(), Some("incorrect_passcode"));
        assert_eq!(response.session_id, None);
    }
    let (response, _) = bootstrap_lan_direct(server.addr, None, &request(PASSCODE), TIMEOUT)
        .await
        .unwrap();
    assert!(!response.accepted);
    assert_eq!(response.reason.as_deref(), Some("rate_limited"));
    assert_eq!(response.session_id, None);
    server.stop().await;
}

#[tokio::test]
async fn listener_rejects_oversized_json_on_the_wire() {
    let server = Server::loopback();
    let verifier = Arc::new(LanDirect::with_endpoint(server.addr, None));
    let mut tls = verifier.client_config().unwrap();
    tls.alpn_protocols = vec![LAN_DIRECT_ALPN.to_vec()];
    let mut endpoint = Endpoint::client((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(
        QuicClientConfig::try_from(tls).unwrap(),
    )));
    timeout(TIMEOUT, async {
        let connection = endpoint
            .connect(server.addr, "127.0.0.1")
            .unwrap()
            .await
            .unwrap();
        let (mut send, mut recv) = connection.open_bi().await.unwrap();
        let mut request = serde_json::to_vec(&request(PASSCODE)).unwrap();
        request.resize(MAX_BOOTSTRAP_BYTES + 1, b' ');
        send.write_all(&request).await.unwrap();
        let _ = send.finish();
        assert!(
            recv.read_to_end(MAX_BOOTSTRAP_BYTES)
                .await
                .unwrap_or_default()
                .is_empty()
        );
    })
    .await
    .unwrap();
    server.stop().await;
}
