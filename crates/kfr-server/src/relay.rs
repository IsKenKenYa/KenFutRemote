//! Single-port QUIC relay. DATAGRAM forwarding never awaits stream I/O or send capacity.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use quinn::{
    Connection, Endpoint, Incoming, RecvStream, SendStream, ServerConfig, TransportConfig,
    congestion::BbrConfig,
};
use thiserror::Error;
use tokio::{sync::oneshot, time::timeout};

use crate::{
    signal::{RelayGrant, RelayTickets, decode_hex},
    storage::ServerStorage,
    unix_now,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayDatagramFrame {
    pub session_tag: u64,
    pub channel: u8,
    pub payload: Bytes,
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("relay datagram is missing its nine-byte header")]
pub struct ShortDatagram;

impl RelayDatagramFrame {
    pub const HEADER_LEN: usize = 9;

    pub fn encode(&self) -> Bytes {
        let mut bytes = BytesMut::with_capacity(Self::HEADER_LEN + self.payload.len());
        bytes.put_u64(self.session_tag);
        bytes.put_u8(self.channel);
        bytes.extend_from_slice(&self.payload);
        bytes.freeze()
    }

    pub fn decode(bytes: Bytes) -> std::result::Result<Self, ShortDatagram> {
        let (session_tag, channel) = Self::header(&bytes)?;
        Ok(Self {
            session_tag,
            channel,
            payload: bytes.slice(Self::HEADER_LEN..),
        })
    }

    fn header(bytes: &[u8]) -> std::result::Result<(u64, u8), ShortDatagram> {
        let tag = bytes.first_chunk::<8>().ok_or(ShortDatagram)?;
        let channel = *bytes.get(8).ok_or(ShortDatagram)?;
        Ok((u64::from_be_bytes(*tag), channel))
    }
}

pub fn bbr_transport_config() -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport
        .congestion_controller_factory(Arc::new(BbrConfig::default()))
        .max_concurrent_uni_streams(0u8.into())
        .max_concurrent_bidi_streams(16u8.into())
        .datagram_receive_buffer_size(Some(256 * 1024))
        .datagram_send_buffer_size(256 * 1024);
    transport
}

/// Accepts a 64-byte ticket ID on the first bidirectional stream (terminated by FIN).
/// When both roles are attached, each receives the same eight-byte big-endian
/// session tag on its auth stream. Later bidi streams are bridged independently.
pub async fn serve(
    bind: SocketAddr,
    mut config: ServerConfig,
    tickets: RelayTickets,
    storage: Option<Arc<dyn ServerStorage>>,
) -> Result<()> {
    config.transport_config(Arc::new(bbr_transport_config()));
    let endpoint = Endpoint::server(config, bind).context("binding QUIC relay endpoint")?;
    tracing::info!(addr = %endpoint.local_addr()?, "QUIC relay listening");
    let waiting: Waiting = Arc::default();
    while let Some(incoming) = endpoint.accept().await {
        let (tickets, waiting, storage) = (tickets.clone(), waiting.clone(), storage.clone());
        tokio::spawn(async move {
            if let Err(error) = attach(incoming, tickets, waiting, storage).await {
                tracing::debug!(%error, "QUIC relay connection ended");
            }
        });
    }
    Ok(())
}

struct Peer {
    connection: Connection,
    auth: SendStream,
    grant: RelayGrant,
}

type Waiting = Arc<Mutex<HashMap<u64, (RelayGrant, oneshot::Sender<Peer>)>>>;

