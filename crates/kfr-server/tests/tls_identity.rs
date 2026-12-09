use std::{
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::{Duration, SystemTime},
};

use hyper::{Request, StatusCode, client::conn::http1};
use hyper_util::rt::TokioIo;
use kfr_protocol::{extensions::media::MEDIA_ALPN, signal::PACKET_RELAY_ALPN};
use kfr_server::tls::{load_or_generate_admin_token, load_or_generate_auto_tls, load_pem_tls};
use rustls::{
    RootCertStore,
    client::{WebPkiServerVerifier, danger::ServerCertVerifier},
    pki_types::{CertificateDer, UnixTime, pem::PemObject},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpStream,
    process::Command,
    task::JoinSet,
    time::timeout,
};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let nonce = ring::rand::generate::<[u8; 16]>(&ring::rand::SystemRandom::new())
            .unwrap()
            .expose();
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("tls-{:032x}", u128::from_be_bytes(nonce)));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn auto_tls_persists_an_ed25519_identity_with_public_and_local_sans() {
    let dir = TestDir::new();
    let public = "192.0.2.4".parse::<IpAddr>().unwrap();
    let extra = ["2001:db8::4".parse().unwrap(), "0.0.0.0".parse().unwrap()];
    let identity = load_or_generate_auto_tls(&dir.0, Some(public), &extra).unwrap();
    let cert_path = dir.0.join("tls/kfrs-cert.pem");
    let key_path = dir.0.join("tls/kfrs-key.pem");
    let original_cert = fs::read(&cert_path).unwrap();
    let original_key = fs::read(&key_path).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from_pem_slice(&original_key).unwrap();
    ring::signature::Ed25519KeyPair::from_pkcs8(key.secret_pkcs8_der()).unwrap();
    let cert = CertificateDer::from_pem_slice(&original_cert).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let verifier = WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )
    .build()
    .unwrap();
    let now = UnixTime::since_unix_epoch(SystemTime::UNIX_EPOCH.elapsed().unwrap());
    for name in ["localhost", "127.0.0.1", "::1", "192.0.2.4", "2001:db8::4"] {
        verifier
            .verify_server_cert(&cert, &[], &name.try_into().unwrap(), &[], now)
            .unwrap();
    }
    for name in ["0.0.0.0", "192.0.2.5"] {
        assert!(
            verifier
                .verify_server_cert(&cert, &[], &name.try_into().unwrap(), &[], now)
                .is_err()
        );
    }
    let fingerprint = &identity.spki_sha256_hex;
    assert_eq!(fingerprint.len(), 64);
    assert!(
        fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    let same = load_or_generate_auto_tls(&dir.0, None, &[]).unwrap();
    assert_eq!(&same.spki_sha256_hex, fingerprint);
    let changed_ip = "192.0.2.5".parse().unwrap();
    let Err(error) = load_or_generate_auto_tls(&dir.0, Some(changed_ip), &[]) else {
        panic!("accepted a certificate for the previous public IP");
    };
    assert!(
        error
            .to_string()
            .contains("does not cover the configured public IP")
    );
    assert_eq!(
        &load_pem_tls(&cert_path, &key_path).unwrap().spki_sha256_hex,
        fingerprint
    );
    assert_eq!(fs::read(cert_path).unwrap(), original_cert);
    assert_eq!(fs::read(&key_path).unwrap(), original_key);
    #[cfg(unix)]
    assert_private(&key_path);
}

#[test]
fn partial_and_mismatched_identities_fail_fast() {
    let first = TestDir::new();
    let second = TestDir::new();
    load_or_generate_auto_tls(&first.0, None, &[]).unwrap();
    load_or_generate_auto_tls(&second.0, None, &[]).unwrap();
    let first_cert = first.0.join("tls/kfrs-cert.pem");
    let second_key = second.0.join("tls/kfrs-key.pem");
    assert!(load_pem_tls(&first_cert, &second_key).is_err());
    fs::remove_file(first_cert).unwrap();
    fs::remove_file(second_key).unwrap();
    for dir in [first, second] {
        let Err(error) = load_or_generate_auto_tls(&dir.0, None, &[]) else {
            panic!("accepted an incomplete TLS identity");
        };
        assert!(error.to_string().contains("incomplete TLS identity"));
    }
}

#[test]
fn concurrent_startup_uses_one_identity_and_admin_token() {
    let dir = TestDir::new();
    let start = std::sync::Barrier::new(8);
    let results = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    let identity = load_or_generate_auto_tls(&dir.0, None, &[]).unwrap();
                    let token = load_or_generate_admin_token(&dir.0).unwrap();
                    (identity.spki_sha256_hex, token)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(results.iter().all(|result| result == &results[0]));
    let token = &results[0].1;
    assert_eq!(token.len(), 64);
    assert!(
        token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    let token_path = dir.0.join("admin-token");
    assert_eq!(fs::read_to_string(&token_path).unwrap().trim(), token);
    #[cfg(unix)]
    assert_private(&token_path);
    fs::write(&token_path, "\n").unwrap();
    assert!(load_or_generate_admin_token(&dir.0).is_err());
}

#[test]
fn cli_rejects_incomplete_or_conflicting_tls_options() {
    for args in [
        vec!["--tls-cert", "cert.pem"],
        vec!["--tls-key", "key.pem"],
        vec![
            "--tls-auto",
            "--tls-cert",
            "cert.pem",
            "--tls-key",
            "key.pem",
        ],
    ] {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_kfrs"))
            .env_remove("KFR_TLS_AUTO")
            .env_remove("KFR_TLS_CERT")
            .env_remove("KFR_TLS_KEY")
            .arg("--dry-run")
            .args(args)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("--tls-"));
    }
}

