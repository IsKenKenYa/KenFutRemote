//! RustDesk rendezvous protobuf subset. Field and union numbers are part of the wire format.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{SystemTime, UNIX_EPOCH},
};

use bytes::{Buf, Bytes, BytesMut};
use prost::{Message, Oneof};
use tokio_util::codec::{Decoder, Encoder};

#[derive(Clone, PartialEq, Message)]
pub struct RendezvousMessage {
    #[prost(
        oneof = "Packet",
        tags = "6,7,8,9,10,11,12,13,15,16,18,19,20,21,23,24,25,26"
    )]
    pub union: Option<Packet>,
}

#[derive(Clone, PartialEq, Oneof)]
pub enum Packet {
    #[prost(message, tag = "6")]
    RegisterPeer(RegisterPeer),
    #[prost(message, tag = "7")]
    RegisterPeerResponse(RegisterPeerResponse),
    #[prost(message, tag = "8")]
    PunchHoleRequest(PunchHoleRequest),
    #[prost(message, tag = "9")]
    PunchHole(PunchHole),
    #[prost(message, tag = "10")]
    PunchHoleSent(PunchHoleSent),
    #[prost(message, tag = "11")]
    PunchHoleResponse(PunchHoleResponse),
    #[prost(message, tag = "12")]
    FetchLocalAddr(FetchLocalAddr),
    #[prost(message, tag = "13")]
    LocalAddr(LocalAddr),
    #[prost(message, tag = "15")]
    RegisterPk(RegisterPk),
    #[prost(message, tag = "16")]
    RegisterPkResponse(RegisterPkResponse),
    #[prost(message, tag = "18")]
    RequestRelay(RequestRelay),
    #[prost(message, tag = "19")]
    RelayResponse(RelayResponse),
    #[prost(message, tag = "20")]
    TestNatRequest(TestNatRequest),
    #[prost(message, tag = "21")]
    TestNatResponse(TestNatResponse),
    #[prost(message, tag = "23")]
    OnlineRequest(OnlineRequest),
    #[prost(message, tag = "24")]
    OnlineResponse(OnlineResponse),
    #[prost(message, tag = "25")]
    KeyExchange(KeyExchange),
    #[prost(message, tag = "26")]
    HealthCheck(HealthCheck),
}

impl Packet {
    pub fn to_wire(self) -> Bytes {
        RendezvousMessage { union: Some(self) }
            .encode_to_vec()
            .into()
    }

    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, prost::DecodeError> {
        Ok(RendezvousMessage::decode(bytes)?.union)
    }
}