async fn attach(
    incoming: Incoming,
    tickets: RelayTickets,
    waiting: Waiting,
    storage: Option<Arc<dyn ServerStorage>>,
) -> Result<()> {
    let (connection, auth, grant) = timeout(Duration::from_secs(5), async {
        let connection = incoming.await?;
        let (auth, mut recv) = connection.accept_bi().await?;
        let id = recv.read_to_end(64).await?;
        let id = std::str::from_utf8(&id)?;
        ensure!(decode_hex::<32>(id).is_some(), "malformed relay ticket");
        let grant = tickets
            .take(id, unix_now())
            .context("expired, used, or unknown relay ticket")?;
        Ok::<_, anyhow::Error>((connection, auth, grant))
    })
    .await
    .context("relay authentication timed out")??;

    let tag = grant.session_tag;
    let ticket = &grant.ticket;
    let mut peer = Peer {
        connection: connection.clone(),
        auth,
        grant: grant.clone(),
    };
    let other = {
        let mut waiting = waiting.lock().unwrap();
        if let Some((first, sender)) = waiting.get(&tag) {
            let first = &first.ticket;
            ensure!(
                first.role != ticket.role
                    && first.session_id == ticket.session_id
                    && first.tenant_id == ticket.tenant_id
                    && first.host_device_id == ticket.host_device_id
                    && first.client_device_id == ticket.client_device_id
                    && first.requesting_user_id == ticket.requesting_user_id
                    && !first.is_expired(unix_now()),
                "relay ticket does not match waiting peer"
            );
            ensure!(!sender.is_closed(), "relay peer disconnected");
            let (_, sender) = waiting.remove(&tag).unwrap();
            sender
                .send(peer)
                .map_err(|_| anyhow::anyhow!("relay peer disconnected"))?;
            return Ok(());
        }
        let (send, recv) = oneshot::channel();
        waiting.insert(tag, (grant.clone(), send));
        recv
    };

    let remaining = (ticket.expires_at_unix - unix_now()).max(0) as u64;
    let matched = tokio::select! {
        result = timeout(Duration::from_secs(remaining), other) => result.context("relay peer did not attach in time").and_then(|inner| inner.context("relay peer did not attach")),
        _ = connection.closed() => Err(anyhow::anyhow!("relay peer disconnected")),
    };
    waiting.lock().unwrap().remove(&tag);
    let mut other = matched?;
    // Re-check current ACL against storage before activating relay forwarding so
    // shares revoked or expired after ticket issuance cannot start a new relay session.
    if let Some(storage) = &storage {
        let decision = storage
            .check_device_access(
                &peer.grant.ticket.requesting_user_id,
                &peer.grant.ticket.host_device_id,
                unix_now(),
            )
            .await?;
        ensure!(
            decision.allowed && decision.effective_max_relay_bitrate_kbps > 0,
            "device access revoked or expired before relay activation"
        );
    }
    // Connection handles must remain alive while streams and datagrams are forwarded.
    let result = async {
        tokio::try_join!(ack(&mut peer.auth, tag), ack(&mut other.auth, tag))?;
        forward(&peer, &other).await;
        Ok(())
    }
    .await;
    peer.connection.close(0u8.into(), b"relay session ended");
    other.connection.close(0u8.into(), b"relay session ended");
    result
}

async fn ack(stream: &mut SendStream, tag: u64) -> Result<()> {
    stream.write_all(&tag.to_be_bytes()).await?;
    stream.finish()?;
    Ok(())
}

async fn forward(a: &Peer, b: &Peer) {
    let streams = a.grant.ticket.allow_reliable_streams && b.grant.ticket.allow_reliable_streams;
    loop {
        tokio::select! {
            datagram = a.connection.read_datagram() => match datagram {
                Ok(bytes) => forward_datagram(a, b, bytes),
                Err(_) => break,
            },
            datagram = b.connection.read_datagram() => match datagram {
                Ok(bytes) => forward_datagram(b, a, bytes),
                Err(_) => break,
            },
            stream = a.connection.accept_bi() => match stream {
                Ok((send, recv)) => reliable_stream_hook(streams, &b.connection, send, recv),
                Err(_) => break,
            },
            stream = b.connection.accept_bi() => match stream {
                Ok((send, recv)) => reliable_stream_hook(streams, &a.connection, send, recv),
                Err(_) => break,
            },
        }
    }
}

fn forward_datagram(from: &Peer, to: &Peer, bytes: Bytes) {
    if from.grant.send_datagrams
        && from.grant.ticket.allow_datagrams
        && to.grant.ticket.allow_datagrams
        && RelayDatagramFrame::header(&bytes).is_ok_and(|(tag, _)| tag == from.grant.session_tag)
    {
        // Unsupported/oversized datagrams are dropped; Quinn may evict old queued datagrams.
        let _ = to.connection.send_datagram(bytes);
    }
}

fn reliable_stream_hook(
    allowed: bool,
    peer: &Connection,
    mut send: SendStream,
    mut recv: RecvStream,
) {
    if !allowed {
        let _ = send.reset(1u8.into());
        let _ = recv.stop(1u8.into());
        return;
    }
    let peer = peer.clone();
    tokio::spawn(async move {
        let result = async {
            let (mut other_send, mut other_recv) = peer.open_bi().await?;
            tokio::try_join!(
                copy_stream(&mut recv, &mut other_send),
                copy_stream(&mut other_recv, &mut send)
            )?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::debug!(%error, "relay stream ended");
        }
    });
}

