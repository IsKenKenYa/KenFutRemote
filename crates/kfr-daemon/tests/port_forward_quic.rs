use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use kfr_core::extensions::port_forward::PortForwardError;
use kfr_daemon::modules::port_forward::{
    FORBIDDEN_ADMIN_PORT, PORT_FORWARD_ALPN, bind_local_listener, forward_tcp_over_quic,
    serve_port_forward_stream,
};
use kfr_protocol::extensions::sidecar::{PortForwardRule, PortForwardStatus};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use tokio::io::{self, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

fn endpoints() -> (Endpoint, Endpoint) {
    let cert = CertificateDer::from_pem_slice(include_bytes!(
        "../../kfr-server/tests/fixtures/localhost-test-cert.pem"
    ))
    .unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!(
        "../../kfr-server/tests/fixtures/localhost-test-key.pem"
    ))
    .unwrap();
    let mut server_tls = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    server_tls.alpn_protocols = vec![PORT_FORWARD_ALPN.to_vec()];
    let server_config =
        quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(server_tls).unwrap()));

    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let mut client_tls = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_tls.alpn_protocols = vec![PORT_FORWARD_ALPN.to_vec()];
    let client_config =
        quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(client_tls).unwrap()));

    let bind = (Ipv4Addr::LOCALHOST, 0).into();
    let server = Endpoint::server(server_config, bind).unwrap();
    let mut client = Endpoint::client(bind).unwrap();
    client.set_default_client_config(client_config);
    (server, client)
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

fn rule(local: SocketAddr, remote_port: u16) -> PortForwardRule {
    PortForwardRule {
        id: "echo".into(),
        local_bind: local.to_string(),
        remote_host: "127.0.0.1".into(),
        remote_port,
    }
}

async fn open_rule(connection: &Connection, rule: &PortForwardRule) -> (SendStream, RecvStream) {
    let (mut send, recv) = connection.open_bi().await.unwrap();
    let mut line = serde_json::to_vec(rule).unwrap();
    line.push(b'\n');
    send.write_all(&line).await.unwrap();
    (send, recv)
}

async fn request_status(connection: &Connection, rule: &PortForwardRule) -> PortForwardStatus {
    let (mut send, mut recv) = open_rule(connection, rule).await;
    send.finish().unwrap();
    serde_json::from_slice(&recv.read_to_end(8192).await.unwrap()).unwrap()
}

#[tokio::test]
async fn echoes_tcp_payload_and_counts_bytes_on_both_ends() {
    timeout(Duration::from_secs(15), async {
        let echo = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let local = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let rule = rule(
            local.local_addr().unwrap(),
            echo.local_addr().unwrap().port(),
        );
        let (server, client) = endpoints();
        let (server_conn, client_conn) = connect(&server, &client).await;
        let payload: Vec<_> = (0..200_123).map(|index| (index % 251) as u8).collect();
        let app = async {
            let stream = TcpStream::connect(local.local_addr().unwrap())
                .await
                .unwrap();
            let (mut read, mut write) = stream.into_split();
            tokio::join!(
                async {
                    write.write_all(&payload).await.unwrap();
                    write.shutdown().await.unwrap();
                },
                async {
                    let mut echoed = Vec::new();
                    read.read_to_end(&mut echoed).await.unwrap();
                    assert_eq!(echoed, payload);
                }
            );
        };
        let echo_task = async {
            let (stream, _) = echo.accept().await.unwrap();
            let (mut read, mut write) = stream.into_split();
            let count = io::copy(&mut read, &mut write).await.unwrap();
            write.shutdown().await.unwrap();
            count
        };
        let (server_counts, client_counts, echo_count, ()) = tokio::join!(
            serve_port_forward_stream(&server_conn, &[]),
            forward_tcp_over_quic(&client_conn, &rule, &local),
            echo_task,
            app,
        );
        assert_eq!(echo_count, payload.len() as u64);
        assert_eq!(server_counts.unwrap(), (echo_count, echo_count));
        assert_eq!(client_counts.unwrap(), (echo_count, echo_count));
    })
    .await
    .expect("port forward loopback timed out");
}

#[tokio::test]
async fn rejects_prohibited_ports_on_the_client_and_on_the_wire() {
    timeout(Duration::from_secs(15), async {
        let local = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let valid = rule(local.local_addr().unwrap(), 22);
        let (server, client) = endpoints();
        let (server_conn, client_conn) = connect(&server, &client).await;
        for (port, expected) in [
            (0, PortForwardError::ZeroPort),
            (FORBIDDEN_ADMIN_PORT, PortForwardError::ForbiddenAdminPort),
        ] {
            let invalid_rules = [
                PortForwardRule {
                    remote_port: port,
                    ..valid.clone()
                },
                PortForwardRule {
                    local_bind: format!("127.0.0.1:{port}"),
                    ..valid.clone()
                },
            ];
            let allowed_targets = [(Ipv4Addr::LOCALHOST, port).into()];
            for rule in invalid_rules {
                let rejected_bind = bind_local_listener(&rule).await.unwrap_err();
                assert_eq!(rejected_bind.downcast_ref(), Some(&expected));
                let rejected_forward = forward_tcp_over_quic(&client_conn, &rule, &local)
                    .await
                    .unwrap_err();
                assert_eq!(rejected_forward.downcast_ref(), Some(&expected));

                let (server_result, status) = tokio::join!(
                    serve_port_forward_stream(&server_conn, &allowed_targets),
                    request_status(&client_conn, &rule),
                );
                assert_eq!(server_result.unwrap_err().downcast_ref(), Some(&expected));
                assert_eq!(status.id, rule.id);
                assert!(!status.active);
                assert_eq!((status.bytes_tx, status.bytes_rx), (0, 0));
                assert_eq!(status.error, Some(expected.to_string()));
            }
        }
    })
    .await
    .expect("port forward rejection timed out");
}

#[tokio::test]
async fn rejects_oversized_headers_and_non_allowlisted_targets() {
    timeout(Duration::from_secs(5), async {
        let (server, client) = endpoints();
        let (server_conn, client_conn) = connect(&server, &client).await;
        let valid = rule((Ipv4Addr::LOCALHOST, 2222).into(), 22);
        let oversized = PortForwardRule {
            id: "x".repeat(4096),
            ..valid.clone()
        };
        let (_send, _recv) = open_rule(&client_conn, &oversized).await;
        let err = serve_port_forward_stream(&server_conn, &[])
            .await
            .unwrap_err();
        assert!(err.to_string().contains("oversized port forward frame"));

        let unapproved = PortForwardRule {
            remote_host: "192.0.2.1".into(),
            ..valid
        };
        let other_port = ["192.0.2.1:23".parse().unwrap()];
        let (server_result, status) = tokio::join!(
            serve_port_forward_stream(&server_conn, &other_port),
            request_status(&client_conn, &unapproved),
        );
        let error = server_result.unwrap_err().to_string();
        assert_eq!(error, "TCP target is not allowed");
        assert!(!status.active);
        assert_eq!(status.error.as_deref(), Some(error.as_str()));
    })
    .await
    .expect("port forward policy checks timed out");
}