macro_rules! messages {
    ($($name:ident { $($(#[$attr:meta])* $field:ident: $ty:ty),* $(,)? })*) => {
        $(#[derive(Clone, PartialEq, Message)]
        pub struct $name { $($(#[$attr])* pub $field: $ty),* })*
    };
}

messages! {
    IdPk {
        #[prost(string, tag = "1")] id: String,
        #[prost(bytes, tag = "2")] pk: Vec<u8>,
    }
    RegisterPeer {
        #[prost(string, tag = "1")] id: String,
        #[prost(int32, tag = "2")] serial: i32,
    }
    RegisterPeerResponse { #[prost(bool, tag = "2")] request_pk: bool }
    RegisterPk {
        #[prost(string, tag = "1")] id: String,
        #[prost(bytes, tag = "2")] uuid: Vec<u8>,
        #[prost(bytes, tag = "3")] pk: Vec<u8>,
        #[prost(string, tag = "4")] old_id: String,
        #[prost(bool, tag = "5")] no_register_device: bool,
    }
    RegisterPkResponse {
        #[prost(int32, tag = "1")] result: i32,
        #[prost(int32, tag = "2")] keep_alive: i32,
    }
    PunchHoleRequest {
        #[prost(string, tag = "1")] id: String,
        #[prost(int32, tag = "2")] nat_type: i32,
        #[prost(string, tag = "3")] licence_key: String,
        #[prost(int32, tag = "4")] conn_type: i32,
        #[prost(string, tag = "5")] token: String,
        #[prost(string, tag = "6")] version: String,
        #[prost(int32, tag = "7")] udp_port: i32,
        #[prost(bool, tag = "8")] force_relay: bool,
        #[prost(int32, tag = "9")] upnp_port: i32,
        #[prost(bytes, tag = "10")] socket_addr_v6: Vec<u8>,
    }
    PunchHole {
        #[prost(bytes, tag = "1")] socket_addr: Vec<u8>,
        #[prost(string, tag = "2")] relay_server: String,
        #[prost(int32, tag = "3")] nat_type: i32,
        #[prost(int32, tag = "4")] udp_port: i32,
        #[prost(bool, tag = "5")] force_relay: bool,
        #[prost(int32, tag = "6")] upnp_port: i32,
        #[prost(bytes, tag = "7")] socket_addr_v6: Vec<u8>,
    }
    PunchHoleSent {
        #[prost(bytes, tag = "1")] socket_addr: Vec<u8>,
        #[prost(string, tag = "2")] id: String,
        #[prost(string, tag = "3")] relay_server: String,
        #[prost(int32, tag = "4")] nat_type: i32,
        #[prost(string, tag = "5")] version: String,
        #[prost(int32, tag = "6")] upnp_port: i32,
        #[prost(bytes, tag = "7")] socket_addr_v6: Vec<u8>,
    }
    PunchHoleResponse {
        #[prost(bytes, tag = "1")] socket_addr: Vec<u8>,
        #[prost(bytes, tag = "2")] pk: Vec<u8>,
        #[prost(int32, tag = "3")] failure: i32,
        #[prost(string, tag = "4")] relay_server: String,
        #[prost(oneof = "PunchResult", tags = "5,6")] result: Option<PunchResult>,
        #[prost(string, tag = "7")] other_failure: String,
        #[prost(bool, tag = "9")] is_udp: bool,
        #[prost(int32, tag = "10")] upnp_port: i32,
        #[prost(bytes, tag = "11")] socket_addr_v6: Vec<u8>,
    }
    FetchLocalAddr {
        #[prost(bytes, tag = "1")] socket_addr: Vec<u8>,
        #[prost(string, tag = "2")] relay_server: String,
        #[prost(bytes, tag = "3")] socket_addr_v6: Vec<u8>,
    }
    LocalAddr {
        #[prost(bytes, tag = "1")] socket_addr: Vec<u8>,
        #[prost(bytes, tag = "2")] local_addr: Vec<u8>,
        #[prost(string, tag = "3")] relay_server: String,
        #[prost(string, tag = "4")] id: String,
        #[prost(string, tag = "5")] version: String,
        #[prost(bytes, tag = "6")] socket_addr_v6: Vec<u8>,
    }
    RequestRelay {
        #[prost(string, tag = "1")] id: String,
        #[prost(string, tag = "2")] uuid: String,
        #[prost(bytes, tag = "3")] socket_addr: Vec<u8>,
        #[prost(string, tag = "4")] relay_server: String,
        #[prost(bool, tag = "5")] secure: bool,
        #[prost(string, tag = "6")] licence_key: String,
        #[prost(int32, tag = "7")] conn_type: i32,
        #[prost(string, tag = "8")] token: String,
        #[prost(string, tag = "11")] switch_code: String,
    }
    RelayResponse {
        #[prost(bytes, tag = "1")] socket_addr: Vec<u8>,
        #[prost(string, tag = "2")] uuid: String,
        #[prost(string, tag = "3")] relay_server: String,
        #[prost(oneof = "RelayIdentity", tags = "4,5")] identity: Option<RelayIdentity>,
        #[prost(string, tag = "6")] refuse_reason: String,
        #[prost(string, tag = "7")] version: String,
        #[prost(bytes, tag = "10")] socket_addr_v6: Vec<u8>,
        #[prost(int32, tag = "11")] upnp_port: i32,
    }
    TestNatRequest { #[prost(int32, tag = "1")] serial: i32 }
    TestNatResponse { #[prost(int32, tag = "1")] port: i32 }
    OnlineRequest {
        #[prost(string, tag = "1")] id: String,
        #[prost(string, repeated, tag = "2")] peers: Vec<String>,
    }
    OnlineResponse { #[prost(bytes, tag = "1")] states: Vec<u8> }
    KeyExchange {
        #[prost(bytes, repeated, tag = "1")] keys: Vec<Vec<u8>>,
        #[prost(uint32, tag = "2")] version: u32,
        #[prost(bytes, tag = "3")] signed_params: Vec<u8>,
    }
    KxParams {
        #[prost(bytes, tag = "1")] pk: Vec<u8>,
        #[prost(uint32, tag = "2")] version: u32,
    }
    HealthCheck { #[prost(string, tag = "1")] token: String }
}

#[derive(Clone, PartialEq, Oneof)]
pub enum PunchResult {
    #[prost(int32, tag = "5")]
    NatType(i32),
    #[prost(bool, tag = "6")]
    IsLocal(bool),
}

#[derive(Clone, PartialEq, Oneof)]
pub enum RelayIdentity {
    #[prost(string, tag = "4")]
    Id(String),
    #[prost(bytes, tag = "5")]
    Pk(Vec<u8>),
}

pub const MAX_CONTROL_FRAME: usize = 64 * 1024;

pub struct BytesCodec(pub usize);

impl Decoder for BytesCodec {
    type Item = BytesMut;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<BytesMut>> {
        let Some(first) = src.first() else {
            return Ok(None);
        };
        let width = usize::from(first & 3) + 1;
        let Some(header) = src.get(..width) else {
            return Ok(None);
        };
        let mut word = [0; 4];
        word[..width].copy_from_slice(header);
        let len = (u32::from_le_bytes(word) >> 2) as usize;
        if len > self.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "frame exceeds limit",
            ));
        }
        if src.len() < width + len {
            return Ok(None);
        }
        src.advance(width);
        Ok(Some(src.split_to(len)))
    }
}

impl Encoder<Bytes> for BytesCodec {
    type Error = io::Error;

    fn encode(&mut self, data: Bytes, dst: &mut BytesMut) -> io::Result<()> {
        let width = match data.len() {
            0..=0x3f => 1,
            0x40..=0x3fff => 2,
            0x4000..=0x3f_ffff => 3,
            0x40_0000..=0x3fff_ffff => 4,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "frame exceeds wire limit",
                ));
            }
        };
        if data.len() > self.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "frame exceeds limit",
            ));
        }
        let word = ((data.len() as u32) << 2) | (width as u32 - 1);
        dst.extend_from_slice(&word.to_le_bytes()[..width]);
        dst.extend_from_slice(&data);
        Ok(())
    }
}

pub struct AddrMangle;

impl AddrMangle {
    pub fn encode(addr: SocketAddr) -> Vec<u8> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self::encode_at(addr, now.as_micros() as u32)
    }

    fn encode_at(addr: SocketAddr, micros: u32) -> Vec<u8> {
        let ip = match addr.ip() {
            IpAddr::V6(ip) if !ip.is_loopback() => ip.to_ipv4().map_or(IpAddr::V6(ip), IpAddr::V4),
            ip => ip,
        };
        match ip {
            IpAddr::V4(ip) => {
                let tm = u128::from(micros);
                let ip = u128::from(u32::from_le_bytes(ip.octets()));
                let word =
                    ((ip + tm) << 49) | (tm << 17) | (u128::from(addr.port()) + (tm & 0xffff));
                let bytes = word.to_le_bytes();
                let len = bytes
                    .iter()
                    .rposition(|x| *x != 0)
                    .map_or(0, |index| index + 1);
                bytes[..len].to_vec()
            }
            IpAddr::V6(ip) => [ip.octets().as_slice(), &addr.port().to_le_bytes()].concat(),
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<SocketAddr> {
        match bytes.len() {
            18 => Some(SocketAddr::new(
                Ipv6Addr::from(<[u8; 16]>::try_from(&bytes[..16]).ok()?).into(),
                u16::from_le_bytes(bytes[16..].try_into().ok()?),
            )),
            0..=16 => {
                let mut padded = [0; 16];
                padded[..bytes.len()].copy_from_slice(bytes);
                let word = u128::from_le_bytes(padded);
                let tm = (word >> 17) & u128::from(u32::MAX);
                let ip = u32::try_from((word >> 49).checked_sub(tm)?).ok()?;
                let port = u16::try_from((word & 0x1ffff).checked_sub(tm & 0xffff)?).ok()?;
                Some(SocketAddr::new(
                    Ipv4Addr::from(ip.to_le_bytes()).into(),
                    port,
                ))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_match_wire_boundaries_and_handle_fragmentation() {
        for (len, header) in [
            (0, vec![0]),
            (63, vec![252]),
            (64, vec![1, 1]),
            (16_384, vec![2, 0, 1]),
            (4_194_304, vec![3, 0, 0, 1]),
        ] {
            let data = Bytes::from(vec![7; len]);
            let mut buffer = BytesMut::new();
            let mut codec = BytesCodec(0x3fff_ffff);
            codec.encode(data.clone(), &mut buffer).unwrap();
            assert_eq!(&buffer[..header.len()], header);
            let mut first = buffer.split_to(1);
            if len != 0 {
                assert!(codec.decode(&mut first).unwrap().is_none());
            }
            first.unsplit(buffer);
            assert_eq!(codec.decode(&mut first).unwrap().unwrap(), data);
        }
        assert!(
            BytesCodec(63)
                .decode(&mut BytesMut::from(&[1, 1][..]))
                .is_err()
        );
    }

    #[test]
    fn mangle_roundtrips_high_ports_and_ipv6() {
        for address in ["127.0.0.1:65535", "[2001:db8::12]:21116", "[::1]:21117"] {
            let addr = address.parse().unwrap();
            assert_eq!(
                AddrMangle::decode(&AddrMangle::encode_at(addr, 0xffff_ffff)),
                Some(addr)
            );
        }
        assert_eq!(
            AddrMangle::encode_at("1.2.3.4:5".parse().unwrap(), 0),
            [5, 0, 0, 0, 0, 0, 2, 4, 6, 8]
        );
        assert_eq!(AddrMangle::decode(&[1; 17]), None);
        assert_eq!(AddrMangle::decode(&[0, 0, 2]), None);
    }
}
