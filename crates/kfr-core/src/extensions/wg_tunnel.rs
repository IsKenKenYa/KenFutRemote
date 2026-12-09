//! WireGuard 用户态会话。IP 包只在进程内使用，交给 BoringTun 加解密。

use std::net::IpAddr;

use anyhow::{Result, anyhow, ensure};
use boringtun::{
    noise::{Tunn, TunnResult},
    x25519::{PublicKey, StaticSecret},
};
use etherparse::{IpNumber, Ipv4Header, Ipv4Slice};
use ring::rand::{SecureRandom, SystemRandom};

pub const BUFFER_SIZE: usize = 1_600;
pub const MAX_PAYLOAD: usize = 1_350;
const ADDRESS: [u8; 4] = [192, 0, 2, 1];
const PAYLOAD_PROTOCOL: IpNumber = IpNumber(253);

pub struct WireGuardKey(StaticSecret);

impl WireGuardKey {
    pub fn generate() -> Result<Self> {
        let mut key = [0; 32];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| anyhow!("WireGuard RNG failed"))?;
        Ok(Self(StaticSecret::from(key)))
    }

    pub fn public_key(&self) -> [u8; 32] {
        PublicKey::from(&self.0).to_bytes()
    }
}

pub enum TunnelOutput<'a> {
    None,
    Network(&'a [u8]),
    Payload(&'a [u8]),
}

pub struct WireGuardTunnel(Tunn);

impl WireGuardTunnel {
    pub fn new(local: WireGuardKey, remote: [u8; 32], preshared: Option<[u8; 32]>) -> Result<Self> {
        let peer = PublicKey::from(remote);
        ensure!(
            local.0.diffie_hellman(&peer).was_contributory(),
            "invalid WireGuard peer key"
        );
        Ok(Self(Tunn::new(local.0, peer, preshared, Some(15), 1, None)))
    }

    pub fn initiate<'a>(&mut self, buffer: &'a mut [u8; BUFFER_SIZE]) -> Result<TunnelOutput<'a>> {
        convert(self.0.format_handshake_initiation(buffer, false))
    }

    pub(crate) fn ready(&self) -> bool {
        self.0.stats().0.is_some()
    }

    pub fn send<'a>(
        &mut self,
        payload: &[u8],
        buffer: &'a mut [u8; BUFFER_SIZE],
    ) -> Result<TunnelOutput<'a>> {
        ensure!(
            payload.len() <= MAX_PAYLOAD,
            "WireGuard payload exceeds its MTU"
        );
        let header = Ipv4Header::new(payload.len() as u16, 64, PAYLOAD_PROTOCOL, ADDRESS, ADDRESS)?;
        let mut packet = [0; BUFFER_SIZE];
        let bytes = header.to_bytes();
        packet[..bytes.len()].copy_from_slice(&bytes);
        let end = bytes.len() + payload.len();
        packet[bytes.len()..end].copy_from_slice(payload);
        convert(self.0.encapsulate(&packet[..end], buffer))
    }

    pub fn receive<'a>(
        &mut self,
        source: IpAddr,
        bytes: &[u8],
        buffer: &'a mut [u8; BUFFER_SIZE],
    ) -> Result<TunnelOutput<'a>> {
        convert(self.0.decapsulate(Some(source), bytes, buffer))
    }

    pub fn tick<'a>(&mut self, buffer: &'a mut [u8; BUFFER_SIZE]) -> Result<TunnelOutput<'a>> {
        convert(self.0.update_timers(buffer))
    }
}

fn convert(result: TunnResult<'_>) -> Result<TunnelOutput<'_>> {
    match result {
        TunnResult::Done => Ok(TunnelOutput::None),
        TunnResult::WriteToNetwork(bytes) => Ok(TunnelOutput::Network(bytes)),
        TunnResult::WriteToTunnelV4(bytes, _) => {
            let packet = Ipv4Slice::from_slice(bytes)?;
            let (header, payload) = (packet.header(), packet.payload());
            ensure!(
                header.protocol() == PAYLOAD_PROTOCOL
                    && header.source() == ADDRESS
                    && header.destination() == ADDRESS
                    && !payload.fragmented,
                "invalid WireGuard IP envelope"
            );
            Ok(TunnelOutput::Payload(payload.payload))
        }
        TunnResult::WriteToTunnelV6(..) => {
            Err(anyhow!("unexpected IPv6 envelope inside WireGuard"))
        }
        TunnResult::Err(error) => Err(anyhow!("WireGuard packet rejected: {error:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn peers_exchange_encrypted_data_over_udp_without_tun() {
        use tokio::net::UdpSocket;

        let a_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let a = WireGuardKey::generate().unwrap();
        let b = WireGuardKey::generate().unwrap();
        let (a_pub, b_pub) = (a.public_key(), b.public_key());
        let mut a = WireGuardTunnel::new(a, b_pub, Some([1; 32])).unwrap();
        let mut b = WireGuardTunnel::new(b, a_pub, Some([1; 32])).unwrap();
        let mut send = [0; BUFFER_SIZE];
        let mut recv = [0; BUFFER_SIZE];

        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let TunnelOutput::Network(init) = a.initiate(&mut send).unwrap() else {
                panic!()
            };
            a_socket
                .send_to(init, b_socket.local_addr().unwrap())
                .await
                .unwrap();
            let (n, source) = b_socket.recv_from(&mut recv).await.unwrap();
            let TunnelOutput::Network(answer) =
                b.receive(source.ip(), &recv[..n], &mut send).unwrap()
            else {
                panic!()
            };
            b_socket.send_to(answer, source).await.unwrap();
            let (n, source) = a_socket.recv_from(&mut recv).await.unwrap();
            assert!(matches!(
                a.receive(source.ip(), &recv[..n], &mut send).unwrap(),
                TunnelOutput::Network(_)
            ));

            let TunnelOutput::Network(packet) = a.send(b"secret packet", &mut send).unwrap() else {
                panic!()
            };
            assert!(!packet.windows(13).any(|window| window == b"secret packet"));
            a_socket.send_to(packet, source).await.unwrap();
            let (n, source) = b_socket.recv_from(&mut recv).await.unwrap();
            let TunnelOutput::Payload(plaintext) =
                b.receive(source.ip(), &recv[..n], &mut send).unwrap()
            else {
                panic!()
            };
            assert_eq!(plaintext, b"secret packet");
            assert!(b.receive(source.ip(), &recv[..n], &mut send).is_err());
        })
        .await
        .unwrap();
    }
}
