//! 客户端与中转服务共用的 RFC 5389 Binding 消息。

use std::net::SocketAddr;

use bytecodec::{DecodeExt, EncodeExt};
use stun_codec::{
    Message, MessageClass, MessageDecoder, MessageEncoder, TransactionId,
    rfc5389::{Attribute, attributes::XorMappedAddress, methods::BINDING},
};

pub const MAX_BINDING_BYTES: usize = 512;

pub fn is_stun(datagram: &[u8]) -> bool {
    datagram.len() >= 20 && datagram[0] & 0xc0 == 0 && datagram[4..8] == [0x21, 0x12, 0xa4, 0x42]
}

pub fn binding_request(id: [u8; 12]) -> bytecodec::Result<Vec<u8>> {
    MessageEncoder::new().encode_into_bytes(Message::<Attribute>::new(
        MessageClass::Request,
        BINDING,
        TransactionId::new(id),
    ))
}

pub fn binding_response(datagram: &[u8], source: SocketAddr) -> Option<Vec<u8>> {
    let request = decode(datagram)?;
    if request.class() != MessageClass::Request || request.method() != BINDING {
        return None;
    }
    let mut response = Message::<Attribute>::new(
        MessageClass::SuccessResponse,
        BINDING,
        request.transaction_id(),
    );
    response.add_attribute(XorMappedAddress::new(source));
    MessageEncoder::new().encode_into_bytes(response).ok()
}

pub fn mapped_address(datagram: &[u8], id: [u8; 12]) -> Option<SocketAddr> {
    let message = decode(datagram)?;
    if message.method() != BINDING
        || message.class() != MessageClass::SuccessResponse
        || message.transaction_id() != TransactionId::new(id)
    {
        return None;
    }
    message
        .get_attribute::<XorMappedAddress>()
        .map(XorMappedAddress::address)
}

fn decode(datagram: &[u8]) -> Option<Message<Attribute>> {
    if datagram.len() > MAX_BINDING_BYTES || !is_stun(datagram) {
        return None;
    }
    MessageDecoder::<Attribute>::new()
        .decode_from_bytes(datagram)
        .ok()?
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_matches_transaction_and_returns_v4_and_v6_addresses() {
        let id = [0xa5; 12];
        let request = binding_request(id).unwrap();
        assert_eq!(request[..8], [0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
        for addr in ["192.0.2.5:49821", "[2001:db8::5]:49821"] {
            let addr = addr.parse().unwrap();
            let response = binding_response(&request, addr).unwrap();
            assert_eq!(mapped_address(&response, id), Some(addr));
            assert_eq!(mapped_address(&response, [0; 12]), None);
            assert_eq!(mapped_address(&response[..response.len() - 1], id), None);
            assert_eq!(binding_response(&response, addr), None);
        }
    }
}
