// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) EasyTier Authors (LGPL-3.0)
// Adapted from EasyTier (easytier/src/peers/peer_conn.rs & stun, commit dbd665d, LGPL-3.0).

//! STUN address discovery and peer path preference.

use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use igd_next::{PortMappingProtocol, SearchOptions, aio::tokio::search_gateway};
use kfr_protocol::extensions::stun::{MAX_BINDING_BYTES, binding_request, mapped_address};
pub use kfr_protocol::signal::NatType;
use natpmp::{NATPMP_PORT, Protocol, Response, get_default_gateway, new_natpmp_async_with};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;

const MAPPING_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
const MAPPING_LEASE_SECONDS: u32 = 60;
const SYMMETRIC_PORT_COUNT: usize = 256;
const PREDICTED_PORT_COUNT: i32 = 8;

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
        Host if is_mesh(address) => 1,
        Host if is_lan(address) => 0,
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
        IpAddr::V4(ip) => matches!(ip.octets(), [100, 64..=127, ..] | [10, 144, ..]),
        IpAddr::V6(ip) => matches!(ip.segments(), [0xfd7a, 0x115c, 0xa1e0, ..]),
    }
}

pub fn interface_candidates(port: u16) -> std::io::Result<Vec<PeerCandidate>> {
    let mut candidates = Vec::new();
    for interface in if_addrs::get_if_addrs()? {
        let ip = interface.ip();
        if is_mesh(ip)
            || matches!(ip, IpAddr::V4(ip) if ip.is_private())
            || matches!(ip, IpAddr::V6(ip) if is_global_v6(ip))
        {
            let candidate = PeerCandidate {
                address: SocketAddr::new(ip, port),
                kind: CandidateKind::Host,
            };
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    rank_candidates(&mut candidates);
    Ok(candidates)
}

pub(crate) async fn mapped_candidate(port: u16) -> Result<PeerCandidate> {
    match tokio::time::timeout(MAPPING_DISCOVERY_TIMEOUT, upnp_candidate(port)).await {
        Ok(Ok(candidate)) => Ok(candidate),
        _ => tokio::time::timeout(MAPPING_DISCOVERY_TIMEOUT, natpmp_candidate(port)).await?,
    }
}

async fn upnp_candidate(port: u16) -> Result<PeerCandidate> {
    ensure!(port != 0, "UPnP requires a bound UDP port");
    let mut options = SearchOptions::default();
    options.timeout = Some(MAPPING_DISCOVERY_TIMEOUT);
    let gateway = search_gateway(options)
        .await
        .context("discovering local UPnP gateway")?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect(gateway.addr).await?;
    let local = SocketAddr::new(socket.local_addr()?.ip(), port);
    let external = gateway.get_external_ip().await?;
    ensure!(
        matches!(external, IpAddr::V4(ip) if is_public_v4(ip)),
        "UPnP gateway has no public IPv4 address"
    );
    let mapped = gateway
        .add_any_port(
            PortMappingProtocol::UDP,
            local,
            MAPPING_LEASE_SECONDS,
            "KenFutRemote UDP",
        )
        .await?;
    Ok(PeerCandidate {
        address: SocketAddr::new(external, mapped),
        kind: CandidateKind::ServerReflexive,
    })
}

async fn natpmp_candidate(port: u16) -> Result<PeerCandidate> {
    ensure!(port != 0, "NAT-PMP requires a bound UDP port");
    let gateway = tokio::task::spawn_blocking(get_default_gateway).await??;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect((gateway, NATPMP_PORT)).await?;
    let mut client = new_natpmp_async_with(socket, gateway);
    client.send_public_address_request().await?;
    let Response::Gateway(external) = client.read_response_or_retry().await? else {
        anyhow::bail!("unexpected NAT-PMP gateway response");
    };
    let ip = *external.public_address();
    ensure!(
        is_public_v4(ip),
        "NAT-PMP gateway has no public IPv4 address"
    );
    client
        .send_port_mapping_request(Protocol::UDP, port, 0, MAPPING_LEASE_SECONDS)
        .await?;
    let Response::UDP(mapping) = client.read_response_or_retry().await? else {
        anyhow::bail!("unexpected NAT-PMP mapping response");
    };
    ensure!(
        mapping.private_port() == port && mapping.public_port() != 0,
        "NAT-PMP returned a different mapping"
    );
    Ok(PeerCandidate {
        address: SocketAddr::from((ip, mapping.public_port())),
        kind: CandidateKind::ServerReflexive,
    })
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

/// 单次双 STUN 服务器探测返回的 NAT 类型与 `srflx` 候选地址列表。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StunProbeOutcome {
    pub nat_type: NatType,
    pub mapped_addresses: Vec<SocketAddr>,
    pub candidates: Vec<PeerCandidate>,
}

/// 只向中转观察到的对端公网 IPv4 尝试预测端口。
pub(crate) fn symmetric_targets(
    samples: &[SocketAddr],
    authenticated_ip: Option<IpAddr>,
) -> Result<Vec<SocketAddr>> {
    let Some(IpAddr::V4(ip)) = authenticated_ip.map(|ip| ip.to_canonical()) else {
        return Ok(Vec::new());
    };
    if !is_public_v4(ip) {
        return Ok(Vec::new());
    }
    let ports = samples
        .iter()
        .take(4)
        .filter(|sample| sample.ip().to_canonical() == IpAddr::V4(ip))
        .map(SocketAddr::port)
        .filter(|port| *port >= 1_024)
        .collect::<Vec<_>>();
    if ports.len() < 2 || ports.iter().all(|port| *port == ports[0]) {
        return Ok(Vec::new());
    }
    Ok(predicted_ports(&ports)?
        .into_iter()
        .map(|port| SocketAddr::from((ip, port)))
        .collect())
}

fn predicted_ports(samples: &[u16]) -> Result<Vec<u16>> {
    let mut selected = Vec::with_capacity(SYMMETRIC_PORT_COUNT);
    let mut seen = HashSet::with_capacity(SYMMETRIC_PORT_COUNT);
    let step = i32::from(samples[1]) - i32::from(samples[0]);
    if samples.len() >= 3
        && (1..=32).contains(&step.abs())
        && samples
            .windows(2)
            .all(|pair| i32::from(pair[1]) - i32::from(pair[0]) == step)
        && let Some(last) = samples.last()
    {
        for offset in 1..=PREDICTED_PORT_COUNT {
            if let Ok(port) = u16::try_from(i32::from(*last) + offset * step)
                && port >= 1_024
                && seen.insert(port)
            {
                selected.push(port);
            }
        }
    }
    let rng = SystemRandom::new();
    let mut entropy = [0; 2 * SYMMETRIC_PORT_COUNT];
    while selected.len() < SYMMETRIC_PORT_COUNT {
        rng.fill(&mut entropy)
            .map_err(|_| anyhow::anyhow!("NAT port RNG failed"))?;
        for chunk in entropy.as_chunks::<2>().0 {
            let port = u16::from_le_bytes(*chunk);
            if port >= 1_024 && !samples.contains(&port) && seen.insert(port) {
                selected.push(port);
                if selected.len() == SYMMETRIC_PORT_COUNT {
                    break;
                }
            }
        }
    }
    Ok(selected)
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

/// 复用同一本地 UDP 套接字向多个 STUN 服务器发起探测，识别 NAT 类型并收集 `srflx` 候选。
pub async fn discover_srflx_and_nat_type(
    socket: &UdpSocket,
    stun_servers: &[SocketAddr],
    per_server_timeout: Duration,
) -> StunProbeOutcome {
    let local_addr = socket.local_addr().ok();
    let mut mapped = Vec::new();
    let mut buf = [0u8; MAX_BINDING_BYTES];
    let rng = SystemRandom::new();

    let mut probed = HashSet::new();
    'server: for &server in stun_servers
        .iter()
        .filter(|addr| probed.insert(**addr))
        .take(4)
    {
        let mut tx = [0u8; 12];
        if rng.fill(&mut tx).is_err() {
            break;
        }
        let Ok(req) = binding_request(tx) else {
            break;
        };
        let target = match (local_addr, server) {
            (Some(SocketAddr::V6(_)), SocketAddr::V4(v4)) => {
                SocketAddr::new(v4.ip().to_ipv6_mapped().into(), v4.port())
            }
            _ => server,
        };
        for _ in 0..2 {
            if let Err(error) = socket.send_to(&req, target).await {
                tracing::trace!(kind = ?error.kind(), "STUN probe could not be sent");
                continue 'server;
            }
            let deadline = Instant::now() + per_server_timeout / 2;
            while Instant::now() < deadline {
                let remain = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(remain, socket.recv_from(&mut buf)).await {
                    Ok(Ok((n, src))) => {
                        if src.ip().to_canonical() == server.ip().to_canonical()
                            && src.port() == server.port()
                            && let Some(addr) = mapped_address(&buf[..n], tx)
                        {
                            mapped.push(addr);
                            continue 'server;
                        }
                    }
                    Ok(Err(_)) => continue 'server,
                    Err(_) => break,
                }
            }
        }
    }

    let mut unique = HashSet::new();
    let mut candidates: Vec<PeerCandidate> = mapped
        .iter()
        .copied()
        .filter(|address| unique.insert(*address))
        .map(|address| PeerCandidate {
            address,
            kind: CandidateKind::ServerReflexive,
        })
        .collect();
    rank_candidates(&mut candidates);

    StunProbeOutcome {
        nat_type: classify_nat(local_addr, &mapped),
        mapped_addresses: mapped,
        candidates,
    }
}

fn classify_nat(local: Option<SocketAddr>, mapped: &[SocketAddr]) -> NatType {
    let mut ipv4 = mapped
        .iter()
        .copied()
        .filter(|addr| addr.ip().to_canonical().is_ipv4());
    let Some(first) = ipv4.next() else {
        return if mapped.is_empty() {
            NatType::UdpBlocked
        } else {
            NatType::OpenInternet
        };
    };
    let Some(second) = ipv4.next() else {
        return if local == Some(first) {
            NatType::OpenInternet
        } else {
            NatType::Unknown
        };
    };
    if first != second || ipv4.any(|addr| addr != first) {
        NatType::Symmetric
    } else if local == Some(first) {
        NatType::OpenInternet
    } else {
        NatType::Cone
    }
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

    #[tokio::test]
    async fn discovery_retransmits_after_a_lost_udp_reply() {
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = peer.local_addr().unwrap();
        let servers = [address];
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let exchange = async {
            let mut request = [0; MAX_BINDING_BYTES];
            let (first_len, _) = peer.recv_from(&mut request).await.unwrap();
            let first = request[..first_len].to_vec();
            let (len, source) = peer.recv_from(&mut request).await.unwrap();
            assert_eq!(first, request[..len]);
            let response =
                kfr_protocol::extensions::stun::binding_response(&request[..len], source).unwrap();
            peer.send_to(&response, source).await.unwrap();
        };
        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                discover_srflx_and_nat_type(&client, &servers, Duration::from_millis(400)),
                exchange
            )
        })
        .await
        .unwrap();
        assert_eq!(outcome.mapped_addresses, [client.local_addr().unwrap()]);
        assert_eq!(outcome.nat_type, NatType::OpenInternet);
    }

    #[test]
    fn classifies_nat_from_distinct_stun_targets_within_one_address_family() {
        let a = "192.0.2.1:40000".parse().unwrap();
        let b = "192.0.2.1:40003".parse().unwrap();
        let v6 = "[2001:db8::1]:40000".parse().unwrap();
        assert_eq!(classify_nat(None, &[a, v6]), NatType::Unknown);
        assert_eq!(classify_nat(None, &[a, v6, a]), NatType::Cone);
        assert_eq!(classify_nat(None, &[a, v6, b]), NatType::Symmetric);
    }

    #[test]
    fn symmetric_prediction_prefers_consistent_steps_and_limits_random_probes() {
        for (samples, first) in [
            ([40_000, 40_003, 40_006], 40_009),
            ([40_006, 40_003, 40_000], 39_997),
        ] {
            let targets = predicted_ports(&samples).unwrap();
            assert_eq!(targets[0], first);
            assert_eq!(targets.len(), 256);
            assert_eq!(targets.iter().copied().collect::<HashSet<_>>().len(), 256);
            assert!(
                targets
                    .iter()
                    .all(|port| *port >= 1_024 && !samples.contains(port))
            );
        }
        let reported = [
            "192.0.2.10:40100".parse().unwrap(),
            "192.0.2.10:40103".parse().unwrap(),
        ];
        assert!(symmetric_targets(&reported, None).unwrap().is_empty());
        assert!(
            symmetric_targets(&reported, Some("192.0.2.11".parse().unwrap()))
                .unwrap()
                .is_empty()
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
