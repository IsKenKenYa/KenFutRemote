use std::net::SocketAddr;

use bytecodec::{DecodeExt, EncodeExt};
use stun_codec::{
    Message, MessageClass, MessageDecoder, MessageEncoder,
    rfc5389::{Attribute, attributes::XorMappedAddress, methods::BINDING},
};

pub(crate) fn binding_response(packet: &[u8], source: SocketAddr) -> Option<Vec<u8>> {
    if packet.get(..2)? != [0, 1] || packet.get(4..8)? != [0x21, 0x12, 0xa4, 0x42] {
        return None;
    }
    let request = MessageDecoder::<Attribute>::new()
        .decode_from_bytes(packet)
        .ok()?
        .ok()?;
    if request.class() != MessageClass::Request || request.method() != BINDING {
        return None;
    }
    let mut response = Message::<Attribute>::new(
        MessageClass::SuccessResponse,
        BINDING,
        request.transaction_id(),
    );
    let source = SocketAddr::new(source.ip().to_canonical(), source.port());
    response.add_attribute(XorMappedAddress::new(source));
    MessageEncoder::new().encode_into_bytes(response).ok()
}
