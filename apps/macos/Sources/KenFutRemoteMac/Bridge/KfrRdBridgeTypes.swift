import Foundation

enum KfrRdBridgeError: LocalizedError, Equatable {
    case libraryUnavailable
    case missingSymbol(String)
    case unsupportedVersion(UInt32)
    case nativeError(String, Int32)
    case invalidResponse(String)
    case rejected(String)
    case assemblyInstallFailed(String)
    case invalidServerConfig
    case invalidText
    case connectionFailed

    var errorDescription: String? {
        switch self {
        case .libraryUnavailable: "无法加载 RustDesk 连接组件，请检查应用安装。"
        case .missingSymbol(let symbol): "RustDesk 连接组件缺少 \(symbol)，请安装匹配版本。"
        case .unsupportedVersion(let version): "RustDesk 连接组件版本为 \(version)，请安装 ABI 1 版本。"
        case .nativeError(let operation, let code): "\(operation)失败（\(code)），请检查设置或连接后重试。"
        case .invalidResponse(let operation): "\(operation)失败，请检查 RustDesk 连接组件与服务器设置。"
        case .rejected(let operation): "\(operation)未完成，请检查服务器配置或权限后重试。"
        case .assemblyInstallFailed(let message): message
        case .invalidServerConfig: "配置格式不正确，请检查 ID 服务器及其余三项。"
        case .invalidText: "输入含有无效字符，请检查后重试。"
        case .connectionFailed: "无法创建远程会话，请检查设备 ID、密码和服务器设置。"
        }
    }
}

struct KfrRdLocalIdentity: Decodable, Sendable {
    let deviceId: String
    let oneTimePassword: String
    let onlineState: KfrRdOnlineState
    let accountUsername: String?
    let formattedId: String?

    var displayDeviceId: String { formattedId ?? kfrFormatDeviceId(deviceId) }
}

enum KfrRdOnlineState: Decodable, Sendable {
    case label(String)
    case value(Int)
    case reachable(Bool)

    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer()
        if let label = try? value.decode(String.self) { self = .label(label) }
        else if let number = try? value.decode(Int.self) { self = .value(number) }
        else { self = .reachable(try value.decode(Bool.self)) }
    }
}

struct KfrRdPassword: Decodable, Sendable {
    let oneTimePassword: String
}

struct KfrRdSessionCapabilities: Decodable, Equatable, Sendable {
    let liveFpsSwitch: Bool
    let liveDisplaySwitch: Bool
    let livePrivacyMode: Bool
    let liveBitrateSwitch: Bool
    let liveTransportSwitch: Bool
    let clipboard: Bool
    let sas: Bool
    let gamepad: Bool

    static let rustdeskDefault = KfrRdSessionCapabilities(
        liveFpsSwitch: true,
        liveDisplaySwitch: true,
        livePrivacyMode: true,
        liveBitrateSwitch: true,
        liveTransportSwitch: true,
        clipboard: true,
        sas: true,
        gamepad: false
    )

    static let moonlightDefault = KfrRdSessionCapabilities(
        liveFpsSwitch: false,
        liveDisplaySwitch: false,
        livePrivacyMode: false,
        liveBitrateSwitch: false,
        liveTransportSwitch: false,
        clipboard: false,
        sas: false,
        gamepad: true
    )

    init(
        liveFpsSwitch: Bool = true,
        liveDisplaySwitch: Bool = true,
        livePrivacyMode: Bool = true,
        liveBitrateSwitch: Bool = true,
        liveTransportSwitch: Bool = true,
        clipboard: Bool = true,
        sas: Bool = true,
        gamepad: Bool = false
    ) {
        self.liveFpsSwitch = liveFpsSwitch
        self.liveDisplaySwitch = liveDisplaySwitch
        self.livePrivacyMode = livePrivacyMode
        self.liveBitrateSwitch = liveBitrateSwitch
        self.liveTransportSwitch = liveTransportSwitch
        self.clipboard = clipboard
        self.sas = sas
        self.gamepad = gamepad
    }

