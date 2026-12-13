use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use hbb_common::tokio::{self, sync::mpsc, time::timeout};
use serde::{Deserialize, Serialize};

use super::super::{
    TransportTier, is_tailscale,
    udp_channel::{MediaEndpoint, canonical},
    usb_wired,
};
use super::{MAX_CANDIDATES, REQUEST_TIMEOUT, SignalConfig};

const CANDIDATE_REFRESH: Duration = Duration::from_secs(10);
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[repr(u8)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Usb,
    Lan,
    Tailscale,
    Ipv6,
    Srflx,
}

impl CandidateKind {
    pub(crate) fn priority(self) -> usize {
        match self {
            Self::Usb => 0,
            Self::Lan | Self::Tailscale => 1,
            Self::Ipv6 => 2,
            Self::Srflx => 3,
        }
    }

    pub fn tier(self) -> TransportTier {
        match self {
            Self::Usb => TransportTier::UsbWired,
            Self::Lan => TransportTier::LanDirect,
            Self::Tailscale => TransportTier::TailscaleVip,
            Self::Ipv6 => TransportTier::Ipv6Direct,
            Self::Srflx => TransportTier::Ipv4Punched,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Candidate {
    pub kind: CandidateKind,
    pub addr: SocketAddr,
}

impl Candidate {
    pub(crate) fn is_usable(&self) -> bool {
        let ip = self.addr.ip();
        self.addr.port() != 0
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && ip != IpAddr::V4(std::net::Ipv4Addr::BROADCAST)
    }

    pub(crate) fn tier_from_wire(kind: u8) -> Option<TransportTier> {
        [
            CandidateKind::Usb,
            CandidateKind::Lan,
            CandidateKind::Tailscale,
            CandidateKind::Ipv6,
            CandidateKind::Srflx,
        ]
        .get(usize::from(kind))
        .map(|kind| kind.tier())
    }
}
pub(super) async fn refresh_candidates(
    config: &SignalConfig,
    endpoint: &MediaEndpoint,
    updates: mpsc::Sender<(Vec<Candidate>, Option<SocketAddr>)>,
) {
    let Ok(port) = endpoint.local_port() else {
        return;
    };
    let mut interval = tokio::time::interval(CANDIDATE_REFRESH);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let (stun, relay, local) = tokio::join!(
            resolve(&config.stun),
            resolve(&config.relay),
            tokio::task::spawn_blocking(move || local_candidates(port))
        );
        let Ok(mut candidates) = local else { return };
        let mut reflexive = None;
        for server in [stun, relay].into_iter().flatten() {
            if let Ok(address) = endpoint.reflexive_address(server).await {
                reflexive = Some(Candidate {
                    kind: CandidateKind::Srflx,
                    addr: address,
                });
                break;
            }
        }
        candidates.truncate(MAX_CANDIDATES - usize::from(reflexive.is_some()));
        candidates.extend(reflexive);
        if updates.send((candidates, relay)).await.is_err() {
            return;
        }
    }
}

async fn resolve(host: &str) -> Option<SocketAddr> {
    if host.is_empty() {
        return None;
    }
    let addresses: Vec<_> = timeout(REQUEST_TIMEOUT, tokio::net::lookup_host(host))
        .await
        .ok()?
        .ok()?
        .map(canonical)
        .collect();
    addresses
        .iter()
        .copied()
        .find(SocketAddr::is_ipv4)
        .or_else(|| addresses.first().copied())
}

fn local_candidates(port: u16) -> Vec<Candidate> {
    let usb: HashSet<_> = match usb_wired::enumerate() {
        Ok(interfaces) => interfaces
            .into_iter()
            .map(|interface| interface.ip)
            .collect(),
        Err(error) => {
            hbb_common::throttled_log!(
                Duration::from_secs(30),
                warn,
                "USB media interface discovery failed: {}",
                error.kind()
            );
            HashSet::new()
        }
    };
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(error) => {
            hbb_common::throttled_log!(
                Duration::from_secs(30),
                warn,
                "Media interface discovery failed: {}",
                error.kind()
            );
            return Vec::new();
        }
    };
    let mut candidates: Vec<_> = interfaces
        .into_iter()
        .filter(|interface| interface.is_oper_up() && !interface.is_loopback())
        .filter_map(|interface| {
            let ip = interface.ip();
            let mut addr = SocketAddr::new(ip, port);
            if let SocketAddr::V6(v6) = &mut addr
                && v6.ip().is_unicast_link_local()
            {
                v6.set_scope_id(interface.index?);
            }
            let kind = match ip {
                _ if usb.contains(&ip) => CandidateKind::Usb,
                _ if is_tailscale(ip) => CandidateKind::Tailscale,
                IpAddr::V4(_) => CandidateKind::Lan,
                IpAddr::V6(ip) if ip.segments()[0] & 0xe000 == 0x2000 => CandidateKind::Ipv6,
                _ => return None,
            };
            Some(Candidate { kind, addr })
        })
        .filter(Candidate::is_usable)
        .collect();
    candidates.sort_by_key(|candidate| (candidate.kind, candidate.addr));
    candidates.dedup();
    candidates
}

pub(super) fn scoped_candidates(remote: Vec<Candidate>, local: &[Candidate]) -> Vec<Candidate> {
    let usb_scopes: HashSet<_> = local
        .iter()
        .filter_map(|candidate| match candidate.addr {
            SocketAddr::V6(addr)
                if candidate.kind == CandidateKind::Usb && addr.scope_id() != 0 =>
            {
                Some(addr.scope_id())
            }
            _ => None,
        })
        .collect();
    let mut candidates = Vec::new();
    for candidate in remote {
        if let SocketAddr::V6(addr) = candidate.addr
            && addr.ip().is_unicast_link_local()
        {
            // IPv6 scope ID 只在各自设备上有效。
            candidates.extend(usb_scopes.iter().map(|scope| Candidate {
                addr: std::net::SocketAddrV6::new(*addr.ip(), addr.port(), 0, *scope).into(),
                ..candidate
            }));
        } else {
            candidates.push(candidate);
        }
    }
    candidates.sort_by_key(|candidate| (candidate.kind, candidate.addr));
    candidates.dedup();
    candidates.truncate(MAX_CANDIDATES);
    candidates
}
