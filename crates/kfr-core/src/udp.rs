use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::Arc,
};

use quinn::{Endpoint, EndpointConfig, ServerConfig, TokioRuntime};
use socket2::{Domain, Protocol, Socket, Type};

pub(crate) const UDP_SOCKET_BUFFER_BYTES: usize = 8 * 1024 * 1024;
const MIN_UDP_BUFFER_BYTES: usize = 1024 * 1024;

pub(crate) fn bind_udp_with_buffers(addr: SocketAddr, buf_bytes: usize) -> io::Result<UdpSocket> {
    bind_udp(addr, buf_bytes, true)
}

pub(crate) fn bind_quic_endpoint(
    addr: SocketAddr,
    config: Option<ServerConfig>,
) -> io::Result<Endpoint> {
    // 对服务端保留系统的 IPv6 监听设置，客户端继续允许 IPv4 映射地址。
    let socket = bind_udp(addr, UDP_SOCKET_BUFFER_BYTES, config.is_none())?;
    Endpoint::new(
        EndpointConfig::default(),
        config,
        socket,
        Arc::new(TokioRuntime),
    )
}

fn bind_udp(addr: SocketAddr, buf_bytes: usize, dual_stack: bool) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if dual_stack
        && addr.is_ipv6()
        && let Err(err) = socket.set_only_v6(false)
    {
        tracing::debug!(%err, "UDP socket limited to IPv6");
    }
    for (direction, set_size) in [
        (
            "receive",
            Socket::set_recv_buffer_size as fn(&Socket, usize) -> io::Result<()>,
        ),
        ("send", Socket::set_send_buffer_size),
    ] {
        let minimum = MIN_UDP_BUFFER_BYTES.min(buf_bytes);
        let mut bytes = buf_bytes;
        loop {
            match set_size(&socket, bytes) {
                Ok(()) => break,
                Err(err) => {
                    tracing::debug!(direction, bytes, %err, "UDP socket buffer size unavailable")
                }
            }
            if bytes <= minimum {
                break;
            }
            bytes = (bytes / 2).max(minimum);
        }
    }
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    Ok(socket.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_socket_binds_and_remains_nonblocking() {
        let socket =
            bind_udp_with_buffers("127.0.0.1:0".parse().unwrap(), UDP_SOCKET_BUFFER_BYTES).unwrap();
        assert_ne!(socket.local_addr().unwrap().port(), 0);
        assert_eq!(
            socket.recv_from(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let view = socket2::SockRef::from(&socket);
        assert!(view.recv_buffer_size().unwrap() > 0);
        assert!(view.send_buffer_size().unwrap() > 0);
    }
}
