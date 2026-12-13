use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    time::Duration,
};

use kfr_moonlight::{ClientIdentity, Error, HostCertificate, StreamConfig, launch_desktop};
use openssl::{
    pkey::PKey,
    ssl::{SslAcceptor, SslMethod, SslVerifyMode},
    x509::X509,
};
use reqwest::Url;

#[tokio::test]
async fn desktop_launch_uses_pinned_tls_client_identity_and_real_c_extension_query() {
    let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let client = ClientIdentity::load_or_create(&root.path().join("client")).unwrap();
    let host_root = root.path().join("host");
    let host = ClientIdentity::load_or_create(&host_root).unwrap();
    let certificate = X509::from_pem(host.certificate_pem().as_bytes()).unwrap();
    let credentials: serde_json::Value = serde_json::from_slice(
        &fs::read(host_root.join("moonlight/client-identity.json")).unwrap(),
    )
    .unwrap();
    let key = PKey::private_key_from_pem(credentials["private_key"].as_str().unwrap().as_bytes())
        .unwrap();
    let client_certificate = X509::from_pem(client.certificate_pem().as_bytes()).unwrap();
    let mut acceptor = SslAcceptor::mozilla_intermediate(SslMethod::tls_server()).unwrap();
    acceptor.set_private_key(&key).unwrap();
    acceptor.set_certificate(&certificate).unwrap();
    acceptor.set_verify(SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT);
    acceptor
        .set_session_id_context(b"kfr-moonlight-launch")
        .unwrap();
    acceptor
        .cert_store_mut()
        .add_cert(client_certificate)
        .unwrap();
    let acceptor = acceptor.build();
    let cert_file = root.path().join("host.pem");
    fs::write(&cert_file, host.certificate_pem()).unwrap();
    let client = client.with_host_certificate(HostCertificate::load(&cert_file).unwrap());

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::task::spawn_blocking(move || {
        for (path, body) in [
            (
                "/serverinfo",
                "<root status_code=\"200\"><appversion>7.1.431.0</appversion><ServerCodecModeSupport>1</ServerCodecModeSupport><PairStatus>1</PairStatus><currentgame>0</currentgame></root>",
            ),
            (
                "/applist",
                "<root status_code=\"200\"><App><AppTitle>Other</AppTitle><ID>25</ID></App><App><AppTitle>Desktop</AppTitle><ID>42</ID></App></root>",
            ),
            (
                "/launch",
                "<root status_code=\"503\" status_message=\"Display unavailable\"><gamesession>0</gamesession></root>",
            ),
        ] {
            let deadline = std::time::Instant::now() + Duration::from_secs(4);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("{path}: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut tls = acceptor.accept(socket).unwrap();
            assert!(tls.ssl().peer_certificate().is_some());
            let mut reader = BufReader::new(&mut tls);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request = line.split_ascii_whitespace().nth(1).unwrap();
            let url = Url::parse(&format!("https://example.test{request}")).unwrap();
            assert_eq!(url.path(), path);
            if path == "/launch" {
                let args: HashMap<_, _> = url.query_pairs().collect();
                for (key, value) in [
                    ("appid", "42"),
                    ("mode", "1920x1080x60"),
                    ("bitrate", "20000"),
                    ("rikey", "abababababababababababababababab"),
                    ("rikeyid", "16909060"),
                    ("hdrMode", "1"),
                    ("virtualDisplay", "1"),
                    ("corever", "1"),
                ] {
                    assert_eq!(args[key], value);
                }
            }
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            write!(
                tls,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let mut config = StreamConfig::new(1920, 1080, 60, 20_000).unwrap();
    config.remote_input_aes_key = [0xab; 16];
    config.remote_input_aes_iv[..4].copy_from_slice(&[1, 2, 3, 4]);
    config.hdr = true;
    config.virtual_display = true;
    let result = launch_desktop("127.0.0.1", port, &client, &config).await;
    server.await.unwrap();
    assert!(matches!(result, Err(Error::Native("host response", 503))));
}
