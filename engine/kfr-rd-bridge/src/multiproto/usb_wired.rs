use std::{io, net::IpAddr};

use serde::Serialize;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct UsbInterfaceInfo {
    pub name: String,
    pub ip: IpAddr,
    pub kind: UsbInterfaceKind,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsbInterfaceKind {
    ThunderboltBridge,
    UsbNcm,
    UsbRndis,
}

pub fn classify(name: &str, description: &str, ip: IpAddr) -> Option<UsbInterfaceKind> {
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return None;
    }
    let label = format!("{name} {description}").to_ascii_lowercase();
    let tokens: Vec<_> = label.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    if tokens.iter().any(|word| word.starts_with("rndis")) || label.contains("remote ndis") {
        return Some(UsbInterfaceKind::UsbRndis);
    }
    if tokens.contains(&"ncm") || label.contains("network control model") {
        return Some(UsbInterfaceKind::UsbNcm);
    }
    let link_local = match ip {
        IpAddr::V4(ip) => ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    };
    (link_local && (label.contains("thunderbolt") || label.contains("usb4")))
        .then_some(UsbInterfaceKind::ThunderboltBridge)
}

pub fn enumerate() -> io::Result<Vec<UsbInterfaceInfo>> {
    let mut interfaces = platform::enumerate()?;
    interfaces.sort_unstable();
    interfaces.dedup();
    Ok(interfaces)
}

#[cfg(unix)]
mod platform {
    use std::{
        ffi::CStr,
        net::{Ipv4Addr, Ipv6Addr},
        ptr,
    };

    use super::*;

    struct Addresses(*mut libc::ifaddrs);

