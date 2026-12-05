// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) EasyTier Authors (LGPL-3.0)
// Adapted from EasyTier (easytier/src/peers/peer_conn.rs & stun, commit dbd665d, LGPL-3.0).

//! STUN address discovery and peer path preference.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;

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

// ---- STUN NAT type discovery & concurrent UDP hole punching (adapted from EasyTier / RustDesk) ----

/// NAT 映射分类：用于决定是否执行直连打洞或快速回退至中转。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NatType {
    OpenInternet,
    Cone,
    Symmetric,
    UdpBlocked,
    Unknown,
}

/// 单次双 STUN 服务器探测返回的 NAT 类型与 `srflx` 候选地址列表。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StunProbeOutcome {
    pub nat_type: NatType,
    pub mapped_addresses: Vec<SocketAddr>,
    pub candidates: Vec<PeerCandidate>,
}

/// UDP 并发打洞成功结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UdpPunchOutcome {
    pub peer_addr: SocketAddr,
    pub rtt_ms: u64,
    pub attempts: u32,
}

const PUNCH_MAGIC_PING: &[u8; 8] = b"KFRPNG01";
const PUNCH_MAGIC_PONG: &[u8; 8] = b"KFRPON01";

/// 构造 RFC 5389 Binding Success 报文（用于内置 STUN 响应器与回环测试）。
pub fn encode_binding_response(transaction_id: [u8; 12], mapped: SocketAddr) -> Vec<u8> {
    let mut out = Vec::with_capacity(40);
    out.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
    let attr_len: u16 = match mapped.ip() {
        IpAddr::V4(_) => 8,
        IpAddr::V6(_) => 20,
    };
    let total_attr_len = 4 + attr_len;
    out.extend_from_slice(&total_attr_len.to_be_bytes());
    out.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    out.extend_from_slice(&transaction_id);

    out.extend_from_slice(&XOR_MAPPED_ADDRESS.to_be_bytes());
    out.extend_from_slice(&attr_len.to_be_bytes());
    let xor_mask = &out[4..20].to_vec();
    let xport = mapped.port() ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
    match mapped.ip() {
        IpAddr::V4(ip) => {
            out.push(0);
            out.push(1);
            out.extend_from_slice(&xport.to_be_bytes());
            let octets = ip.octets();
            for i in 0..4 {
                out.push(octets[i] ^ xor_mask[i]);
            }
        }
        IpAddr::V6(ip) => {
            out.push(0);
            out.push(2);
            out.extend_from_slice(&xport.to_be_bytes());
            let octets = ip.octets();
            for i in 0..16 {
                out.push(octets[i] ^ xor_mask[i]);
            }
        }
    }
    out
}

/// 复用同一本地 UDP 套接字向多个 STUN 服务器发起探测，识别 NAT 类型并收集 `srflx` 候选。
pub async fn discover_srflx_and_nat_type(
    socket: &UdpSocket,
    stun_servers: &[SocketAddr],
    per_server_timeout: Duration,
) -> StunProbeOutcome {
    let local_addr = socket.local_addr().ok();
    let mut mapped = Vec::new();
    let mut buf = [0u8; 512];

    for (idx, &server) in stun_servers.iter().take(4).enumerate() {
        let mut tx = [0u8; 12];
        let seed = (idx as u64 + 1)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (std::process::id() as u64);
        tx[..8].copy_from_slice(&seed.to_be_bytes());
        tx[8..12].copy_from_slice(&(idx as u32 + 0x5288).to_be_bytes());

        let req = encode_binding_request(tx);
        if socket.send_to(&req, server).await.is_err() {
            continue;
        }
        let deadline = Instant::now() + per_server_timeout;
        while Instant::now() < deadline {
            let remain = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(remain, socket.recv_from(&mut buf)).await {
                Ok(Ok((n, _src))) => {
                    if let Ok(addr) = parse_binding_response(&buf[..n], tx) {
                        mapped.push(addr);
                        break;
                    }
                }
                _ => break,
            }
        }
    }

    let nat_type = match mapped.as_slice() {
        [] => NatType::UdpBlocked,
        [single] => {
            if local_addr.is_some_and(|l| l == *single) {
                NatType::OpenInternet
            } else {
                NatType::Cone
            }
        }
        [first, second, ..] => {
            if first == second {
                if local_addr.is_some_and(|l| l == *first) {
                    NatType::OpenInternet
                } else {
                    NatType::Cone
                }
            } else {
                NatType::Symmetric
            }
        }
    };

    let mut candidates: Vec<PeerCandidate> = mapped
        .iter()
        .copied()
        .map(|address| PeerCandidate {
            address,
            kind: CandidateKind::ServerReflexive,
        })
        .collect();
    candidates.dedup_by_key(|c| c.address);
    rank_candidates(&mut candidates);

    StunProbeOutcome {
        nat_type,
        mapped_addresses: mapped,
        candidates,
    }
}

