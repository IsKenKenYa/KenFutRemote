use std::{
    io::{self, IoSliceMut},
    net::{SocketAddr, UdpSocket},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

use kfr_protocol::extensions::stun;
use quinn::{
    AsyncUdpSocket, Endpoint, EndpointConfig, ServerConfig, TokioRuntime, UdpPoller,
    udp::{RecvMeta, Transmit},
};

pub(super) fn bind(address: SocketAddr, config: ServerConfig) -> io::Result<Endpoint> {
    use quinn::Runtime;

    let runtime = Arc::new(TokioRuntime);
    let socket = runtime.wrap_udp_socket(UdpSocket::bind(address)?)?;
    Endpoint::new_with_abstract_socket(
        EndpointConfig::default(),
        Some(config),
        Arc::new(StunSocket(socket)),
        runtime,
    )
}

#[derive(Debug)]
struct StunSocket(Arc<dyn AsyncUdpSocket>);

impl StunSocket {
    fn respond(&self, datagram: &[u8], meta: RecvMeta) {
        let mapped = SocketAddr::new(meta.addr.ip().to_canonical(), meta.addr.port());
        if let Some(response) = stun::binding_response(datagram, mapped)
            && let Err(error) = self.try_send(&Transmit {
                destination: meta.addr,
                contents: &response,
                ecn: None,
                segment_size: None,
                src_ip: meta.dst_ip,
            })
        {
            // UDP 背压时让客户端自行重传，QUIC 收包无需等待。
            tracing::trace!(kind = ?error.kind(), "STUN response could not be sent");
        }
    }

    fn filter(&self, bytes: &mut [u8], meta: RecvMeta) -> usize {
        let stride = meta.stride.max(1);
        if !bytes.chunks(stride).any(stun::is_stun) {
            return bytes.len();
        }
        let mut retained = 0;
        for offset in (0..bytes.len()).step_by(stride) {
            let end = (offset + stride).min(bytes.len());
            if stun::is_stun(&bytes[offset..end]) {
                self.respond(&bytes[offset..end], meta);
            } else {
                bytes.copy_within(offset..end, retained);
                retained += end - offset;
            }
        }
        retained
    }
}

impl AsyncUdpSocket for StunSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.0.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        self.0.try_send(transmit)
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        for _ in 0..8 {
            let received = ready!(self.0.poll_recv(cx, bufs, meta))?;
            let first_stun = (0..received).find(|&index| {
                let packet = meta[index];
                bufs[index][..packet.len]
                    .chunks(packet.stride.max(1))
                    .any(stun::is_stun)
            });
            let Some(first_stun) = first_stun else {
                return Poll::Ready(Ok(received));
            };
            let mut retained = first_stun;
            for index in first_stun..received {
                let mut packet = meta[index];
                packet.len = self.filter(&mut bufs[index][..packet.len], packet);
                if packet.len == 0 {
                    continue;
                }
                if retained != index {
                    let (previous, remaining) = bufs.split_at_mut(index);
                    previous[retained][..packet.len].copy_from_slice(&remaining[0][..packet.len]);
                }
                meta[retained] = packet;
                retained += 1;
            }
            if retained != 0 {
                return Poll::Ready(Ok(retained));
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
    fn max_transmit_segments(&self) -> usize {
        self.0.max_transmit_segments()
    }
    fn max_receive_segments(&self) -> usize {
        self.0.max_receive_segments()
    }
    fn may_fragment(&self) -> bool {
        self.0.may_fragment()
    }
}