    private enum CodingKeys: String, CodingKey {
        case liveFpsSwitch = "live_fps_switch"
        case liveDisplaySwitch = "live_display_switch"
        case livePrivacyMode = "live_privacy_mode"
        case liveBitrateSwitch = "live_bitrate_switch"
        case liveTransportSwitch = "live_transport_switch"
        case clipboard, sas, gamepad
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        liveFpsSwitch = (try? container.decodeIfPresent(Bool.self, forKey: .liveFpsSwitch)) ?? true
        liveDisplaySwitch = (try? container.decodeIfPresent(Bool.self, forKey: .liveDisplaySwitch)) ?? true
        livePrivacyMode = (try? container.decodeIfPresent(Bool.self, forKey: .livePrivacyMode)) ?? true
        liveBitrateSwitch = (try? container.decodeIfPresent(Bool.self, forKey: .liveBitrateSwitch)) ?? true
        liveTransportSwitch = (try? container.decodeIfPresent(Bool.self, forKey: .liveTransportSwitch)) ?? true
        clipboard = (try? container.decodeIfPresent(Bool.self, forKey: .clipboard)) ?? true
        sas = (try? container.decodeIfPresent(Bool.self, forKey: .sas)) ?? true
        gamepad = (try? container.decodeIfPresent(Bool.self, forKey: .gamepad)) ?? false
    }
}

struct KfrRdSessionStats: Decodable, Sendable {
    let fps: Double
    let rttMs: Double
    let routeTag: String
    let codec: String
    let width: UInt32
    let height: UInt32
    let bitrateKbps: Double
    let transportTier: String?
    let fecRecoveryRate: Double?
    let targetBitrateMbps: Double?
    let actualBitrateMbps: Double?
    let displayRefreshHz: UInt32?
    let effectiveCeilingMbps: UInt32?
    let ceilingReason: String?
    let engine: String?
    let engineFallbackReason: String?
    let rxFps: Int?
    let decodeFps: Int?
    let lastFrameAgeMs: UInt64?
    let lastPeerActivityAgeMs: UInt64?
    let capabilities: KfrRdSessionCapabilities

    var engineLabel: String? {
        engine.map { PreferredStreamEngine.sessionLabel($0, fallbackReason: engineFallbackReason) }
    }

    private enum CodingKeys: String, CodingKey {
        case fps, codec, width, height, engine, capabilities
        case rttMs = "rtt_ms", routeTag = "route_tag", bitrateKbps = "bitrate_kbps"
        case transportTier = "transport_tier", fecRecoveryRate = "fec_recovery_rate"
        case targetBitrateMbps = "target_bitrate_mbps", actualBitrateMbps = "actual_bitrate_mbps"
        case displayRefreshHz = "display_refresh_hz"
        case effectiveCeilingMbps = "effective_ceiling_mbps", ceilingReason = "ceiling_reason"
        case engineFallbackReason = "engine_fallback_reason"
        case rxFps = "rx_fps", decodeFps = "decode_fps", lastFrameAgeMs = "last_frame_age_ms"
        case lastPeerActivityAgeMs = "last_peer_activity_age_ms"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        fps = try container.decode(Double.self, forKey: .fps)
        rttMs = try container.decode(Double.self, forKey: .rttMs)
        routeTag = try container.decode(String.self, forKey: .routeTag)
        codec = try container.decode(String.self, forKey: .codec)
        width = try container.decode(UInt32.self, forKey: .width)
        height = try container.decode(UInt32.self, forKey: .height)
        bitrateKbps = try container.decode(Double.self, forKey: .bitrateKbps)
        transportTier = try container.decodeIfPresent(String.self, forKey: .transportTier)
        fecRecoveryRate = try container.decodeIfPresent(Double.self, forKey: .fecRecoveryRate)
        targetBitrateMbps = try container.decodeIfPresent(Double.self, forKey: .targetBitrateMbps)
        actualBitrateMbps = try container.decodeIfPresent(Double.self, forKey: .actualBitrateMbps)
        displayRefreshHz = try container.decodeIfPresent(UInt32.self, forKey: .displayRefreshHz)
        effectiveCeilingMbps = try container.decodeIfPresent(UInt32.self, forKey: .effectiveCeilingMbps)
        ceilingReason = try container.decodeIfPresent(String.self, forKey: .ceilingReason)
        engine = try container.decodeIfPresent(String.self, forKey: .engine)
        engineFallbackReason = try container.decodeIfPresent(String.self, forKey: .engineFallbackReason)
        if let exactRx = try? container.decodeIfPresent(Int.self, forKey: .rxFps) {
            rxFps = exactRx
        } else if let floatRx = try? container.decodeIfPresent(Double.self, forKey: .rxFps) {
            rxFps = Int(floatRx.rounded())
        } else {
            rxFps = nil
        }
        if let exactDecode = try? container.decodeIfPresent(Int.self, forKey: .decodeFps) {
            decodeFps = exactDecode
        } else if let floatDecode = try? container.decodeIfPresent(Double.self, forKey: .decodeFps) {
            decodeFps = Int(floatDecode.rounded())
        } else {
            decodeFps = nil
        }
        if let exactAge = try? container.decodeIfPresent(UInt64.self, forKey: .lastFrameAgeMs) {
            lastFrameAgeMs = exactAge
        } else if let floatAge = try? container.decodeIfPresent(Double.self, forKey: .lastFrameAgeMs), floatAge >= 0 {
            lastFrameAgeMs = UInt64(floatAge.rounded())
        } else {
            lastFrameAgeMs = nil
        }
        if let exactPeerAge = try? container.decodeIfPresent(UInt64.self, forKey: .lastPeerActivityAgeMs) {
            lastPeerActivityAgeMs = exactPeerAge
        } else if let floatPeerAge = try? container.decodeIfPresent(Double.self, forKey: .lastPeerActivityAgeMs), floatPeerAge >= 0 {
            lastPeerActivityAgeMs = UInt64(floatPeerAge.rounded())
        } else {
            lastPeerActivityAgeMs = nil
        }
        capabilities = (try? container.decodeIfPresent(KfrRdSessionCapabilities.self, forKey: .capabilities))
            ?? .rustdeskDefault
    }
}