async fn copy_stream(recv: &mut RecvStream, send: &mut SendStream) -> Result<()> {
    tokio::io::copy(recv, send).await?;
    send.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_frame_round_trips_and_rejects_truncation() {
        let frame = RelayDatagramFrame {
            session_tag: 0x0102_0304_0506_0708,
            channel: 3,
            payload: Bytes::from_static(b"media"),
        };
        let bytes = frame.encode();
        assert_eq!(&bytes[..9], &[1, 2, 3, 4, 5, 6, 7, 8, 3]);
        assert_eq!(RelayDatagramFrame::decode(bytes.clone()), Ok(frame));
        for len in 0..RelayDatagramFrame::HEADER_LEN {
            assert_eq!(
                RelayDatagramFrame::decode(bytes.slice(..len)),
                Err(ShortDatagram)
            );
        }
        assert!(
            RelayDatagramFrame::decode(bytes.slice(..9))
                .unwrap()
                .payload
                .is_empty()
        );
    }

    fn local_quic() -> (Endpoint, Endpoint) {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

        // Public, test-only TLS identity; clients explicitly trust this fixture.
        let cert = CertificateDer::from_pem_slice(include_bytes!(
            "../tests/fixtures/localhost-test-cert.pem"
        ))
        .unwrap();
        let key = PrivateKeyDer::from_pem_slice(include_bytes!(
            "../tests/fixtures/localhost-test-key.pem"
        ))
        .unwrap();
        let mut server_config = ServerConfig::with_single_cert(vec![cert.clone()], key).unwrap();
        server_config.transport_config(Arc::new(bbr_transport_config()));
        let server = Endpoint::server(server_config, "127.0.0.1:0".parse().unwrap()).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert).unwrap();
        let mut client = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        client.set_default_client_config(
            quinn::ClientConfig::with_root_certificates(Arc::new(roots)).unwrap(),
        );
        (server, client)
    }

    #[tokio::test]
    async fn relay_transport_uses_bbr_and_enables_datagrams() {
        let (server, client) = local_quic();
        let (server_connection, client_connection) = timeout(Duration::from_secs(5), async {
            tokio::join!(
                async { server.accept().await.unwrap().await.unwrap() },
                async {
                    client
                        .connect(server.local_addr().unwrap(), "localhost")
                        .unwrap()
                        .await
                        .unwrap()
                },
            )
        })
        .await
        .unwrap();
        assert!(
            server_connection
                .congestion_state()
                .into_any()
                .is::<quinn::congestion::Bbr>()
        );
        assert!(client_connection.max_datagram_size().is_some());
    }

    #[tokio::test]
    async fn paired_datagrams_forward_while_reliable_stream_is_open() {
        use kfr_protocol::signal::{RelayPeerRole, RelayTicket};

        let (server, client) = local_quic();
        let tickets = RelayTickets::new(true);
        let host_ticket = RelayTicket {
            ticket_id: "a1".repeat(32),
            session_id: "session".into(),
            tenant_id: "default".into(),
            host_device_id: "host".into(),
            client_device_id: "client".into(),
            requesting_user_id: "user".into(),
            role: RelayPeerRole::Host,
            allow_datagrams: true,
            allow_reliable_streams: true,
            max_bitrate_kbps: 20_000,
            expires_at_unix: unix_now() + 30,
        };
        let client_ticket = RelayTicket {
            ticket_id: "b2".repeat(32),
            role: RelayPeerRole::Client,
            ..host_ticket.clone()
        };
        tickets
            .insert_pair(&host_ticket, &client_ticket, false, unix_now())
            .unwrap();
        let addr = server.local_addr().unwrap();
        let dispatcher = tokio::spawn(async move {
            let waiting: Waiting = Arc::default();
            let first = tokio::spawn(attach(
                server.accept().await.unwrap(),
                tickets.clone(),
                waiting.clone(),
                None,
            ));
            let second = tokio::spawn(attach(
                server.accept().await.unwrap(),
                tickets,
                waiting,
                None,
            ));
            first.await.unwrap().unwrap();
            second.await.unwrap().unwrap();
        });

        let authenticate = async |ticket: RelayTicket| {
            let connection = client.connect(addr, "localhost").unwrap().await.unwrap();
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            send.write_all(ticket.ticket_id.as_bytes()).await.unwrap();
            send.finish().unwrap();
            let tag = u64::from_be_bytes(recv.read_to_end(8).await.unwrap().try_into().unwrap());
            (connection, tag)
        };
        timeout(Duration::from_secs(5), async {
            let ((host, tag), (viewer, viewer_tag)) =
                tokio::join!(authenticate(host_ticket), authenticate(client_ticket));
            assert_eq!(tag, viewer_tag);
            let (mut request, mut response) = viewer.open_bi().await.unwrap();
            request.write_all(b"request").await.unwrap();
            let (mut reply, mut incoming) = host.accept_bi().await.unwrap();
            let mut control = [0; 7];
            incoming.read_exact(&mut control).await.unwrap();
            assert_eq!(&control, b"request");

            let frame = RelayDatagramFrame {
                session_tag: tag,
                channel: 3,
                payload: Bytes::from_static(b"media"),
            }
            .encode();
            host.send_datagram(frame.clone()).unwrap();
            assert_eq!(viewer.read_datagram().await.unwrap(), frame);

            reply.write_all(b"reply").await.unwrap();
            reply.finish().unwrap();
            assert_eq!(response.read_to_end(5).await.unwrap(), b"reply");
            request.finish().unwrap();
            assert!(incoming.read_to_end(0).await.unwrap().is_empty());
            host.close(0u8.into(), b"test finished");
            dispatcher.await.unwrap();
        })
        .await
        .unwrap();
    }
}
