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
    public let favorite: Bool?

    public init(
        id: String,
        displayName: String,
        platform: DevicePlatform,
        isOnline: Bool,
        route: ConnectionRoute,
        observedAddress: String? = nil,
        resolutionHint: String = "",
        ownerUsername: String? = nil,
        sharePermission: SharePermission? = nil,
        maxRelayBitrateKbps: UInt32? = nil,
        favorite: Bool? = nil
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
        self.favorite = favorite
    }

    public var isShared: Bool {
        ownerUsername != nil
    }

    var isLocalPreview: Bool { id == "local-this-mac" }

    /// 去除收藏星标前缀（仅当以 "★ " 开头时剥离，避免误截断正常设备名）。
    var cleanDisplayTitle: String {
        favorite == true && displayName.hasPrefix("★ ")
            ? String(displayName.dropFirst(2))
            : displayName
    }

    var displayDeviceID: String? {
        guard !isLocalPreview else { return nil }
        let formatted = kfrFormatDeviceId(id)
        return formatted == "0" || formatted == "—" ? nil : formatted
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

/// 串流帧率与画质三档预设，与 `kfr-rd-bridge` `set_stream_preset` 对齐。
public enum StreamPreset: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case balanced60 = "balanced_60"
    case smooth144 = "smooth_144"
    case ultra240 = "ultra_240"

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .balanced60: "均衡 60Hz"
        case .smooth144: "流畅高刷 120/144Hz"
        case .ultra240: "极速原画 165/240Hz"
        }
    }

    public var shortLabel: String {
        switch self {
        case .balanced60: "均衡 60Hz"
        case .smooth144: "高刷 144Hz"
        case .ultra240: "极速 240Hz"
        }
    }

    public var targetFps: Int {
        switch self {
        case .balanced60: 60
        case .smooth144: 144
        case .ultra240: 240
        }
    }

    public static func from(targetFps: Int) -> StreamPreset {
        if targetFps <= 60 { return .balanced60 }
        if targetFps <= 144 { return .smooth144 }
        return .ultra240
    }

    /// 评估高帧率或虚拟显示器超频时的非阻塞负载提示。
    public static func highLoadWarning(
        preset: StreamPreset,
        activeDisplay: RemoteDisplayDescriptor?,
        localPhysicalHz: Int
    ) -> String? {
        let target = preset.targetFps
        if let display = activeDisplay, display.isVirtual {
            let referenceHz = localPhysicalHz > 0 ? localPhysicalHz : display.refreshRateHz
            if referenceHz > 0, target > referenceHz {
                return "当前为虚拟显示器，目标帧率 \(target)Hz 高于物理刷新率 \(referenceHz)Hz，将增加 GPU 与网络带宽负载。"
            }
        }
        if preset == .ultra240 {
            return "极速原画档位（165/240Hz）会显著提升 GPU 编解码与网络带宽负载。"
        }
        return nil
    }
}

/// 手动视频编码器偏好，与 `kfr-rd-bridge` `set_preferred_codec` 对齐。
public enum PreferredVideoCodec: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case auto
    case h265
    case h264
    case av1

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .auto: "自动（硬件优先）"
        case .h265: "H.265"
        case .h264: "H.264"
        case .av1: "AV1"
        }
    }
}

/// 本机采集与画面显示设置。
public struct StreamSettings: Codable, Sendable, Equatable {
    public var targetFps: Int
    public var captureResolution: CaptureResolutionPreset
    public var streamPreset: StreamPreset
    public var preferredCodec: PreferredVideoCodec
    public var transportMode: StreamTransportMode

    public init(
        targetFps: Int,
        captureResolution: CaptureResolutionPreset,
        streamPreset: StreamPreset? = nil,
        preferredCodec: PreferredVideoCodec = .auto,
        transportMode: StreamTransportMode = .auto
    ) {
        self.targetFps = targetFps
        self.captureResolution = captureResolution
        self.streamPreset = streamPreset ?? StreamPreset.from(targetFps: targetFps)
        self.preferredCodec = preferredCodec
        self.transportMode = transportMode
    }

    private enum CodingKeys: String, CodingKey {
        case targetFps, captureResolution, streamPreset, preferredCodec, transportMode
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let targetFps = try container.decode(Int.self, forKey: .targetFps)
        let captureResolution = try container.decode(CaptureResolutionPreset.self, forKey: .captureResolution)
        self.targetFps = targetFps
        self.captureResolution = captureResolution
        self.streamPreset = try container.decodeIfPresent(StreamPreset.self, forKey: .streamPreset)
            ?? StreamPreset.from(targetFps: targetFps)
        self.preferredCodec = try container.decodeIfPresent(PreferredVideoCodec.self, forKey: .preferredCodec) ?? .auto
        self.transportMode = try container.decodeIfPresent(StreamTransportMode.self, forKey: .transportMode) ?? .auto
    }

    public static let supportedFrameRates: [Int] = [60, 120, 144, 165, 240]
    public static let `default` = StreamSettings(
        targetFps: 144,
        captureResolution: .balancedLogical,
        streamPreset: .smooth144,
        preferredCodec: .auto,
        transportMode: .auto
    )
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