enum PreferredStreamEngine: String, CaseIterable, Codable, Sendable {
    case auto
    case apolloMoonlight = "apollo_moonlight"
    case rustdesk

    var title: String {
        switch self {
        case .auto: "自动优选"
        case .apolloMoonlight: "高刷低延迟"
        case .rustdesk: "兼容模式"
        }
    }

    static func sessionLabel(_ engine: String, fallbackReason: String? = nil) -> String {
        switch engine {
        case apolloMoonlight.rawValue: "Apollo · Moonlight"
        case rustdesk.rawValue:
            switch fallbackReason {
            case "peer_apollo_unavailable": "RustDesk（对端 Apollo 未就绪，已自动回退）"
            case "route_unreachable": "RustDesk（Apollo 路径不可达，已自动回退）"
            case "moonlight_connection_failed": "RustDesk（Moonlight 连接失败，已自动回退）"
            case .some(let reason): "RustDesk（\(reason)，已自动回退）"
            case nil: "RustDesk"
            }
        default: engine
        }
    }
}

struct AssemblyStatus: Decodable, Sendable {
    struct Sidecar: Decodable, Sendable {
        let available: Bool
        let running: Bool
    }

    let moonlightAvailable: Bool
    let preferredEngine: PreferredStreamEngine
    let easytier: Sidecar
    var apollo: Sidecar
}

struct AssemblyInstallProgress: Decodable, Sendable {
    let stage: String
    let progress: Int
    let message: String
}

struct NetworkDiagnosisReport: Decodable, Equatable, Sendable {
    struct ProbeResult: Decodable, Equatable, Sendable {
        let configured: Bool
        let reachable: Bool
        let rttMs: UInt64?
        let reflexiveAddr: String?
        let probeDepth: String?
        let detail: String

        static let unconfigured = ProbeResult(
            configured: false,
            reachable: false,
            rttMs: nil,
            reflexiveAddr: nil,
            probeDepth: nil,
            detail: ""
        )

        init(
            configured: Bool = false,
            reachable: Bool = false,
            rttMs: UInt64? = nil,
            reflexiveAddr: String? = nil,
            probeDepth: String? = nil,
            detail: String = ""
        ) {
            self.configured = configured
            self.reachable = reachable
            self.rttMs = rttMs
            self.reflexiveAddr = reflexiveAddr
            self.probeDepth = probeDepth
            self.detail = detail
        }

        private enum CodingKeys: String, CodingKey {
            case configured, reachable, detail
            case rttMs = "rtt_ms"
            case reflexiveAddr = "reflexive_addr"
            case probeDepth = "probe_depth"
        }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            configured = (try? container.decodeIfPresent(Bool.self, forKey: .configured)) ?? false
            reachable = (try? container.decodeIfPresent(Bool.self, forKey: .reachable)) ?? false
            if let exactUInt = try? container.decodeIfPresent(UInt64.self, forKey: .rttMs) {
                rttMs = exactUInt
            } else if let floatVal = try? container.decodeIfPresent(Double.self, forKey: .rttMs), floatVal >= 0 {
                rttMs = UInt64(floatVal.rounded())
            } else {
                rttMs = nil
            }
            let rawAddr = (try? container.decodeIfPresent(String.self, forKey: .reflexiveAddr))?
                .trimmingCharacters(in: .whitespacesAndNewlines)
            reflexiveAddr = rawAddr?.isEmpty == false ? rawAddr : nil
            let rawDepth = (try? container.decodeIfPresent(String.self, forKey: .probeDepth))?
                .trimmingCharacters(in: .whitespacesAndNewlines)
            probeDepth = rawDepth?.isEmpty == false ? rawDepth : nil
            detail = (try? container.decodeIfPresent(String.self, forKey: .detail)) ?? ""
        }

