use std::{path::PathBuf, sync::Arc, time::Duration};

use quinn::{ClientConfig, Connection, Endpoint, ServerConfig, TransportConfig};
use rustls::{
    RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::{net::UdpSocket, task::JoinSet, time::sleep};

use super::super::spki_sha256;

pub(super) fn test_cert_paths() -> (PathBuf, PathBuf, String) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cert = manifest.join("../kfr-server/tests/fixtures/localhost-test-cert.pem");
    let key = manifest.join("../kfr-server/tests/fixtures/localhost-test-key.pem");
    let chain = CertificateDer::pem_file_iter(&cert)
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    let fp = spki_sha256(&chain[0]).unwrap();
    let hex: String = fp.iter().map(|b| format!("{b:02x}")).collect();
    (cert, key, hex)
}

pub(super) async fn quic_loopback() -> (Endpoint, Endpoint, Connection, Connection) {
    let (host, client, host_conn, client_conn, _) = quic_loopback_with_delay(Duration::ZERO).await;
    (host, client, host_conn, client_conn)
}

pub(super) async fn quic_loopback_with_delay(
    delay: Duration,
) -> (Endpoint, Endpoint, Connection, Connection, JoinSet<()>) {
    let bind = "127.0.0.1:0".parse().unwrap();
    let (cert, key, _) = test_cert_paths();
    let cert = CertificateDer::from_pem_file(cert).unwrap();
    let key = PrivateKeyDer::from_pem_file(key).unwrap();
    let host = Endpoint::server(
        ServerConfig::with_single_cert(vec![cert.clone()], key).unwrap(),
        bind,
    )
    .unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert).unwrap();
    let mut cfg = ClientConfig::with_root_certificates(Arc::new(roots)).unwrap();
    let mut transport = TransportConfig::default();
    transport.stream_receive_window(64u8.into());
    cfg.transport_config(Arc::new(transport));
    let mut client = Endpoint::client(bind).unwrap();
    client.set_default_client_config(cfg);
    let host_addr = host.local_addr().unwrap();
    let mut proxy = JoinSet::new();
    let destination = if delay.is_zero() {
        host_addr
    } else {
        let socket = Arc::new(UdpSocket::bind(bind).await.unwrap());
        let proxy_addr = socket.local_addr().unwrap();
        let client_addr = client.local_addr().unwrap();
        proxy.spawn(async move {
            let mut buffer = [0; 65_536];
            let mut pending = JoinSet::new();
            loop {
                tokio::select! {
                    packet = socket.recv_from(&mut buffer) => {
                        let (len, source) = packet.unwrap();
                        let dest = if source == host_addr { client_addr } else { host_addr };
                        let packet = buffer[..len].to_vec();
                        let socket = Arc::clone(&socket);
                        pending.spawn(async move {
                            sleep(delay).await;
                            socket.send_to(&packet, dest).await.unwrap();
                        });
                    }
                    joined = pending.join_next(), if !pending.is_empty() => joined.unwrap().unwrap(),
                }
            }
        });
        proxy_addr
    };
    let connecting = client.connect(destination, "localhost").unwrap();
    let (host_conn, client_conn) =
        tokio::join!(async { host.accept().await.unwrap().await }, connecting);
    (host, client, host_conn.unwrap(), client_conn.unwrap(), proxy)
}
