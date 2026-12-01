//! STUN address discovery and peer path preference.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use serde::{Deserialize, Serialize};

pub const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const XOR_MAPPED_ADDRESS: u16 = 0x0020;
const STUN_HEADER_LEN: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StunError {
    InvalidHeader,
    TransactionMismatch,
    InvalidAttribute,
    MissingMappedAddress,
}

impl fmt::Display for StunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidHeader => "invalid STUN Binding success header",
            Self::TransactionMismatch => "STUN transaction ID mismatch",
            Self::InvalidAttribute => "invalid STUN attribute",
            Self::MissingMappedAddress => "STUN response has no XOR-MAPPED-ADDRESS",
        })
    }
}

impl std::error::Error for StunError {}

/// Encodes an RFC 5389 Binding Request. Supply a fresh, unpredictable transaction
/// ID from the caller's random source for each new transaction.
pub fn encode_binding_request(transaction_id: [u8; 12]) -> [u8; STUN_HEADER_LEN] {
    let mut request = [0; STUN_HEADER_LEN];
    request[..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    request[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    request[8..].copy_from_slice(&transaction_id);
    request
}

/// Parses a complete Binding success datagram for the expected transaction.
/// The caller owns server selection and any message authentication.
pub fn parse_binding_response(
    datagram: &[u8],
    transaction_id: [u8; 12],
) -> Result<SocketAddr, StunError> {
    let Some((header, mut attributes)) = datagram.split_first_chunk::<STUN_HEADER_LEN>() else {
        return Err(StunError::InvalidHeader);
    };
    let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
    if header[..2] != BINDING_SUCCESS.to_be_bytes()
        || header[4..8] != STUN_MAGIC_COOKIE.to_be_bytes()
        || length % 4 != 0
        || length != attributes.len()
    {
        return Err(StunError::InvalidHeader);
    }
    if header[8..] != transaction_id {
        return Err(StunError::TransactionMismatch);
    }

    let mut mapped = None;
    while !attributes.is_empty() {
        let Some(([kind_hi, kind_lo, len_hi, len_lo], rest)) = attributes.split_first_chunk::<4>()
        else {
            return Err(StunError::InvalidAttribute);
        };
        let kind = u16::from_be_bytes([*kind_hi, *kind_lo]);
        let len = usize::from(u16::from_be_bytes([*len_hi, *len_lo]));
        attributes = rest
            .get(len.next_multiple_of(4)..)
            .ok_or(StunError::InvalidAttribute)?;
        // RFC 5389 §15 permits processing only the first occurrence of an attribute.
        if kind == XOR_MAPPED_ADDRESS && mapped.is_none() {
            mapped = Some(decode_xor_mapped(&rest[..len], &header[4..])?);
        }
    }
    mapped.ok_or(StunError::MissingMappedAddress)
}

fn decode_xor_mapped(value: &[u8], xor_mask: &[u8]) -> Result<SocketAddr, StunError> {
    let Some(([_, family, port_hi, port_lo], encoded_ip)) = value.split_first_chunk::<4>() else {
        return Err(StunError::InvalidAttribute);
    };
    let port = u16::from_be_bytes([port_hi ^ xor_mask[0], port_lo ^ xor_mask[1]]);
    let ip = match (*family, encoded_ip) {
        (1, &[a, b, c, d]) => IpAddr::V4(Ipv4Addr::new(
            a ^ xor_mask[0],
            b ^ xor_mask[1],
            c ^ xor_mask[2],
            d ^ xor_mask[3],
        )),
        (2, address) if address.len() == 16 => {
            IpAddr::V6(Ipv6Addr::from(std::array::from_fn::<_, 16, _>(|i| {
                address[i] ^ xor_mask[i]
            })))
        }
        _ => return Err(StunError::InvalidAttribute),
    };
    Ok(SocketAddr::new(ip, port))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Host,
    Mesh,
    ServerReflexive,
    DomesticRelay,
    Tls443Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerCandidate {
    pub address: SocketAddr,
    pub kind: CandidateKind,
}

/// Sorts in place by path preference. Discovery order breaks ties. Candidates
/// outside the supported address classes or with port zero sort after fallbacks.
pub fn rank_candidates(candidates: &mut [PeerCandidate]) {
    candidates.sort_by_key(candidate_priority);
}

fn candidate_priority(candidate: &PeerCandidate) -> u8 {
    use CandidateKind::*;

    if candidate.address.port() == 0 {
        return 6;
    }
    let address = candidate.address.ip().to_canonical();
    match candidate.kind {
        Host if is_lan(address) => 0,
        Host if is_mesh(address) => 1,
        Mesh if !address.is_unspecified() && !address.is_multicast() && !address.is_loopback() => 1,
        Host | ServerReflexive if matches!(address, IpAddr::V6(ip) if is_global_v6(ip)) => 2,
        ServerReflexive if matches!(address, IpAddr::V4(ip) if is_public_v4(ip)) => 3,
        DomesticRelay => 4,
        Tls443Fallback => 5,
        _ => 6,
    }
}

fn is_lan(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    }
}

fn is_mesh(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => matches!(ip.octets(), [100, 64..=127, ..]),
        IpAddr::V6(ip) => matches!(ip.segments(), [0xfd7a, 0x115c, 0xa1e0, ..]),
    }
}

fn is_global_v6(ip: Ipv6Addr) -> bool {
    let [first, second, third, ..] = ip.segments();
    (0x2000..=0x3fff).contains(&first)
        && !matches!(
            (first, second, third),
            (0x2001, 0x0db8, _)
                | (0x2001, 0x0002, 0)
                | (0x2001, 0x0010..=0x002f, _)
                | (0x3fff, 0..=0x0fff, _)
        )
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && !is_mesh(ip.into())
        && !matches!(ip.octets(),
            [0 | 224..=255, ..]
            | [192, 0, 0, 0..=8 | 11..=255]
            | [192, 88, 99, _]
            | [198, 18..=19, ..])
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRANSACTION: [u8; 12] = [
        0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae,
    ];

    // RFC 5769 §§2.2–2.3 exercise the RFC 5389 wire format, including padding.
    const IPV4_RESPONSE: [u8; 80] = [
        0x01, 0x01, 0x00, 0x3c, 0x21, 0x12, 0xa4, 0x42, 0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6,
        0x86, 0xfa, 0x87, 0xdf, 0xae, 0x80, 0x22, 0x00, 0x0b, 0x74, 0x65, 0x73, 0x74, 0x20, 0x76,
        0x65, 0x63, 0x74, 0x6f, 0x72, 0x20, 0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0xa1, 0x47, 0xe1,
        0x12, 0xa6, 0x43, 0x00, 0x08, 0x00, 0x14, 0x2b, 0x91, 0xf5, 0x99, 0xfd, 0x9e, 0x90, 0xc3,
        0x8c, 0x74, 0x89, 0xf9, 0x2a, 0xf9, 0xba, 0x53, 0xf0, 0x6b, 0xe7, 0xd7, 0x80, 0x28, 0x00,
        0x04, 0xc0, 0x7d, 0x4c, 0x96,
    ];
    const IPV6_RESPONSE: [u8; 92] = [
        0x01, 0x01, 0x00, 0x48, 0x21, 0x12, 0xa4, 0x42, 0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6,
        0x86, 0xfa, 0x87, 0xdf, 0xae, 0x80, 0x22, 0x00, 0x0b, 0x74, 0x65, 0x73, 0x74, 0x20, 0x76,
        0x65, 0x63, 0x74, 0x6f, 0x72, 0x20, 0x00, 0x20, 0x00, 0x14, 0x00, 0x02, 0xa1, 0x47, 0x01,
        0x13, 0xa9, 0xfa, 0xa5, 0xd3, 0xf1, 0x79, 0xbc, 0x25, 0xf4, 0xb5, 0xbe, 0xd2, 0xb9, 0xd9,
        0x00, 0x08, 0x00, 0x14, 0xa3, 0x82, 0x95, 0x4e, 0x4b, 0xe6, 0x7b, 0xf1, 0x17, 0x84, 0xc9,
        0x7c, 0x82, 0x92, 0xc2, 0x75, 0xbf, 0xe3, 0xed, 0x41, 0x80, 0x28, 0x00, 0x04, 0xc8, 0xfb,
        0x0b, 0x4c,
    ];

    #[test]
    fn encodes_a_minimal_binding_request_and_decodes_rfc_vectors() {
        assert_eq!(
            encode_binding_request(TRANSACTION),
            [
                0x00, 0x01, 0x00, 0x00, 0x21, 0x12, 0xa4, 0x42, 0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34,
                0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae,
            ]
        );
        assert_eq!(
            parse_binding_response(&IPV4_RESPONSE, TRANSACTION),
            Ok("192.0.2.1:32853".parse().unwrap())
        );
        assert_eq!(
            parse_binding_response(&IPV6_RESPONSE, TRANSACTION),
            Ok("[2001:db8:1234:5678:11:2233:4455:6677]:32853"
                .parse()
                .unwrap())
        );
    }

    #[test]
    fn rejects_bad_headers_and_wrong_transaction() {
        assert_eq!(
            parse_binding_response(&IPV4_RESPONSE, [0; 12]),
            Err(StunError::TransactionMismatch)
        );
        for length in 0..IPV4_RESPONSE.len() {
            assert_eq!(
                parse_binding_response(&IPV4_RESPONSE[..length], TRANSACTION),
                Err(StunError::InvalidHeader)
            );
        }
        for (offset, replacement) in [(0, 0x00), (1, 0x11), (3, 0x3b), (4, 0x00)] {
            let mut response = IPV4_RESPONSE;
            response[offset] = replacement;
            assert_eq!(
                parse_binding_response(&response, TRANSACTION),
                Err(StunError::InvalidHeader)
            );
        }
        let mut trailing = IPV4_RESPONSE.to_vec();
        trailing.extend([0; 4]);
        assert_eq!(
            parse_binding_response(&trailing, TRANSACTION),
            Err(StunError::InvalidHeader)
        );
    }

    #[test]
    fn rejects_bad_attribute_lengths_and_missing_xor_mapped_address() {
        for (offset, replacement) in [(39, 0xff), (39, 7), (41, 3), (75, 8)] {
            let mut response = IPV4_RESPONSE;
            response[offset] = replacement;
            assert_eq!(
                parse_binding_response(&response, TRANSACTION),
                Err(StunError::InvalidAttribute)
            );
        }
        let mut response = IPV4_RESPONSE;
        response[37] = 1;
        assert_eq!(
            parse_binding_response(&response, TRANSACTION),
            Err(StunError::MissingMappedAddress)
        );
    }

    #[test]
    fn ranks_supported_paths_and_preserves_discovery_order_within_groups() {
        use CandidateKind::*;
        let paths = [
            ("8.8.8.8:443", Tls443Fallback),
            ("1.1.1.1:443", DomesticRelay),
            ("[fd7a:115c:a1e0::1]:22", Host),
            ("[2606:4700::1]:22", Host),
            ("8.8.4.4:22", ServerReflexive),
            ("100.127.0.1:22", Host),
            ("[::ffff:192.168.1.1]:22", Host),
            ("[fe80::1%3]:22", Host),
            ("172.16.0.1:22", Mesh),
            ("169.254.1.2:22", Host),
            ("100.128.0.1:22", Host),
            ("[2001:db8::1]:22", Host),
            ("192.0.2.1:22", ServerReflexive),
            ("192.168.0.1:0", Host),
            ("10.0.0.1:22", Host),
            ("172.31.0.1:22", Host),
            ("[fd7a:115c:a1e1::1]:22", Host),
            ("100.64.0.1:22", Host),
        ]
        .map(|(address, kind)| PeerCandidate {
            address: address.parse().unwrap(),
            kind,
        });
        let mut ranked = paths;
        rank_candidates(&mut ranked);
        assert_eq!(
            ranked,
            [6, 7, 9, 14, 15, 2, 5, 8, 17, 3, 4, 1, 0, 10, 11, 12, 13, 16]
                .map(|index| paths[index])
        );
    }
}