        enum StatusTone: Equatable, Sendable {
            case unconfigured
            case healthy
            case warning
            case error
        }

        var normalizedProbeDepth: String? {
            probeDepth?.lowercased()
        }

        var isHandshakeProbe: Bool {
            switch normalizedProbeDepth {
            case "handshake", "udp_handshake", "quic_handshake", "tls_websocket", "wss_handshake", "websocket":
                true
            default:
                false
            }
        }

        var isRejectedProbe: Bool {
            normalizedProbeDepth == "http_rejected"
        }

        var isShallowProbeOnly: Bool {
            switch normalizedProbeDepth {
            case "dns_only", "dns", "tcp_only", "tcp", "http_auth_required":
                true
            default:
                false
            }
        }

        var statusTone: StatusTone {
            guard configured else { return .unconfigured }
            if !reachable || isRejectedProbe { return .error }
            return isShallowProbeOnly ? .warning : .healthy
        }

        var statusLabel: String {
            guard configured else { return "未配置" }
            if isRejectedProbe { return "入口拒绝" }
            if reachable {
                let prefix: String = switch normalizedProbeDepth {
                case "handshake", "udp_handshake", "quic_handshake", "tls_websocket", "wss_handshake", "websocket":
                    "握手正常"
                case "http_auth_required":
                    "TLS 可达（需登录验权）"
                case "dns_only", "dns":
                    "仅域名解析"
                case "tcp_only", "tcp":
                    "仅 TCP 连通"
                default:
                    "已连通"
                }
                if let rttMs {
                    return "\(prefix) · \(rttMs) ms"
                }
                return prefix
            }
            return isHandshakeProbe ? "握手失败" : "不可达"
        }
    }

    struct DirectPaths: Decodable, Equatable, Sendable {
        let usbWired: Int
        let lanV4: Int
        let tailscaleVip: Int
        let globalIpv6: Int

        static let empty = DirectPaths(usbWired: 0, lanV4: 0, tailscaleVip: 0, globalIpv6: 0)

        init(usbWired: Int = 0, lanV4: Int = 0, tailscaleVip: Int = 0, globalIpv6: Int = 0) {
            self.usbWired = usbWired
            self.lanV4 = lanV4
            self.tailscaleVip = tailscaleVip
            self.globalIpv6 = globalIpv6
        }

        private enum CodingKeys: String, CodingKey {
            case usbWired = "usb_wired"
            case lanV4 = "lan_v4"
            case tailscaleVip = "tailscale_vip"
            case globalIpv6 = "global_ipv6"
        }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            usbWired = (try? container.decodeIfPresent(Int.self, forKey: .usbWired)) ?? 0
            lanV4 = (try? container.decodeIfPresent(Int.self, forKey: .lanV4)) ?? 0
            tailscaleVip = (try? container.decodeIfPresent(Int.self, forKey: .tailscaleVip)) ?? 0
            globalIpv6 = (try? container.decodeIfPresent(Int.self, forKey: .globalIpv6)) ?? 0
        }
    }

    struct HostReady: Decodable, Equatable, Sendable {
        let easytierAvailable: Bool
        let easytierRunning: Bool
        let apolloAvailable: Bool
        let apolloRunning: Bool

        static let empty = HostReady(
            easytierAvailable: false,
            easytierRunning: false,
            apolloAvailable: false,
            apolloRunning: false
        )

        init(
            easytierAvailable: Bool = false,
            easytierRunning: Bool = false,
            apolloAvailable: Bool = false,
            apolloRunning: Bool = false
        ) {
            self.easytierAvailable = easytierAvailable
            self.easytierRunning = easytierRunning
            self.apolloAvailable = apolloAvailable
            self.apolloRunning = apolloRunning
        }

        private enum CodingKeys: String, CodingKey {
            case easytierAvailable = "easytier_available"
            case easytierRunning = "easytier_running"
            case apolloAvailable = "apollo_available"
            case apolloRunning = "apollo_running"
        }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            easytierAvailable = (try? container.decodeIfPresent(Bool.self, forKey: .easytierAvailable)) ?? false
            easytierRunning = (try? container.decodeIfPresent(Bool.self, forKey: .easytierRunning)) ?? false
            apolloAvailable = (try? container.decodeIfPresent(Bool.self, forKey: .apolloAvailable)) ?? false
            apolloRunning = (try? container.decodeIfPresent(Bool.self, forKey: .apolloRunning)) ?? false
        }
    }

    let checkedAtUnixMs: Int64
    let api: ProbeResult
    let stun: ProbeResult
    let udpRelay: ProbeResult
    let wsRelay: ProbeResult
    let directPaths: DirectPaths
    let hostReady: HostReady
    let summary: String

    init(
        checkedAtUnixMs: Int64 = 0,
        api: ProbeResult = .unconfigured,
        stun: ProbeResult = .unconfigured,
        udpRelay: ProbeResult = .unconfigured,
        wsRelay: ProbeResult = .unconfigured,
        directPaths: DirectPaths = .empty,
        hostReady: HostReady = .empty,
        summary: String = ""
    ) {
        self.checkedAtUnixMs = checkedAtUnixMs
        self.api = api
        self.stun = stun
        self.udpRelay = udpRelay
        self.wsRelay = wsRelay
        self.directPaths = directPaths
        self.hostReady = hostReady
        self.summary = summary
    }

    private enum CodingKeys: String, CodingKey {
        case checkedAtUnixMs = "checked_at_unix_ms"
        case api, stun, summary
        case udpRelay = "udp_relay"
        case wsRelay = "ws_relay"
        case directPaths = "direct_paths"
        case hostReady = "host_ready"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        checkedAtUnixMs = (try? container.decodeIfPresent(Int64.self, forKey: .checkedAtUnixMs)) ?? 0
        api = (try? container.decodeIfPresent(ProbeResult.self, forKey: .api)) ?? .unconfigured
        stun = (try? container.decodeIfPresent(ProbeResult.self, forKey: .stun)) ?? .unconfigured
        udpRelay = (try? container.decodeIfPresent(ProbeResult.self, forKey: .udpRelay)) ?? .unconfigured
        wsRelay = (try? container.decodeIfPresent(ProbeResult.self, forKey: .wsRelay)) ?? .unconfigured
        directPaths = (try? container.decodeIfPresent(DirectPaths.self, forKey: .directPaths)) ?? .empty
        hostReady = (try? container.decodeIfPresent(HostReady.self, forKey: .hostReady)) ?? .empty
        summary = (try? container.decodeIfPresent(String.self, forKey: .summary)) ?? ""
    }
}

