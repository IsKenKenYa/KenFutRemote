// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Sendable domain models mirroring `crates/kfr-protocol`.

import Foundation

/// Mirrors `kfr_protocol::auth::DevicePlatform`.
public enum DevicePlatform: String, Codable, Sendable, CaseIterable, Hashable {
    case windows
    case macos
    case linux
    case ios
    case android
    case harmonyos

    public var displayName: String {
        switch self {
        case .windows: "Windows"
        case .macos: "macOS"
        case .linux: "Linux"
        case .ios: "iOS"
        case .android: "Android"
        case .harmonyos: "HarmonyOS"
        }
    }

    public var symbolName: String {
        switch self {
        case .windows: "desktopcomputer"
        case .macos: "laptopcomputer"
        case .linux: "terminal"
        case .ios: "iphone"
        case .android: "smartphone"
        case .harmonyos: "ipad.and.iphone"
        }
    }

    public var brandAssetName: String {
        switch self {
        case .macos, .ios: "apple"
        case .windows: "windows"
        case .linux: "linux"
        case .android: "android"
        case .harmonyos: "harmonyos"
        }
    }

    public static func from(raw: String) -> DevicePlatform? {
        let normalized = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
            .replacing(" ", with: "")
            .replacing("-", with: "")
            .replacing("_", with: "")
        switch normalized {
        case "windows", "win", "win32": return .windows
        case "macos", "mac", "osx", "darwin": return .macos
        case "linux", "ubuntu", "debian", "fedora", "arch": return .linux
        case "ios", "iphone", "ipad", "ipados": return .ios
        case "android": return .android
        case "harmonyos", "harmony", "openharmony": return .harmonyos
        default: return nil
        }
    }
}

/// Mirrors `kfr_protocol::auth::SharePermission`.
public enum SharePermission: String, Codable, Sendable, CaseIterable, Hashable {
    case viewOnly = "view_only"
    case control
    case admin

    public var displayName: String {
        switch self {
        case .viewOnly: "View Only"
        case .control: "Control"
        case .admin: "Admin"
        }
    }
}

/// Mirrors `kfr_protocol::signal::TransportTier`.
public enum ConnectionRoute: String, Codable, Sendable, CaseIterable, Hashable {
    case l1DirectUdp = "l1_direct_udp"
    case l2QuicRelay = "l2_quic_relay"
    case l3Tls443Fallback = "l3_tls443_fallback"

    public var shortLabel: String {
        switch self {
        case .l1DirectUdp: "L1 Direct"
        case .l2QuicRelay: "L2 QUIC Relay"
        case .l3Tls443Fallback: "L3 TLS 443"
        }
    }

    public var isDirect: Bool {
        self == .l1DirectUdp
    }
}

/// Mirrors `kfr_protocol::stream::VideoCodec`.
public enum VideoCodec: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case h264
    case hevc
    case av1

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .h264: "H.264"
        case .hevc: "HEVC"
        case .av1: "AV1"
        }
    }
}

/// Mirrors `kfr_protocol::auth::DeviceRecord` combined with optional `DeviceShare` metadata.
public struct DeviceItem: Identifiable, Codable, Sendable, Equatable, Hashable {
    public let id: String
    public let displayName: String
    public let platform: DevicePlatform
    public let isOnline: Bool
    public let route: ConnectionRoute
    public let observedAddress: String?
    public let resolutionHint: String
    public let ownerUsername: String?
    public let sharePermission: SharePermission?
    public let maxRelayBitrateKbps: UInt32?

    public init(
        id: String,
        displayName: String,
        platform: DevicePlatform,
        isOnline: Bool,
        route: ConnectionRoute,
        observedAddress: String? = nil,
        resolutionHint: String = "2560x1440",
        ownerUsername: String? = nil,
        sharePermission: SharePermission? = nil,
        maxRelayBitrateKbps: UInt32? = nil
    ) {
        self.id = id
        self.displayName = displayName
        self.platform = platform
        self.isOnline = isOnline
        self.route = route
        self.observedAddress = observedAddress
        self.resolutionHint = resolutionHint
        self.ownerUsername = ownerUsername
        self.sharePermission = sharePermission
        self.maxRelayBitrateKbps = maxRelayBitrateKbps
    }

    public var isShared: Bool {
        ownerUsername != nil
    }

    public var relayQuotaLabel: String? {
        guard let kbps = maxRelayBitrateKbps else { return nil }
        if kbps >= 1000 {
            let mbps = Double(kbps) / 1000.0
            return mbps.truncatingRemainder(dividingBy: 1) == 0
                ? "\(Int(mbps)) Mbps"
                : String(format: "%.1f Mbps", mbps)
        }
        return "\(kbps) kbps"
    }
}

/// Capture resolution preset balancing pixel sharpness vs WindowServer capture bandwidth.
public enum CaptureResolutionPreset: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case balancedLogical = "balanced_logical"
    case nativeHiDPI = "native_hidpi"
    case esports1080p = "esports_1080p"

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .balancedLogical: "高刷均衡"
        case .nativeHiDPI: "原生 4K"
        case .esports1080p: "1080p 极速"
        }
    }
}

/// 本机采集与画面显示设置。
public struct StreamSettings: Codable, Sendable, Equatable {
    public var targetFps: Int
    public var captureResolution: CaptureResolutionPreset

    public static let supportedFrameRates: [Int] = [60, 120, 144, 165, 240]
    public static let `default` = StreamSettings(targetFps: 144, captureResolution: .balancedLogical)
}

/// 本机预览或 RustDesk 会话的窗口状态。
public struct ActiveStreamSession: Identifiable, Sendable, Equatable {
    var rdTarget: KfrRdTarget?
    public let id: String
    public let device: DeviceItem
    public let settings: StreamSettings
    public let effectivePermission: SharePermission

    public init(
        id: String,
        device: DeviceItem,
        settings: StreamSettings,
        effectivePermission: SharePermission
    ) {
        self.id = id
        self.device = device
        self.settings = settings
        self.effectivePermission = effectivePermission
    }
}
