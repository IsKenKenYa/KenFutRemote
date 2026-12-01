use std::collections::HashMap;
use std::fs::{self, File};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kfr_core::extensions::file_transfer::crc32;
use kfr_daemon::modules::clipboard::{Sidecar, client_endpoint, server_endpoint};
use kfr_protocol::extensions::sidecar::{FileOfferDescriptor, FileOfferList, FileTransferResume};
use quinn::{Connection, Endpoint};
use ring::rand::{SystemRandom, generate};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

const TOKEN: &str = "loopback-sidecar-session";
const FILE_ID: u64 = 7;

fn endpoints() -> (Endpoint, Endpoint) {
    let cert = CertificateDer::from_pem_slice(include_bytes!(
        "../../kfr-server/tests/fixtures/localhost-test-cert.pem"
    ))
    .unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!(
        "../../kfr-server/tests/fixtures/localhost-test-key.pem"
    ))
    .unwrap();
    let server = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let client = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let bind = (Ipv4Addr::LOCALHOST, 0).into();
    (
        server_endpoint(bind, server).unwrap(),
        client_endpoint(bind, client).unwrap(),
    )
}

async fn connect(server: &Endpoint, client: &Endpoint) -> (Connection, Connection) {
    tokio::join!(
        async { server.accept().await.unwrap().await.unwrap() },
        async {
            client
                .connect(server.local_addr().unwrap(), "localhost")
                .unwrap()
                .await
                .unwrap()
        }
    )
}

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let suffix = generate::<[u8; 8]>(&SystemRandom::new()).unwrap().expose();
        let path =
            std::env::temp_dir().join(format!("kfr-sidecar-{:016x}", u64::from_ne_bytes(suffix)));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn resumes_interrupted_file_over_a_new_quic_connection() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = TestDirectory::new();
        let source = dir.0.join("source");
        let destination = dir.0.join("destination");
        let bytes: Vec<u8> = (0..8 * 65_536 + 53)
            .map(|index: usize| (index ^ (index >> 8) ^ (index >> 16)) as u8)
            .collect();
        fs::write(&source, &bytes).unwrap();
        let mut output = File::create_new(&destination).unwrap();

        let sender = Arc::new(Sidecar::new(TOKEN.into()).unwrap());
        let receiver = Arc::new(Sidecar::new(TOKEN.into()).unwrap());
        let (server, client) = endpoints();
        let (server_conn, client_conn) = connect(&server, &client).await;
        let send_task = tokio::spawn({
            let sidecar = sender.clone();
            let conn = server_conn.clone();
            async move { sidecar.serve(&conn).await.unwrap() }
        });
        let recv_task = tokio::spawn({
            let sidecar = receiver.clone();
            let conn = client_conn.clone();
            async move { sidecar.serve(&conn).await.unwrap() }
        });

        let offer = FileOfferList {
            session_token: TOKEN.into(),
            revision: 1,
            files: vec![FileOfferDescriptor {
                file_id: FILE_ID,
                relative_path: "reports/payload.bin".into(),
                size_bytes: bytes.len() as u64,
                mime: None,
            }],
        };
        sender
            .publish(
                &server_conn,
                offer.clone(),
                HashMap::from([(FILE_ID, source)]),
            )
            .await
            .unwrap();
        assert_eq!(receiver.remote_offer(), Some(offer));
        assert_eq!(output.metadata().unwrap().len(), 0);
        let mut file = receiver.pull(&client_conn, FILE_ID).await.unwrap().unwrap();
        let chunk_size = u64::from(file.checkpoint().descriptor.chunk_size);
        assert_eq!(file.checkpoint().descriptor.pull.attempt_id, 1);
        for chunk in 0..4 {
            assert_eq!(
                file.receive_chunk(&mut output).await.unwrap(),
                Some(chunk * chunk_size)
            );
        }

        client_conn.close(0u8.into(), b"interrupt test pull");
        assert!(file.receive_chunk(&mut output).await.is_err());
        let checkpoint = file.checkpoint();
        assert_eq!(checkpoint.bitmap, [0b0000_1111, 0]);
        output.sync_all().unwrap();
        let saved_checkpoint = serde_json::to_vec(&checkpoint).unwrap();
        drop(file);
        drop(output);
        send_task.await.unwrap();
        recv_task.await.unwrap();

        let (server_conn, client_conn) = connect(&server, &client).await;
        let send_task = tokio::spawn({
            let conn = server_conn;
            let sidecar = sender;
            async move { sidecar.serve(&conn).await.unwrap() }
        });
        let checkpoint: FileTransferResume = serde_json::from_slice(&saved_checkpoint).unwrap();
        let mut stale = checkpoint.clone();
        stale.descriptor.pull.attempt_id += 1;
        assert!(receiver.resume(&client_conn, stale).await.is_err());
        let mut output = File::options().write(true).open(&destination).unwrap();
        let mut resumed = receiver
            .resume(&client_conn, checkpoint.clone())
            .await
            .unwrap();
        assert!(receiver.resume(&client_conn, checkpoint).await.is_err());
        for chunk in 4..9 {
            assert_eq!(
                resumed.receive_chunk(&mut output).await.unwrap(),
                Some(chunk * chunk_size)
            );
        }
        assert_eq!(resumed.receive_chunk(&mut output).await.unwrap(), None);
        assert_eq!(resumed.checkpoint().bitmap, [0xff, 1]);
        assert!(
            receiver
                .pull(&client_conn, FILE_ID)
                .await
                .unwrap()
                .is_none()
        );
        let received = fs::read(&destination).unwrap();
        assert_eq!(crc32(&received), crc32(&bytes));
        assert_eq!(received, bytes);

        client_conn.close(0u8.into(), b"test finished");
        send_task.await.unwrap();
    })
    .await
    .expect("Sidecar loopback timed out");
}