enum KfrRdSessionMode: Int32, CaseIterable, Sendable {
    case control = 0, viewOnly, fileTransfer, terminal, portForward
}

struct KfrRdTarget: Equatable, Sendable {
    let password: String
    let mode: KfrRdSessionMode
}

struct KfrRdPeerList: Decodable, Sendable {
    let peers: [KfrRdPeer]
}

struct KfrRdPeer: Decodable, Sendable {
    let id: String
    let alias: String?
    let platform: String?
    let online: Bool?
    let favorite: Bool?
    let formattedId: String?
    let displayName: String?

    var label: String {
        let name = displayName ?? alias.map(kfrTrimDeviceLabel).flatMap { $0.isEmpty ? nil : $0 }
            ?? formattedId ?? kfrFormatDeviceId(id)
        return favorite == true ? "★ \(name)" : name
    }
}

enum KfrRdVideoFrameKind: Int32, CaseIterable, Sendable {
    case h264 = 0, h265, pixelBuffer, d3d11SharedHandle
}

extension StreamInputEvent {
    func rustDeskJSON() throws -> String {
        let payload: [String: Any]
        switch self {
        case .move(let x, let y):
            payload = ["type": "mouse_move", "x": x, "y": y]
        case .button(let button, let pressed):
            payload = ["type": "mouse_button", "button": button, "pressed": pressed]
        case .wheel(let x, let y):
            payload = ["type": "mouse_wheel", "x": x, "y": y]
        case .key(let code, let pressed, let modifiers):
            payload = ["type": "key", "scancode": code, "pressed": pressed, "modifiers": modifiers]
        case .text(let text):
            guard !text.isEmpty, text.utf8.count <= Self.maxTextBytes else {
                throw KfrRdBridgeError.invalidText
            }
            payload = ["type": "text", "text": text]
        case .moveRelative, .releaseAll, .sas:
            throw KfrRdBridgeError.invalidText
        }
        guard JSONSerialization.isValidJSONObject(payload) else { throw KfrRdBridgeError.invalidText }
        return String(decoding: try JSONSerialization.data(withJSONObject: payload), as: UTF8.self)
    }
}