#[tokio::test]
async fn auto_tls_cli_uses_one_identity_for_https_quic_and_derp() {
    let data = TestDir::new();
    let mut server = Command::new(env!("CARGO_BIN_EXE_kfrs"))
        .env_remove("KFR_ADMIN_TOKEN")
        .env_remove("KFR_TLS_CERT")
        .env_remove("KFR_TLS_KEY")
        .args([
            "--mode",
            "all",
            "--tls-auto",
            "--api-bind",
            "127.0.0.1:0",
            "--relay-bind",
            "127.0.0.1:0",
            "--relay-public-addr",
            "127.0.0.1:4433",
            "--derp-bind",
            "127.0.0.1:0",
            "--public-ip",
            "192.0.2.4",
            "--database-url",
            "sqlite::memory:",
            "--invite-code",
            "TEST_INVITE",
            "--data-dir",
        ])
        .arg(&data.0)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    timeout(Duration::from_secs(15), async {
        let mut stdout = BufReader::new(server.stdout.take().unwrap()).lines();
        let mut startup = String::new();
        let ports = loop {
            let line = stdout
                .next_line()
                .await
                .unwrap()
                .expect("startup box missing");
            startup.push_str(&line);
            if line.contains("Cloud firewall") {
                break line
                    .split_ascii_whitespace()
                    .filter_map(|word| word.trim_end_matches(',').parse::<u16>().ok())
                    .collect::<Vec<_>>();
            }
        };
        let [api_port, relay_port, derp_port] = ports[..] else {
            panic!("expected all three bound ports");
        };
        assert!(startup.contains("One-Click Client Access Info"));
        assert!(startup.contains(&format!("https://192.0.2.4:{api_port}")));
        assert!(startup.contains("TEST_INVITE"));
        let cert = CertificateDer::from_pem_file(data.0.join("tls/kfrs-cert.pem")).unwrap();
        let pin = kfr_core::store::encode_hex(&kfr_core::store::spki_sha256(&cert).unwrap());
        assert!(startup.contains(&pin));
        let token = fs::read_to_string(data.0.join("admin-token")).unwrap();
        assert!(startup.contains(&token));
        let mut roots = RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let addr = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        for (port, expected) in [
            (api_port, StatusCode::OK),
            (derp_port, StatusCode::NOT_FOUND),
        ] {
            let mut config = client.clone();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            let tcp = TcpStream::connect(addr(port)).await.unwrap();
            let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
                .connect("192.0.2.4".try_into().unwrap(), tcp)
                .await
                .unwrap();
            assert_eq!(tls.get_ref().1.peer_certificates().unwrap()[0], cert);
            let (mut requests, connection) = http1::handshake(TokioIo::new(tls)).await.unwrap();
            let mut connections = JoinSet::new();
            connections.spawn(connection);
            let request = Request::get("/api/v1/devices?user_id=example-user")
                .header("host", format!("192.0.2.4:{port}"))
                .header("authorization", format!("Bearer {token}"))
                .body(axum::body::Body::empty())
                .unwrap();
            assert_eq!(
                requests.send_request(request).await.unwrap().status(),
                expected
            );
        }

        let endpoint = quinn::Endpoint::client(addr(0)).unwrap();
        for protocol in [MEDIA_ALPN, PACKET_RELAY_ALPN] {
            let mut config = client.clone();
            config.alpn_protocols = vec![protocol.to_vec()];
            let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(config).unwrap();
            let config = quinn::ClientConfig::new(Arc::new(crypto));
            let connection = endpoint
                .connect_with(config, addr(relay_port), "localhost")
                .unwrap()
                .await
                .unwrap();
            let peer = connection
                .peer_identity()
                .unwrap()
                .downcast::<Vec<CertificateDer<'static>>>()
                .unwrap();
            assert_eq!(peer[0], cert);
        }
    })
    .await
    .unwrap();
    server.kill().await.unwrap();
    let access_info = Command::new(env!("CARGO_BIN_EXE_kfrs"))
        .env_remove("KFR_ADMIN_TOKEN")
        .env_remove("KFR_TLS_CERT")
        .env_remove("KFR_TLS_KEY")
        .args([
            "--show-access-info",
            "--tls-auto",
            "--public-ip",
            "192.0.2.4",
            "--derp-bind",
            "0.0.0.0:8443",
            "--data-dir",
        ])
        .arg(&data.0)
        .output()
        .await
        .unwrap();
    assert!(access_info.status.success());
    let stdout = String::from_utf8(access_info.stdout).unwrap();
    assert!(stdout.contains("https://192.0.2.4:4432"));
    assert!(stdout.contains("TCP 4432, UDP 4433, TCP 8443"));
    assert!(stdout.contains(&fs::read_to_string(data.0.join("admin-token")).unwrap()));
}

#[cfg(unix)]
fn assert_private(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;

    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
