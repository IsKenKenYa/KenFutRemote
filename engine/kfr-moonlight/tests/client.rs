use kfr_moonlight::{ClientIdentity, Error, launch_url_query_parameters, pair_with_host};
use openssl::x509::X509;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{Duration, timeout},
};

#[test]
fn concurrent_clients_reload_the_same_private_rsa_identity() {
    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let (first, second) = std::thread::scope(|tasks| {
        let create = || ClientIdentity::load_or_create(directory.path()).unwrap();
        let first = tasks.spawn(create);
        let second = tasks.spawn(create);
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(first.unique_id(), second.unique_id());
    assert_eq!(first.certificate_pem(), second.certificate_pem());
    assert_eq!(hex::decode(first.unique_id()).unwrap().len(), 8);
    let cert = X509::from_pem(first.certificate_pem().as_bytes()).unwrap();
    let public_key = cert.public_key().unwrap();
    assert_eq!(public_key.bits(), 2048);
    assert!(cert.verify(&public_key).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = directory
            .path()
            .join("moonlight/client-identity.json")
            .metadata()
            .unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(launch_url_query_parameters(), "&corever=1");
}

#[tokio::test]
async fn native_pairing_stops_before_pin_when_serverinfo_is_invalid() {
    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let identity = ClientIdentity::load_or_create(directory.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut request)
            .await
            .unwrap();
        assert!(request.starts_with("GET /serverinfo?"));
        assert!(request.contains(&format!("uniqueid={}", identity.unique_id())));
        let body = "<root status_code=\"200\"><appversion>invalid</appversion></root>";
        stream
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    };
    let pair = pair_with_host(
        "127.0.0.1",
        port,
        port,
        "Test client",
        &identity,
        |_| async { panic!("invalid serverinfo must not ask for a PIN") },
    );
    let ((), result) = timeout(Duration::from_secs(10), async {
        tokio::join!(server, pair)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Native("pairing", _))));
}
