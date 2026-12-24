pub mod pacer;
pub mod rs_fec;
pub mod udp_fec;
pub mod usb_wired;
pub mod ws_signal_client;
pub(crate) mod doctor;
mod udp_channel;
mod video_session;

use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr, UdpSocket},
};

use serde::{Deserialize, Serialize};

pub(crate) mod settings;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportMode {
    #[default]
    Auto,
    UsbWired,
    LanDirect,
    Ipv6Direct,
    KfrUdpFec,
    RustdeskCompat,
}

impl TransportMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::UsbWired => "usb_wired",
            Self::LanDirect => "lan_direct",
            Self::Ipv6Direct => "ipv6_direct",
            Self::KfrUdpFec => "kfr_udp_fec",
            Self::RustdeskCompat => "rustdesk_compat",
        }
    }

    pub fn from_option(value: &str) -> Result<Self, &'static str> {
        use serde::de::value::{Error, StrDeserializer};
        if value.is_empty() {
            return Ok(Self::Auto);
        }
        Self::deserialize(StrDeserializer::<Error>::new(value))
            .map_err(|_| "Invalid transport mode")
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportTier {
    UsbWired,
    LanDirect,
    TailscaleVip,
    Ipv6Direct,
    Ipv4Punched,
    KfrUdpFec,
    #[default]
    RustdeskCompat,
    Relay,
    WsRelay,
}

