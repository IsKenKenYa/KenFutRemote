// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Shared Observable store driving both MainWindow and independent Metal stream windows.

import Foundation
import Observation

enum MainNavDestination: Hashable {
    case device(String)
    case allDevices
    case remoteAssist
    case settings
}

@MainActor
@Observable
final class AppStore {
    let client: any KfrCoreClientProtocol
    let permissions = MacPermissionsManager()
    let diagnostics = MacDiagnosticsManager()
    let privacyScreen = MacPrivacyScreenController()

    var rustCore: RustCoreDynamicClient? {
        (client as? LocalKfrCoreBridge)?.rustCore
    }

    var ownedDevices: [DeviceItem] = []
    var sharedDevices: [DeviceItem] = []
    var settings: StreamSettings = .default
    var selectedDestination: MainNavDestination?
    var activeSession: ActiveStreamSession?
    var activeSessionsById: [String: ActiveStreamSession] = [:]

    var settingsInitialTab: SettingsTab = .general
    var settingsOpenRequestToken: Int = 0

    var serverUserId: String = ""
    var serverAdminToken: String = ""
    var serverSyncStatus: String = "本机模式（未连接信令服务器）"
    var isSyncing: Bool = false
    var alertMessage: String?

    init(client: any KfrCoreClientProtocol) {
        self.client = client
    }

    var allKnownDevices: [DeviceItem] {
        ownedDevices + sharedDevices
    }

    var selectedDevice: DeviceItem? {
        guard case .device(let id) = selectedDestination else { return nil }
        return allKnownDevices.first { $0.id == id }
    }

    func bootstrap() async {
        settings = await client.loadSettings()
        ownedDevices = await client.listOwnedDevices()
        sharedDevices = await client.listSharedDevices()
        diagnostics.refreshHardwareProfile(rustCore: rustCore)
        if selectedDestination == nil, let first = ownedDevices.first {
            selectedDestination = .device(first.id)
        }
    }

    func syncFromServer() async {
        let uid = serverUserId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !uid.isEmpty else {
            alertMessage = "请先在「设置」中填写用户 ID 后再同步服务端设备。"
            return
        }
        isSyncing = true
        defer { isSyncing = false }

        do {
            let result = try await client.syncFromServer(
                userId: uid,
                adminToken: serverAdminToken.isEmpty ? nil : serverAdminToken
            )
            ownedDevices = result.owned
            sharedDevices = result.shared
            serverSyncStatus = "已同步 \(ownedDevices.count) 台自有 / \(sharedDevices.count) 台共享设备"
            if let first = ownedDevices.first ?? sharedDevices.first {
                selectedDestination = .device(first.id)
            }
        } catch {
            serverSyncStatus = "同步失败"
            alertMessage = error.localizedDescription
        }
    }

    func saveSettings(_ updated: StreamSettings) async {
        do {
            try await client.saveSettings(updated)
            settings = updated
        } catch {
            alertMessage = error.localizedDescription
        }
    }

    func connect(device: DeviceItem, viewOnly: Bool = false) async -> ActiveStreamSession? {
        do {
            let session = try await client.connect(
                device: device,
                settings: settings,
                viewOnly: viewOnly
            )
            activeSession = session
            activeSessionsById[session.id] = session
            return session
        } catch {
            alertMessage = error.localizedDescription
            return nil
        }
    }

    func openSettings(tab: SettingsTab = .general) {
        settingsInitialTab = tab
        settingsOpenRequestToken += 1
    }

    func disconnect(sessionId: String) async {
        await client.disconnect(sessionId: sessionId)
        activeSessionsById.removeValue(forKey: sessionId)
        if activeSession?.id == sessionId {
            activeSession = nil
        }
        if activeSessionsById.isEmpty && privacyScreen.isActive {
            privacyScreen.deactivate()
        }
    }

    func registerLanDirectDevice(_ device: DeviceItem) {
        if let idx = ownedDevices.firstIndex(where: { $0.id == device.id }) {
            ownedDevices[idx] = device
        } else {
            ownedDevices.append(device)
        }
        selectedDestination = .device(device.id)
    }
}
