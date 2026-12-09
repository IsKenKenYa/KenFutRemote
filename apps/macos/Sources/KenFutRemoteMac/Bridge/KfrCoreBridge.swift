// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Control-plane seam for UniFFI Swift bindings from `kfr-core` + local kfr-server HTTP sync.

import AppKit
import Foundation

public enum KfrCoreError: Error, LocalizedError, Sendable {
    case deviceOffline(String)
    case invalidServerUrl
    case serverUnreachable(String)

    public var errorDescription: String? {
        switch self {
        case .deviceOffline(let name):
            "\(name) 当前处于离线状态。"
        case .invalidServerUrl:
            "服务端地址必须以 http:// 或 https:// 开头。"
        case .serverUnreachable(let detail):
            "无法连接信令服务端：\(detail)"
        }
    }
}

/// Thin async boundary to be backed by UniFFI-generated Swift bindings from `kfr-core`.
public protocol KfrCoreClientProtocol: Sendable {
    func listOwnedDevices() async -> [DeviceItem]
    func listSharedDevices() async -> [DeviceItem]
    func loadSettings() async -> StreamSettings
    func saveSettings(_ settings: StreamSettings) async throws
    func syncFromServer(userId: String, adminToken: String?) async throws -> (owned: [DeviceItem], shared: [DeviceItem])
    func connect(device: DeviceItem, settings: StreamSettings, viewOnly: Bool) async throws -> ActiveStreamSession
    func disconnect(sessionId: String) async
    func activeSession(id: String) async -> ActiveStreamSession?
}

/// Mirrors `kfr_protocol::auth::DeviceRecord` JSON returned by `kfr-server /api/v1/devices`.
private struct ServerDeviceRecordDTO: Decodable {
    let id: String
    let owner_user_id: String
    let display_name: String
    let platform: String
    let last_observed_addr: String?
    let last_seen_unix: Int64
}

/// M1/M2 bridge: wires shared Rust `libkfr_core.dylib` (`CoreController` + GPU policy engine)
/// with real local macOS host info and `kfr-server` HTTP device sync.
public actor LocalKfrCoreBridge: KfrCoreClientProtocol {
    private let accountTransport = AccountServerTransport()
    public nonisolated let rustCore = RustCoreDynamicClient()
    private var settings: StreamSettings = StreamSettings(
        codec: .hevc,
        targetFps: 144,
        bitrateKbps: 50_000,
        serverUrl: "http://127.0.0.1:4432",
        captureResolution: .balancedLogical
    )
    private var ownedDevices: [DeviceItem]
    private var sharedDevices: [DeviceItem] = []
    private var sessions: [String: ActiveStreamSession] = [:]

    public init(localDevice: DeviceItem) {
        self.ownedDevices = [localDevice]
    }

    public func listOwnedDevices() async -> [DeviceItem] {
        ownedDevices
    }

    public func listSharedDevices() async -> [DeviceItem] {
        sharedDevices
    }

    public func loadSettings() async -> StreamSettings {
        settings
    }

    public func saveSettings(_ settings: StreamSettings) async throws {
        let trimmed = settings.serverUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasPrefix("https://") || trimmed.hasPrefix("http://") else {
            throw KfrCoreError.invalidServerUrl
        }
        self.settings = StreamSettings(
            codec: settings.codec,
            targetFps: max(30, min(240, settings.targetFps)),
            bitrateKbps: max(2_000, min(500_000, settings.bitrateKbps)),
            serverUrl: trimmed,
            captureResolution: settings.captureResolution
        )
    }

    /// Queries real `kfr-server` `/api/v1/devices?user_id=...` backed by SQLite.
    public func syncFromServer(
        userId: String,
        adminToken: String?
    ) async throws -> (owned: [DeviceItem], shared: [DeviceItem]) {
        guard var comps = URLComponents(string: settings.serverUrl) else {
            throw KfrCoreError.invalidServerUrl
        }
        comps.path = "/api/v1/devices"
        let pins = (comps.queryItems ?? []).filter { $0.name.lowercased() == "pin" }
        comps.queryItems = pins + [URLQueryItem(name: "user_id", value: userId)]
        guard let url = comps.url else {
            throw KfrCoreError.invalidServerUrl
        }

        var request = URLRequest(url: url)
        request.timeoutInterval = 3.0
        if let token = adminToken, !token.isEmpty {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }

        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await accountTransport.data(for: request)
        } catch {
            throw KfrCoreError.serverUnreachable(error.localizedDescription)
        }

        guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (response as? HTTPURLResponse)?.statusCode ?? -1
            throw KfrCoreError.serverUnreachable("HTTP \(code)")
        }

        let records = try JSONDecoder().decode([ServerDeviceRecordDTO].self, from: data)
        let now = Int64(Date().timeIntervalSince1970)

        var nextOwned: [DeviceItem] = []
        var nextShared: [DeviceItem] = []
        for rec in records {
            let platform = DevicePlatform(rawValue: rec.platform) ?? .linux
            let online = rec.last_seen_unix == 0 ? false : (now - rec.last_seen_unix) < 120
            let isOwner = rec.owner_user_id == userId
            let item = DeviceItem(
                id: rec.id,
                displayName: rec.display_name,
                platform: platform,
                isOnline: online,
                route: .l1DirectUdp,
                observedAddress: rec.last_observed_addr,
                resolutionHint: "原生串流",
                ownerUsername: isOwner ? nil : rec.owner_user_id,
                sharePermission: isOwner ? nil : .control,
                maxRelayBitrateKbps: nil
            )
            if isOwner {
                nextOwned.append(item)
            } else {
                nextShared.append(item)
            }
        }

        if !nextOwned.isEmpty {
            self.ownedDevices = nextOwned
        }
        self.sharedDevices = nextShared
        return (self.ownedDevices, self.sharedDevices)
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
