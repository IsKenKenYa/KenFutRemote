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
    let daemonIpc = MacDaemonIpcClient()
    let accountAuth = MacAccountAuthClient()
    let prefsStore = AppPreferencesStore()

    var rustCore: RustCoreDynamicClient? {
        (client as? LocalKfrCoreBridge)?.rustCore
    }

    /// Live Milestone A supervised `kfrd :52888` + `:52889` media host state.
    var daemonStatus: DaemonIpcStatusDTO?
    var daemonStatusMessage: String = "正在初始化本地 kfrd (:52888)…"
    var localLanEndpoint: String = {
        let ip = MacDaemonIpcClient.primaryLanIPv4Address() ?? "127.0.0.1"
        return "\(ip):52888"
    }()
    var allowIncomingAssist: Bool = false
    var localTemporaryPasscode: String = String(format: "%06d", Int.random(in: 0...999_999))
    var customAssistPasscode: String = ""
    var passcodePolicyRaw: String = "同时使用两种验证码"
    var lastLanTargetAddress: String = "192.168.5.10:52888"
    var keepMacAwake: Bool = true
    var closeWindowBehavior: String = "隐藏到菜单栏"
    var mediaHostRunning: Bool = false

    /// Milestone C Keychain-persisted account session.
    var signedInUser: ServerUserDTO?
    var accountAuthStatus: String = "未登录（可离线使用局域网直连 :52888）"

    private var remoteMediaHost: MacRemoteMediaHost?
    private var authSessionPollTask: Task<Void, Never>?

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
        // Restore persisted user preferences from ~/Library/Application Support/KenFutRemote/preferences.json
        let persisted = prefsStore.load()
        settings = persisted.streamSettings
        try? await client.saveSettings(persisted.streamSettings)
        keepMacAwake = persisted.keepMacAwake
        closeWindowBehavior = persisted.closeWindowBehavior
        passcodePolicyRaw = persisted.passcodePolicyRaw
        lastLanTargetAddress = persisted.lastLanTargetAddress
        customAssistPasscode = prefsStore.loadCustomPasscode()

        // Restore saved local-host + previously paired LAN devices
        var initialOwned = await client.listOwnedDevices()
        for savedDev in persisted.savedLanDevices where !initialOwned.contains(where: { $0.id == savedDev.id }) {
            initialOwned.append(savedDev)
        }
        ownedDevices = initialOwned
        sharedDevices = await client.listSharedDevices()

        diagnostics.refreshHardwareProfile(rustCore: rustCore)
        if let saved = accountAuth.loadStoredSession() {
            signedInUser = saved.user
            settings.serverUrl = saved.serverUrl
            accountAuthStatus = "已登录：\(saved.user.username) (\(saved.tenantId))"
        }
        if selectedDestination == nil, let first = ownedDevices.first {
            selectedDestination = .device(first.id)
        }

        // Restore opt-in incoming assist ONLY if the user previously enabled it AND Screen Recording is still granted.
        let shouldRestoreIncoming = persisted.allowIncomingAssist && permissions.isScreenCaptureGranted
        permissions.allowHostControl = shouldRestoreIncoming
        await ensureLocalDaemonSupervised(restoreIncomingEnabled: shouldRestoreIncoming)
    }

    func persistPreferences() {
        let lanDevices = ownedDevices.filter { $0.id != "local-this-mac" }
        prefsStore.save(
            PersistedAppPreferences(
                schemaVersion: 1,
                allowIncomingAssist: allowIncomingAssist,
                keepMacAwake: keepMacAwake,
                closeWindowBehavior: closeWindowBehavior,
                passcodePolicyRaw: passcodePolicyRaw,
                lastLanTargetAddress: lastLanTargetAddress,
                streamSettings: settings,
                savedLanDevices: lanDevices
            )
        )
    }

    var effectiveActivePasscode: String {
        if passcodePolicyRaw == "仅使用自定义验证码", customAssistPasscode.count == 6 {
            return customAssistPasscode
        }
        return localTemporaryPasscode
    }

    /// Starts or attaches to local `kfrd :52888` via UDS IPC.
    func ensureLocalDaemonSupervised(restoreIncomingEnabled: Bool = false) async {
        let initialCode = effectiveActivePasscode
        let result = await daemonIpc.ensureListening(
            initialPasscode: initialCode,
            bindAddress: "0.0.0.0:52888",
            startIncomingDisabled: !restoreIncomingEnabled
        )
        if let st = result.status {
            daemonStatus = st
            let ip = MacDaemonIpcClient.primaryLanIPv4Address() ?? "127.0.0.1"
            let port = st.bind_addr.split(separator: ":").last.map(String.init) ?? "52888"
            localLanEndpoint = "\(ip):\(port)"

            if restoreIncomingEnabled && !st.incoming_enabled {
                await setIncomingAssistEnabled(true)
            } else {
                allowIncomingAssist = st.incoming_enabled
                permissions.allowHostControl = st.incoming_enabled
                daemonStatusMessage = st.incoming_enabled
                    ? "已恢复开放局域网直连：\(localLanEndpoint) + 媒体端口 :52889 (PID \(st.pid))"
                    : "守护进程就绪 (PID \(st.pid)) · 入站已关闭（开启开关后可被 Windows/Mac 直连）"
                if st.incoming_enabled {
                    startRemoteMediaHostIfPossible(status: st)
                }
            }
            diagnostics.log(level: "INFO", category: "daemon", "kfrd UDS IPC 就绪：\(localLanEndpoint) SPKI=\(st.spki_sha256_hex.prefix(12))")
        } else {
            daemonStatusMessage = result.error ?? "本地 kfrd 未启动"
            diagnostics.log(level: "WARN", category: "daemon", daemonStatusMessage)
        }
    }

    func setIncomingAssistEnabled(_ enabled: Bool) async {
        if enabled && !permissions.isScreenCaptureGranted {
            allowIncomingAssist = false
            permissions.allowHostControl = false
            persistPreferences()
            alertMessage = "请先在「设置 → 权限与安全」授予「录屏与系统录音」权限，再开启允许他人远程协助。"
            return
        }
        if daemonStatus == nil {
            await ensureLocalDaemonSupervised(restoreIncomingEnabled: false)
        }
        // Sync current 6-digit passcode BEFORE enabling incoming acceptance.
        if enabled {
            let syncResp = await daemonIpc.setPasscode(effectiveActivePasscode)
            if !syncResp.ok {
                allowIncomingAssist = false
                permissions.allowHostControl = false
                daemonStatusMessage = syncResp.error ?? "同步 6 位验证码失败"
                return
            }
        }
        let resp = await daemonIpc.setIncomingEnabled(enabled)
        if resp.ok, let st = resp.status {
            daemonStatus = st
            allowIncomingAssist = st.incoming_enabled
            permissions.allowHostControl = st.incoming_enabled
            persistPreferences()
            if st.incoming_enabled {
                startRemoteMediaHostIfPossible(status: st)
                daemonStatusMessage = "已开放局域网直连：\(localLanEndpoint) + 媒体端口 :52889"
            } else {
                stopRemoteMediaHost()
                daemonStatusMessage = "入站已关闭（守护进程 PID \(st.pid) 待命中）"
            }
        } else {
            allowIncomingAssist = false
            permissions.allowHostControl = false
            daemonStatusMessage = resp.error ?? "切换入站状态失败"
        }
    }

    func rotateLocalPasscode(_ newCode: String? = nil) async {
        let code = newCode ?? String(format: "%06d", Int.random(in: 0...999_999))
        localTemporaryPasscode = code
        guard daemonStatus != nil else { return }
        let resp = await daemonIpc.setPasscode(effectiveActivePasscode)
        if let st = resp.status {
            daemonStatus = st
        }
        if !resp.ok {
            daemonStatusMessage = resp.error ?? "轮换口令失败"
        }
    }

    func updateCustomPasscode(_ code: String) async {
        customAssistPasscode = code
        prefsStore.saveCustomPasscode(code)
        persistPreferences()
        if daemonStatus != nil {
            _ = await daemonIpc.setPasscode(effectiveActivePasscode)
        }
    }

    func updatePasscodePolicy(_ policyRaw: String) async {
        passcodePolicyRaw = policyRaw
        persistPreferences()
        if daemonStatus != nil {
            _ = await daemonIpc.setPasscode(effectiveActivePasscode)
        }
    }

    private func startRemoteMediaHostIfPossible(status: DaemonIpcStatusDTO) {
        guard let rustCore, rustCore.isMediaTransportSupported,
              let certPath = status.cert_path, !certPath.isEmpty,
              let keyPath = status.key_path, !keyPath.isEmpty
        else { return }

        if remoteMediaHost == nil {
            let diag = diagnostics
            remoteMediaHost = MacRemoteMediaHost(rustCore: rustCore) { msg in
                Task { @MainActor in
                    diag.log(level: "INFO", category: "media-host", msg)
                }
            }
        }
        let started = remoteMediaHost?.start(bindAddr: "0.0.0.0:52889", certPath: certPath, keyPath: keyPath) ?? false
        mediaHostRunning = started

        authSessionPollTask?.cancel()
        if started {
            authSessionPollTask = Task { @MainActor [weak self] in
                while !Task.isCancelled {
                    guard let self, self.allowIncomingAssist else { break }
                    let sids = await self.daemonIpc.pollAuthorizedSessions()
                    for sid in sids {
                        self.remoteMediaHost?.authorizeSession(sid)
                        self.diagnostics.log(level: "INFO", category: "media-host", "已授权来自 :52888 的远控媒体会话")
                    }
                    try? await Task.sleep(for: .milliseconds(250))
                }
            }
        }
    }

    func stopRemoteMediaHost() {
        authSessionPollTask?.cancel()
        authSessionPollTask = nil
        remoteMediaHost?.stop()
        mediaHostRunning = false
    }

    func shutdownForExit() {
        stopRemoteMediaHost()
        privacyScreen.deactivate()
        daemonIpc.stopManagedDaemon()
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
            persistPreferences()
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
        persistPreferences()
    }
}
