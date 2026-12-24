public enum StreamTransportMode: String, Codable, CaseIterable, Sendable {
    case auto
    case usbWired = "usb_wired"
    case lanDirect = "lan_direct"
    case ipv6Direct = "ipv6_direct"
    case kfrUdpFec = "kfr_udp_fec"
    case rustDeskCompat = "rustdesk_compat"

    public var displayName: String {
        switch self {
        case .auto: "自动"
        case .usbWired: "USB 有线"
        case .lanDirect: "局域网直连"
        case .ipv6Direct: "IPv6 直连"
        case .kfrUdpFec: "UDP-FEC"
        case .rustDeskCompat: "RustDesk 兼容"
        }
    }

    public static func routeLabel(transportTier: String?, routeTag: String?) -> String {
        guard let route = [transportTier, routeTag].compactMap({ $0 }).first(where: { !$0.isEmpty }) else {
            return "等待连接"
        }
        switch route.lowercased() {
        case "usb_wired", "usb-wired": return "USB-Wired"
        case "lan_direct", "lan": return "LAN"
        case "ipv6_direct", "ipv6", "wg-p2p-ipv6-pq", "wg-p2p-ipv6": return "IPv6 直连"
        case "kfr_udp_fec", "udp-fec": return "UDP-FEC"
        case "tailscale_vip": return "Tailscale"
        case "rustdesk_compat": return "RustDesk 兼容"
        case "ws_relay", "ws-relay": return "HTTPS 隧道中继"
        case "derp-relay-pq", "derp-relay", "quic-relay-pq", "quic-relay", "relay": return "中继"
        case "wg-p2p-cone-pq", "wg-p2p-cone", "wg-p2p-nat4-pq", "wg-p2p-nat4", "wg", "p2p", "direct":
            return "直连"
        default: return route
        }
    }
}

enum StreamBitratePreset: UInt32, CaseIterable, Sendable {
    case auto = 0, mbps10 = 10, mbps25 = 25, mbps50 = 50, mbps100 = 100, mbps200 = 200, mbps500 = 500

    var displayName: String { Self.label(for: rawValue) }
    static func label(for bitrate: UInt32) -> String { bitrate == 0 ? "Auto" : "\(bitrate) Mbps" }
}

struct KfrRdTransportModeSetting: Decodable, Sendable {
    struct USBInterface: Decodable, Sendable {
        enum Kind: String, Decodable, Sendable {
            case thunderboltBridge = "thunderbolt_bridge"
            case usbNcm = "usb_ncm"
            case usbRndis = "usb_rndis"
        }

        let name: String
        let ip: String
        let kind: Kind
    }

    let mode: StreamTransportMode
    let usbInterfaces: [USBInterface]
}

struct KfrRdTransportModeReply: Decodable, Sendable {
    let ok: Bool
    let mode: StreamTransportMode
}

struct KfrRdStreamBitrateSetting: Decodable, Sendable {
    let bitrateMbps: UInt32
    let chroma444: Bool
    let ok: Bool?
}

extension KfrRdBridge {
    func setTransportMode(_ mode: StreamTransportMode, peerId: String? = nil,
                          sessionHandle: UInt64? = nil) throws -> KfrRdTransportModeReply {
        struct Parameters: Encodable {
            let mode: StreamTransportMode
            let peer_id: String?
            let session_handle: UInt64?
        }
        return try call("set_transport_mode", json: Self.json(
            Parameters(mode: mode, peer_id: peerId, session_handle: sessionHandle)))
    }

    func getTransportMode() throws -> KfrRdTransportModeSetting {
        try call("get_transport_mode")
    }

    func setStreamBitrate(_ bitrateMbps: UInt32, chroma444: Bool, peerId: String? = nil,
                          sessionHandle: UInt64? = nil) throws -> KfrRdStreamBitrateSetting {
        struct Parameters: Encodable {
            let bitrate_mbps: UInt32
            let chroma_444: Bool
            let peer_id: String?
            let session_handle: UInt64?
        }
        let parameters = Parameters(bitrate_mbps: bitrateMbps, chroma_444: chroma444,
                                    peer_id: peerId, session_handle: sessionHandle)
        return try call("set_stream_bitrate", json: Self.json(parameters))
    }

    func getStreamBitrate() throws -> KfrRdStreamBitrateSetting {
        try call("get_stream_bitrate")
    }

    func getAutoLockOnDisconnect() throws -> Bool {
        struct Reply: Decodable { let enabled: Bool }
        let result: Reply = try call("get_auto_lock_on_disconnect")
        return result.enabled
    }

    func setAutoLockOnDisconnect(_ enabled: Bool) throws -> Bool {
        struct Parameters: Encodable { let enabled: Bool }
        struct Reply: Decodable {
            let ok: Bool
            let enabled: Bool
        }
        let result: Reply = try call("set_auto_lock_on_disconnect", json: Self.json(Parameters(enabled: enabled)))
        guard result.ok else { throw KfrRdBridgeError.rejected("更新断开连接时自动锁屏设置") }
        return result.enabled
    }
}

extension KfrRdService {
    func setTransportMode(_ mode: StreamTransportMode, peerId: String? = nil,
                          sessionHandle: UInt64? = nil) throws -> KfrRdTransportModeReply {
        try connection().setTransportMode(mode, peerId: peerId, sessionHandle: sessionHandle)
    }

    func getTransportMode() throws -> KfrRdTransportModeSetting {
        try connection().getTransportMode()
    }

    func setStreamBitrate(_ bitrateMbps: UInt32, chroma444: Bool, peerId: String? = nil,
                          sessionHandle: UInt64? = nil) throws -> KfrRdStreamBitrateSetting {
        try connection().setStreamBitrate(bitrateMbps, chroma444: chroma444,
                                          peerId: peerId, sessionHandle: sessionHandle)
    }

    func getStreamBitrate() throws -> KfrRdStreamBitrateSetting {
        try connection().getStreamBitrate()
    }

    func getAutoLockOnDisconnect() throws -> Bool {
        try connection().getAutoLockOnDisconnect()
    }

    func setAutoLockOnDisconnect(_ enabled: Bool) throws -> Bool {
        try connection().setAutoLockOnDisconnect(enabled)
    }
}