/// 对称 NAT 场景下基于基础端口扩展邻近预测端口（步长 ±1..=delta），提升锥形↔对称打洞命中率。
pub fn expand_symmetric_candidates(base: SocketAddr, port_window: u16) -> Vec<SocketAddr> {
    let mut targets = Vec::with_capacity(usize::from(port_window) * 2 + 1);
    targets.push(base);
    for delta in 1..=port_window {
        if let Some(up) = base.port().checked_add(delta)
            && up > 0
        {
            targets.push(SocketAddr::new(base.ip(), up));
        }
        if let Some(down) = base.port().checked_sub(delta)
            && down > 0
        {
            targets.push(SocketAddr::new(base.ip(), down));
        }
    }
    targets
}

/// 并发 UDP 打洞循环：周期性向对端候选列表发送 `KFRPNG01` 探针，收到对端探针立即回 `KFRPON01`，
/// 收到任意有效 `KFRPON01` 即确认打洞双向连通并返回对端地址。
pub async fn run_udp_hole_punch(
    socket: &UdpSocket,
    peer_candidates: &[SocketAddr],
    session_token: [u8; 8],
    timeout: Duration,
    interval: Duration,
) -> Option<UdpPunchOutcome> {
    if peer_candidates.is_empty() {
        return None;
    }
    let start = Instant::now();
    let deadline = start + timeout;
    let mut ping = [0u8; 16];
    ping[..8].copy_from_slice(PUNCH_MAGIC_PING);
    ping[8..16].copy_from_slice(&session_token);

    let mut pong = [0u8; 16];
    pong[..8].copy_from_slice(PUNCH_MAGIC_PONG);
    pong[8..16].copy_from_slice(&session_token);

    let mut attempts: u32 = 0;
    let mut buf = [0u8; 128];

    while Instant::now() < deadline {
        attempts = attempts.saturating_add(1);
        for &target in peer_candidates {
            let _ = socket.send_to(&ping, target).await;
        }
        let round_end = (Instant::now() + interval).min(deadline);
        while Instant::now() < round_end {
            let remain = round_end.saturating_duration_since(Instant::now());
            match tokio::time::timeout(remain, socket.recv_from(&mut buf)).await {
                Ok(Ok((n, src))) if n >= 16 && buf[8..16] == session_token => {
                    if &buf[..8] == PUNCH_MAGIC_PING {
                        let _ = socket.send_to(&pong, src).await;
                    } else if &buf[..8] == PUNCH_MAGIC_PONG {
                        return Some(UdpPunchOutcome {
                            peer_addr: src,
                            rtt_ms: start.elapsed().as_millis() as u64,
                            attempts,
                        });
                    }
                }
                _ => break,
            }
        }
    }
    None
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

    #[tokio::test]
    async fn stun_discovery_classifies_cone_and_symmetric_nat_types() {
        let srv1 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let srv2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let srv1_addr = srv1.local_addr().unwrap();
        let srv2_addr = srv2.local_addr().unwrap();

        // 模拟锥形 NAT：两个 STUN 服务器返回同一个公网映射地址。
        let cone_mapped: SocketAddr = "203.0.113.10:52888".parse().unwrap();
        let h1 = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            if let Ok((n, src)) = srv1.recv_from(&mut buf).await
                && n >= STUN_HEADER_LEN
            {
                let mut tx = [0u8; 12];
                tx.copy_from_slice(&buf[8..20]);
                let resp = encode_binding_response(tx, cone_mapped);
                let _ = srv1.send_to(&resp, src).await;
            }
        });
        let h2 = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            if let Ok((n, src)) = srv2.recv_from(&mut buf).await
                && n >= STUN_HEADER_LEN
            {
                let mut tx = [0u8; 12];
                tx.copy_from_slice(&buf[8..20]);
                let resp = encode_binding_response(tx, cone_mapped);
                let _ = srv2.send_to(&resp, src).await;
            }
        });

        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let outcome = discover_srflx_and_nat_type(
            &client,
            &[srv1_addr, srv2_addr],
            Duration::from_millis(500),
        )
        .await;
        let _ = tokio::join!(h1, h2);
        assert_eq!(outcome.nat_type, NatType::Cone);
        assert_eq!(outcome.candidates.len(), 1);
        assert_eq!(outcome.candidates[0].address, cone_mapped);

        // 模拟对称 NAT：两个 STUN 服务器返回不同端口。
        let sym1 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sym2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sym1_addr = sym1.local_addr().unwrap();
        let sym2_addr = sym2.local_addr().unwrap();
        let mapped_a: SocketAddr = "203.0.113.10:53001".parse().unwrap();
        let mapped_b: SocketAddr = "203.0.113.10:53002".parse().unwrap();
        let s1 = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            if let Ok((n, src)) = sym1.recv_from(&mut buf).await
                && n >= STUN_HEADER_LEN
            {
                let mut tx = [0u8; 12];
                tx.copy_from_slice(&buf[8..20]);
                let _ = sym1.send_to(&encode_binding_response(tx, mapped_a), src).await;
            }
        });
        let s2 = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            if let Ok((n, src)) = sym2.recv_from(&mut buf).await
                && n >= STUN_HEADER_LEN
            {
                let mut tx = [0u8; 12];
                tx.copy_from_slice(&buf[8..20]);
                let _ = sym2.send_to(&encode_binding_response(tx, mapped_b), src).await;
            }
        });
        let sym_outcome = discover_srflx_and_nat_type(
            &client,
            &[sym1_addr, sym2_addr],
            Duration::from_millis(500),
        )
        .await;
        let _ = tokio::join!(s1, s2);
        assert_eq!(sym_outcome.nat_type, NatType::Symmetric);
        assert_eq!(expand_symmetric_candidates(mapped_b, 2).len(), 5);
    }

    #[tokio::test]
    async fn concurrent_udp_hole_punch_succeeds_between_two_peers() {
        let peer_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr_a = peer_a.local_addr().unwrap();
        let addr_b = peer_b.local_addr().unwrap();
        let token = *b"KFRTOK42";
        let targets_for_a = [addr_b];
        let targets_for_b = [addr_a];

        let (res_a, res_b) = tokio::join!(
            run_udp_hole_punch(
                &peer_a,
                &targets_for_a,
                token,
                Duration::from_secs(2),
                Duration::from_millis(25),
            ),
            run_udp_hole_punch(
                &peer_b,
                &targets_for_b,
                token,
                Duration::from_secs(2),
                Duration::from_millis(25),
            )
        );
        let out_a = res_a.expect("peer A punch should succeed");
        let out_b = res_b.expect("peer B punch should succeed");
        assert_eq!(out_a.peer_addr, addr_b);
        assert_eq!(out_b.peer_addr, addr_a);
    }
}