    impl Drop for Addresses {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { libc::freeifaddrs(self.0) };
            }
        }
    }

    pub(super) fn enumerate() -> io::Result<Vec<UsbInterfaceInfo>> {
        let mut addresses = Addresses(ptr::null_mut());
        if unsafe { libc::getifaddrs(&mut addresses.0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        #[cfg(target_os = "macos")]
        let descriptions = macos_descriptions();
        let mut result = Vec::new();
        let mut entry = addresses.0;
        while let Some(interface) = unsafe { entry.as_ref() } {
            entry = interface.ifa_next;
            if interface.ifa_flags & libc::IFF_UP as u32 == 0 || interface.ifa_name.is_null() {
                continue;
            }
            let Some(ip) = (unsafe { ip_address(interface.ifa_addr) }) else {
                continue;
            };
            let name = unsafe { CStr::from_ptr(interface.ifa_name) }.to_string_lossy();
            #[cfg(target_os = "macos")]
            let description = descriptions
                .get(name.as_ref())
                .map(String::as_str)
                .unwrap_or("");
            #[cfg(target_os = "linux")]
            let driver = std::fs::read_link(format!("/sys/class/net/{name}/device/driver"));
            #[cfg(target_os = "linux")]
            let description = driver
                .as_ref()
                .ok()
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .unwrap_or("");
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let description = "";
            if let Some(kind) = classify(&name, description, ip) {
                result.push(UsbInterfaceInfo {
                    name: name.into_owned(),
                    ip,
                    kind,
                });
            }
        }
        Ok(result)
    }

    #[cfg(target_os = "macos")]
    fn macos_descriptions() -> std::collections::HashMap<String, String> {
        use system_configuration::{
            core_foundation::{base::TCFType, string::CFString},
            network_configuration::{SCNetworkService, get_interfaces},
            preferences::SCPreferences,
            sys::network_configuration::SCNetworkServiceGetName,
        };

        let mut descriptions: std::collections::HashMap<_, _> = get_interfaces()
            .iter()
            .filter_map(|interface| {
                Some((
                    interface.bsd_name()?.to_string(),
                    interface.display_name()?.to_string(),
                ))
            })
            .collect();
        // Thunderbolt Bridge 的 IP 在软件桥接接口上，物理端口可能没有 IP。
        let prefs = SCPreferences::default(&CFString::new("KenFutRemote"));
        for service in SCNetworkService::get_services(&prefs).iter() {
            let Some(name) = service
                .network_interface()
                .and_then(|interface| interface.bsd_name())
            else {
                continue;
            };
            let label = unsafe { SCNetworkServiceGetName(service.as_concrete_TypeRef()) };
            if !label.is_null() {
                let label = unsafe { CFString::wrap_under_get_rule(label) };
                let description = descriptions.entry(name.to_string()).or_default();
                description.push(' ');
                description.push_str(&label.to_string());
            }
        }
        descriptions
    }

    unsafe fn ip_address(addr: *const libc::sockaddr) -> Option<IpAddr> {
        match i32::from(unsafe { addr.as_ref()? }.sa_family) {
            libc::AF_INET => {
                let addr = unsafe { &*addr.cast::<libc::sockaddr_in>() };
                Some(Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes()).into())
            }
            libc::AF_INET6 => {
                let addr = unsafe { &*addr.cast::<libc::sockaddr_in6>() };
                let octets = addr.sin6_addr.s6_addr;
                Some(Ipv6Addr::from(octets).into())
            }
            _ => None,
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        net::{Ipv4Addr, Ipv6Addr},
        ptr, slice,
    };

    use windows_sys::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR},
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
                GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{
            AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS,
        },
    };

    use super::*;

    pub(super) fn enumerate() -> io::Result<Vec<UsbInterfaceInfo>> {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size = 15_000;
        for _ in 0..3 {
            let mut storage = vec![0_u64; (size as usize).div_ceil(size_of::<u64>())];
            let entry = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            match unsafe {
                GetAdaptersAddresses(AF_UNSPEC.into(), flags, ptr::null(), entry, &mut size)
            } {
                NO_ERROR => return Ok(unsafe { collect(entry) }),
                ERROR_NO_DATA => return Ok(Vec::new()),
                ERROR_BUFFER_OVERFLOW => continue,
                status => return Err(io::Error::from_raw_os_error(status as i32)),
            }
        }
        Err(io::Error::from_raw_os_error(ERROR_BUFFER_OVERFLOW as i32))
    }

    unsafe fn collect(mut entry: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<UsbInterfaceInfo> {
        let mut result = Vec::new();
        while let Some(adapter) = unsafe { entry.as_ref() } {
            entry = adapter.Next;
            if adapter.OperStatus != IfOperStatusUp {
                continue;
            }
            let name = unsafe { wide_string(adapter.FriendlyName) };
            let description = unsafe { wide_string(adapter.Description) };
            let mut unicast = adapter.FirstUnicastAddress;
            while let Some(address) = unsafe { unicast.as_ref() } {
                unicast = address.Next;
                if let Some(ip) = unsafe { ip_address(&address.Address) }
                    && let Some(kind) = classify(&name, &description, ip)
                {
                    result.push(UsbInterfaceInfo {
                        name: name.clone(),
                        ip,
                        kind,
                    });
                }
            }
        }
        result
    }

    unsafe fn ip_address(addr: &SOCKET_ADDRESS) -> Option<IpAddr> {
        match unsafe { addr.lpSockaddr.as_ref()? }.sa_family {
            AF_INET if addr.iSockaddrLength as usize >= size_of::<SOCKADDR_IN>() => {
                let addr = unsafe { &*addr.lpSockaddr.cast::<SOCKADDR_IN>() };
                Some(Ipv4Addr::from(unsafe { addr.sin_addr.S_un.S_addr }.to_ne_bytes()).into())
            }
            AF_INET6 if addr.iSockaddrLength as usize >= size_of::<SOCKADDR_IN6>() => {
                let addr = unsafe { &*addr.lpSockaddr.cast::<SOCKADDR_IN6>() };
                Some(Ipv6Addr::from(unsafe { addr.sin6_addr.u.Byte }).into())
            }
            _ => None,
        }
    }

    unsafe fn wide_string(start: *const u16) -> String {
        if start.is_null() {
            return String::new();
        }
        let mut len = 0;
        while unsafe { *start.add(len) } != 0 {
            len += 1;
        }
        String::from_utf16_lossy(unsafe { slice::from_raw_parts(start, len) })
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::*;

    pub(super) fn enumerate() -> io::Result<Vec<UsbInterfaceInfo>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "USB network enumeration is unavailable",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{UsbInterfaceKind::*, *};

    #[test]
    fn recognizes_driver_and_bridge_metadata_without_mislabeling_wifi() {
        for (name, desc, ip, kind) in [
            (
                "en5",
                "Thunderbolt Bridge",
                "169.254.0.7",
                Some(ThunderboltBridge),
            ),
            ("bridge0", "USB4 P2P", "fe80::73", Some(ThunderboltBridge)),
            ("Ethernet", "USB CDC-NCM", "192.168.4.2", Some(UsbNcm)),
            ("usb0", "rndis_host", "192.168.3.2", Some(UsbRndis)),
            (
                "Ethernet 4",
                "Remote NDIS Compatible Device",
                "172.16.0.2",
                Some(UsbRndis),
            ),
            ("en0", "Wi-Fi", "fe80::73", None),
            ("bridge0", "Bridge", "169.254.4.7", None),
            ("en5", "Thunderbolt", "192.168.0.2", None),
        ] {
            assert_eq!(classify(name, desc, ip.parse().unwrap()), kind);
        }
    }
}
