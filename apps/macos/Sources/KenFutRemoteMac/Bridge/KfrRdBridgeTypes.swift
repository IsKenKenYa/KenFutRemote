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

    var engineLabel: String? {
        engine.map { PreferredStreamEngine.sessionLabel($0, fallbackReason: engineFallbackReason) }
    }

    private enum CodingKeys: String, CodingKey {
        case fps, codec, width, height, engine
        case rttMs = "rtt_ms", routeTag = "route_tag", bitrateKbps = "bitrate_kbps"
        case transportTier = "transport_tier", fecRecoveryRate = "fec_recovery_rate"
        case targetBitrateMbps = "target_bitrate_mbps", actualBitrateMbps = "actual_bitrate_mbps"
        case displayRefreshHz = "display_refresh_hz"
        case effectiveCeilingMbps = "effective_ceiling_mbps", ceilingReason = "ceiling_reason"
        case engineFallbackReason = "engine_fallback_reason"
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
