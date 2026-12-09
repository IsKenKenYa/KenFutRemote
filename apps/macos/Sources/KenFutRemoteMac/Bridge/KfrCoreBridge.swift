// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 本机预览和已配对局域网设备的共享核心入口。

import AppKit
import Foundation

public enum KfrCoreError: Error, LocalizedError, Sendable {
    case deviceOffline(String)

    public var errorDescription: String? {
        switch self {
        case .deviceOffline(let name):
            "\(name) 当前处于离线状态。"
        }
    }
}

/// Thin async boundary to be backed by UniFFI-generated Swift bindings from `kfr-core`.
public protocol KfrCoreClientProtocol: Sendable {
    func listOwnedDevices() async -> [DeviceItem]
    func loadSettings() async -> StreamSettings
    func saveSettings(_ settings: StreamSettings) async throws
    func connect(device: DeviceItem, settings: StreamSettings, viewOnly: Bool) async throws -> ActiveStreamSession
    func disconnect(sessionId: String) async
    func activeSession(id: String) async -> ActiveStreamSession?
}

public actor LocalKfrCoreBridge: KfrCoreClientProtocol {
    public nonisolated let rustCore = RustCoreDynamicClient()
    private var settings: StreamSettings = StreamSettings(
        codec: .hevc,
        targetFps: 144,
        bitrateKbps: 50_000,
        serverUrl: "http://127.0.0.1:4432",
        captureResolution: .balancedLogical
    )
    private var ownedDevices: [DeviceItem]
    private var sessions: [String: ActiveStreamSession] = [:]

    public init(localDevice: DeviceItem) {
        self.ownedDevices = [localDevice]
    }

    public func listOwnedDevices() async -> [DeviceItem] {
        ownedDevices
    }

    public func loadSettings() async -> StreamSettings {
        settings
    }

    public func saveSettings(_ settings: StreamSettings) async throws {
        self.settings = StreamSettings(
            codec: settings.codec,
            targetFps: max(30, min(240, settings.targetFps)),
            bitrateKbps: max(2_000, min(500_000, settings.bitrateKbps)),
            serverUrl: settings.serverUrl,
            captureResolution: settings.captureResolution
        )
    }

    public func connect(
        device: DeviceItem,
        settings: StreamSettings,
        viewOnly: Bool
    ) async throws -> ActiveStreamSession {
        guard device.isOnline else {
            throw KfrCoreError.deviceOffline(device.displayName)
        }
        let permission: SharePermission = viewOnly ? .viewOnly : (device.sharePermission ?? .admin)
        let sessionId = UUID().uuidString
        _ = rustCore.beginSession(
            targetDeviceId: device.id,
            sessionId: sessionId,
            route: device.route,
            settings: settings,
            width: 2560,
            height: 1440
        )
        let session = ActiveStreamSession(
            id: sessionId,
            device: device,
            settings: settings,
            effectivePermission: permission,
            negotiatedRoute: device.route,
            effectiveBitrateKbps: settings.bitrateKbps
        )
        sessions[session.id] = session
        return session
    }

    public func disconnect(sessionId: String) async {
        rustCore.disconnectSession(sessionId: sessionId)
        sessions.removeValue(forKey: sessionId)
    }

    public func activeSession(id: String) async -> ActiveStreamSession? {
        sessions[id]
    }
}

/// Reads real hardware & display properties of the current Mac for the local-host entry.
@MainActor
public func detectLocalMacDevice() -> DeviceItem {
    let hostName = Host.current().localizedName ?? ProcessInfo.processInfo.hostName
    let screen = NSScreen.main
    let width = Int((screen?.frame.width ?? 1920) * (screen?.backingScaleFactor ?? 2.0))
    let height = Int((screen?.frame.height ?? 1080) * (screen?.backingScaleFactor ?? 2.0))
    let fps = screen?.maximumFramesPerSecond ?? 60

    return DeviceItem(
        id: "local-this-mac",
        displayName: hostName,
        platform: .macos,
        isOnline: true,
        route: .l1DirectUdp,
        observedAddress: "127.0.0.1:47989",
        resolutionHint: "\(width)×\(height) · \(fps)Hz"
    )
}