impl TransportTier {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::UsbWired => "usb_wired",
            Self::LanDirect => "lan_direct",
            Self::TailscaleVip => "tailscale_vip",
            Self::Ipv6Direct => "ipv6_direct",
            Self::Ipv4Punched => "ipv4_punched",
            Self::KfrUdpFec => "kfr_udp_fec",
            Self::RustdeskCompat => "rustdesk_compat",
            Self::Relay => "relay",
            Self::WsRelay => "ws_relay",
        }
    }

    pub fn unpaced(self) -> bool {
        matches!(self, Self::UsbWired | Self::LanDirect)
    }

    pub fn bypass_abr(self) -> bool {
        self == Self::UsbWired
    }

    pub fn bitrate_ceiling_mbps(self) -> u32 {
        librustdesk::StreamBitrate::route_ceiling_mbps(self == Self::LanDirect, self == Self::UsbWired)
    }

    pub(crate) fn ceiling_reason(self) -> &'static str {
        match self {
            Self::UsbWired => "usb_wired",
            Self::LanDirect => "lan_direct",
            Self::Relay | Self::WsRelay => "public_relay_cap",
            _ => "direct_cap",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AvailableRoutes {
    pub usb_wired: bool,
    pub lan_direct: bool,
    pub tailscale_vip: bool,
    pub ipv6_direct: bool,
    pub kfr_udp_fec: bool,
    pub rustdesk_compat: bool,
    pub relay: bool,
}

pub(crate) fn preferred_direct_candidates(
    mode: TransportMode,
    addresses: &[SocketAddr],
    interfaces: &[usb_wired::UsbInterfaceInfo],
) -> Vec<(SocketAddr, &'static str)> {
    use TransportTier::*;
    if matches!(
        mode,
        TransportMode::RustdeskCompat | TransportMode::KfrUdpFec
    ) {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut candidates: Vec<_> = addresses
        .iter()
        .copied()
        .filter(|addr| addr.port() != 0 && seen.insert(*addr))
        .filter_map(|addr| {
            let ip = addr.ip().to_canonical();
            let label = if is_tailscale(ip) {
                "Tailscale"
            } else {
                match ip {
                    IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() => "LAN",
                    IpAddr::V6(ip) if ip.is_unique_local() || ip.is_unicast_link_local() => "LAN",
                    IpAddr::V6(ip) if ip.segments()[0] & 0xe000 == 0x2000 => "IPv6",
                    _ => return None,
                }
            };
            let usb_wired = !interfaces.is_empty()
                && route_source(addr)
                    .is_some_and(|local| interfaces.iter().any(|interface| interface.ip == local));
            let routes = AvailableRoutes {
                usb_wired,
                lan_direct: label == "LAN",
                tailscale_vip: label == "Tailscale",
                ipv6_direct: label == "IPv6",
                ..AvailableRoutes::default()
            };
            let rank = match routes.select(mode)? {
                UsbWired => 0,
                LanDirect => 1,
                TailscaleVip => 2,
                Ipv6Direct => 3,
                _ => return None,
            };
            Some((rank, addr, label))
        })
        .collect();
    candidates.sort_unstable();
    let Some(&(best, _, _)) = candidates.first() else {
        return Vec::new();
    };
    candidates
        .into_iter()
        .take_while(|(rank, _, _)| *rank == best)
        .take(8)
        .map(|(_, addr, label)| (addr, label))
        .collect()
}

fn route_source(address: SocketAddr) -> Option<IpAddr> {
    let socket = UdpSocket::bind(if address.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .ok()?;
    socket.connect(address).ok()?;
    Some(socket.local_addr().ok()?.ip().to_canonical())
}

fn is_tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => matches!(ip.octets(), [100, 64..=127, ..]),
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    }
}

fn media_tier(peer: SocketAddr, nominated: TransportTier) -> TransportTier {
    if matches!(nominated, TransportTier::Relay | TransportTier::WsRelay) {
        return nominated;
    }
    let ip = peer.ip().to_canonical();
    if is_link_local(ip)
        || route_source(peer).is_some_and(|local| {
            usb_wired::enumerate()
                .is_ok_and(|interfaces| interfaces.iter().any(|interface| interface.ip == local))
        })
    {
        return TransportTier::UsbWired;
    }
    if nominated == TransportTier::UsbWired {
        return if is_tailscale(ip) {
            TransportTier::TailscaleVip
        } else if ip.is_ipv6() {
            TransportTier::Ipv6Direct
        } else {
            TransportTier::LanDirect
        };
    }
    nominated
}

pub(crate) fn active_media_tier(route: librustdesk::kfr_video::MediaRoute) -> TransportTier {
    use TransportTier::*;
    match route.tier {
        "relay" => Relay,
        "ws_relay" => WsRelay,
        "usb_wired" => UsbWired,
        _ if is_link_local(route.peer.ip().to_canonical()) => UsbWired,
        "lan_direct" => LanDirect,
        "tailscale_vip" => TailscaleVip,
        "ipv6_direct" => Ipv6Direct,
        "ipv4_punched" => Ipv4Punched,
        _ => KfrUdpFec,
    }
}

impl AvailableRoutes {
    pub(crate) fn with_media(mut self, tier: TransportTier) -> Self {
        self.usb_wired |= tier == TransportTier::UsbWired;
        self.lan_direct |= tier == TransportTier::LanDirect;
        self.tailscale_vip |= tier == TransportTier::TailscaleVip;
        self.ipv6_direct |= tier == TransportTier::Ipv6Direct;
        self.kfr_udp_fec = true;
        self
    }

    pub fn select(self, mode: TransportMode) -> Option<TransportTier> {
        use TransportTier::*;

        let preferred = match mode {
            TransportMode::Auto => [
                (self.usb_wired, UsbWired),
                (self.lan_direct, LanDirect),
                (self.tailscale_vip, TailscaleVip),
                (self.ipv6_direct, Ipv6Direct),
                (self.kfr_udp_fec, KfrUdpFec),
            ]
            .into_iter()
            .find_map(|(available, tier)| available.then_some(tier)),
            TransportMode::UsbWired => self.usb_wired.then_some(UsbWired),
            TransportMode::LanDirect => self.lan_direct.then_some(LanDirect),
            TransportMode::Ipv6Direct => self.ipv6_direct.then_some(Ipv6Direct),
            TransportMode::KfrUdpFec => self.kfr_udp_fec.then_some(KfrUdpFec),
            TransportMode::RustdeskCompat => self.rustdesk_compat.then_some(RustdeskCompat),
        };
        preferred
            .or(self.rustdesk_compat.then_some(RustdeskCompat))
            .or(self.relay.then_some(Relay))
    }

    /// 物理接口存在时仍需确认连接使用该接口的地址。
    pub fn from_rustdesk(
        direct: bool,
        local_ip: IpAddr,
        direct_type: &str,
        interfaces: &[usb_wired::UsbInterfaceInfo],
    ) -> Self {
        if !direct {
            return Self {
                relay: true,
                ..Self::default()
            };
        }
        let local_ip = local_ip.to_canonical();
        let usb_wired = is_link_local(local_ip)
            || interfaces.iter().any(|interface| interface.ip == local_ip);
        let tailscale_vip = direct_type == "Tailscale" || is_tailscale(local_ip);
        Self {
            usb_wired,
            lan_direct: direct_type == "LAN" && !tailscale_vip,
            tailscale_vip,
            ipv6_direct: !tailscale_vip && (local_ip.is_ipv6() || direct_type == "IPv6"),
            rustdesk_compat: true,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{TransportMode as Mode, TransportTier as Tier, *};

    #[test]
    fn automatic_selection_uses_the_highest_available_tier() {
        let tiers = [
            Tier::UsbWired, Tier::LanDirect, Tier::TailscaleVip, Tier::Ipv6Direct,
            Tier::KfrUdpFec, Tier::RustdeskCompat, Tier::Relay,
        ];
        let mut routes = AvailableRoutes {
            usb_wired: true,
            lan_direct: true,
            tailscale_vip: true,
            ipv6_direct: true,
            kfr_udp_fec: true,
            rustdesk_compat: true,
            relay: true,
        };
        for tier in tiers {
            assert_eq!(routes.select(Mode::Auto), Some(tier));
            match tier {
                Tier::UsbWired => routes.usb_wired = false,
                Tier::LanDirect => routes.lan_direct = false,
                Tier::TailscaleVip => routes.tailscale_vip = false,
                Tier::Ipv6Direct => routes.ipv6_direct = false,
                Tier::Ipv4Punched => unreachable!("Selects from the existing RustDesk transport tiers"),
                Tier::KfrUdpFec => routes.kfr_udp_fec = false,
                Tier::RustdeskCompat => routes.rustdesk_compat = false,
                Tier::Relay | Tier::WsRelay => routes.relay = false,
            }
        }
        assert_eq!(routes.select(Mode::Auto), None);
    }

    #[test]
    fn respects_overrides_and_reports_only_available_routes() {
        let routes = AvailableRoutes {
            usb_wired: true,
            lan_direct: true,
            tailscale_vip: true,
            ipv6_direct: true,
            kfr_udp_fec: true,
            rustdesk_compat: true,
            relay: true,
        };
        assert_eq!(routes.select(Mode::Auto), Some(Tier::UsbWired));
        assert_eq!(routes.select(Mode::LanDirect), Some(Tier::LanDirect));
        assert_eq!(routes.select(Mode::Ipv6Direct), Some(Tier::Ipv6Direct));
        assert_eq!(routes.select(Mode::KfrUdpFec), Some(Tier::KfrUdpFec));
        assert_eq!(
            routes.select(Mode::RustdeskCompat),
            Some(Tier::RustdeskCompat)
        );
        let v6 = AvailableRoutes {
            ipv6_direct: true,
            relay: true,
            ..AvailableRoutes::default()
        };
        assert_eq!(v6.select(Mode::Auto), Some(Tier::Ipv6Direct));
        assert_eq!(v6.select(Mode::UsbWired), Some(Tier::Relay));
        assert!(Tier::UsbWired.bypass_abr());
        assert!(Tier::LanDirect.unpaced());
        assert_eq!(Tier::UsbWired.bitrate_ceiling_mbps(), 500);
    }

    #[test]
    fn a_connected_usb_adapter_does_not_turn_a_relay_or_wifi_into_usb() {
        let interfaces = [usb_wired::UsbInterfaceInfo {
            name: "en5".into(),
            ip: "169.254.0.2".parse().unwrap(),
            kind: usb_wired::UsbInterfaceKind::ThunderboltBridge,
        }];
        let usb_ip = interfaces[0].ip;
        assert_eq!(
            AvailableRoutes::from_rustdesk(true, usb_ip, "LAN", &interfaces).select(Mode::Auto),
            Some(Tier::UsbWired)
        );
        assert_eq!(
            AvailableRoutes::from_rustdesk(false, usb_ip, "LAN", &interfaces).select(Mode::Auto),
            Some(Tier::Relay)
        );
        assert_eq!(
            AvailableRoutes::from_rustdesk(
                true,
                "192.168.0.2".parse().unwrap(),
                "LAN",
                &interfaces
            )
            .select(Mode::Auto),
            Some(Tier::LanDirect)
        );
    }

    #[test]
    fn udp_link_local_winner_activates_usb_even_with_relayed_control() {
        let peer = "169.254.0.2:21118".parse().unwrap();
        let tier = media_tier(peer, Tier::LanDirect);
        let routes = AvailableRoutes { relay: true, ..Default::default() }.with_media(tier);
        assert_eq!(tier, Tier::UsbWired);
        assert!(routes.usb_wired);
        assert!(routes.select(Mode::Auto).unwrap().bypass_abr());
    }
}
