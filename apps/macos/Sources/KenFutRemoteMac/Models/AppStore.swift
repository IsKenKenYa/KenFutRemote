// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Shared Observable store backed by unified Rust `kfr-core` (`kfr-state.json` + single-port `:52888` host).

import AppKit
import Foundation
import Observation

enum MainNavDestination: Hashable {
    case device(String)
    case directDevices
    case allDevices
    case remoteAssist
}

@MainActor
@Observable
final class AppStore {
    let client: any KfrCoreClientProtocol
    let permissions = MacPermissionsManager()
    let diagnostics = MacDiagnosticsManager()
    let privacyScreen = MacPrivacyScreenController()
    let accountAuth = MacAccountAuthClient()
    let unifiedCore: KfrUnifiedCoreBridge?

    var rustCore: RustCoreDynamicClient? {
        (client as? LocalKfrCoreBridge)?.rustCore
    }

    var ownedDevices: [DeviceItem] = []
    var sharedDevices: [DeviceItem] = []
    var savedHosts: [SavedDirectHostDTO] = []
    var pairedClients: [PairedClientRecordDTO] = []
    var settings: StreamSettings = .default
    var selectedDestination: MainNavDestination?
    var activeSession: ActiveStreamSession?
    var activeSessionsById: [String: ActiveStreamSession] = [:]
    private(set) var streamInputs: [String: StreamInputRouter] = [:]
    var streamKeyboardSettings = StreamKeyboardSettings()

    var settingsInitialTab: SettingsTab = .general
    var settingsOpenRequestToken: Int = 0

    /// Unified single-port (`:52888`) host & preferences state (sourced from Rust `kfr-state.json`).
    var storeInfo: StoreInfoDTO?
    var hostStatus: UnifiedHostStatusDTO?
    var hostStatusMessage: String = "正在启动单端口 :52888 统一主机…"
    var localLanEndpoint: String = {
        let ip = KfrUnifiedCoreBridge.primaryLanIPv4Address() ?? "127.0.0.1"
        return "\(ip):52888"
    }()
    var localDeviceId: String = "000000000"
    var allowRemoteAssist: Bool = false
    var allowUnattendedPaired: Bool = true
    var forceRelay: Bool = false
    var localTemporaryPasscode: String = String(format: "%06d", Int.random(in: 0...999_999))
    var customAssistPasscode: String = ""
    var assistCodePolicy: String = "temp_only" // temp_only | custom_only | both

    /// 被控端授予远端的权限位（`kfr_stream.h` KFR_PERM_*），设置界面开关直接读写它。
    var hostPermissions: UInt16 = HostPermission.allBits
    var hostPermissionStatusText: String = "开关实时写入被控服务；关闭某项后对方对应操作会立即被拒绝。"
    var lastLanTargetAddress: String = "192.168.5.10:52888"
    var keepMacAwake: Bool = true
    var closeWindowBehavior: String = "隐藏到菜单栏"

    /// Milestone C Keychain-persisted account session.
    var signedInUser: ServerUserDTO?
    var accountAuthStatus: String = "未登录（可离线使用局域网直连 :52888）"

    var serverUserId: String = ""
    var serverAdminToken: String = ""
    var serverSyncStatus: String = "本机模式（未连接信令服务器）"
    var isSyncing: Bool = false
    var alertMessage: String?

    /// Live reachability & RTT cache for saved direct hosts (populated by non-auth QUIC probe).
    var hostReachabilityByEndpoint: [String: HostProbeResultDTO] = [:]
    var isProbingPresence: Bool = false
    var lastPresenceCheckAt: Date?

    private var remoteMediaHost: MacRemoteMediaHost?
    private var presenceLoopTask: Task<Void, Never>?
    private var signalRelayPollerTask: Task<Void, Never>?
    private var appActivePresenceObserver: NSObjectProtocol?
    private var localMacDisplayName: String = Host.current().localizedName ?? ProcessInfo.processInfo.hostName

    init(client: any KfrCoreClientProtocol) {
        self.client = client
        if let rc = (client as? LocalKfrCoreBridge)?.rustCore {
            self.unifiedCore = KfrUnifiedCoreBridge(rustCore: rc)
        } else {
            self.unifiedCore = nil
        }
    }

    var allKnownDevices: [DeviceItem] {
        ownedDevices + sharedDevices
    }

    var selectedDevice: DeviceItem? {
        guard case .device(let id) = selectedDestination else { return nil }
        return allKnownDevices.first { $0.id == id }
    }

    func bootstrap() async {
        // 1. Load unified state from Rust `kfr-core` (`~/Library/Application Support/KenFutRemote/kfr-state.json`)
        let localDeviceList = await client.listOwnedDevices()
        if let local = localDeviceList.first {
            localMacDisplayName = local.displayName
        }

        var devices = localDeviceList
        if let unified = unifiedCore, unified.isOpen {
            storeInfo = unified.info
            if let st = unified.getState() {
                localDeviceId = st.local_device_id
                let p = st.preferences
                settings = StreamSettings(
                    codec: Self.parseCodec(p.preferred_codec),
                    targetFps: Int(max(30, min(240, p.target_fps))),
                    bitrateKbps: Int(max(4, min(500, p.bitrate_mbps))) * 1000,
                    serverUrl: p.server_url.isEmpty ? "http://127.0.0.1:4432" : p.server_url,
                    captureResolution: .balancedLogical
                )
                try? await client.saveSettings(settings)
                allowRemoteAssist = p.allow_remote_assist && permissions.isScreenCaptureGranted
                allowUnattendedPaired = p.allow_unattended_paired
                forceRelay = p.force_relay
                assistCodePolicy = p.assist_code_policy
                customAssistPasscode = p.custom_assist_code
                savedHosts = st.saved_hosts
                pairedClients = st.paired_clients
                permissions.allowHostControl = allowRemoteAssist || allowUnattendedPaired

                for saved in st.saved_hosts {
                    devices.append(deviceItem(from: saved))
                    if lastLanTargetAddress == "192.168.5.10:52888" {
                        lastLanTargetAddress = saved.endpoint
                    }
                }
            }
        } else {
            settings = await client.loadSettings()
            hostStatusMessage = unifiedCore?.openError ?? "未加载 libkfr_core.dylib"
        }

        ownedDevices = devices
        sharedDevices = await client.listSharedDevices()
        diagnostics.refreshHardwareProfile(rustCore: rustCore)

        if let saved = await accountAuth.loadStoredSession() {
            signedInUser = saved.user
            settings.serverUrl = saved.serverUrl
            accountAuthStatus = "已登录：\(saved.user.username) (\(saved.tenantId))"
        }
        if selectedDestination == nil, let first = ownedDevices.first {
            selectedDestination = .device(first.id)
        }

        startUnifiedSinglePortHost()
        startPresenceMonitoring()
        startSignalRelayPollerIfSignedIn()
    }

    func reloadUnifiedStateFromRust() {
        guard let unified = unifiedCore, let st = unified.getState() else { return }
        localDeviceId = st.local_device_id
        savedHosts = st.saved_hosts
        pairedClients = st.paired_clients

        let localHost = ownedDevices.first { $0.id == "local-this-mac" } ?? detectLocalMacDevice()
        var remoteOwned: [DeviceItem] = []
        for saved in st.saved_hosts {
            // Preserve live ephemeral session_id if already held in memory
            let prev = ownedDevices.first { $0.id == saved.id || $0.observedAddress == saved.endpoint }
            var item = deviceItem(from: saved)
            if let prevSession = prev?.lanSessionId {
                item = DeviceItem(
                    id: item.id,
                    displayName: item.displayName,
                    platform: item.platform,
                    isOnline: item.isOnline,
                    route: item.route,
                    observedAddress: item.observedAddress,
                    resolutionHint: item.resolutionHint,
                    lanSessionId: prevSession,
                    lanSpkiPin: item.lanSpkiPin,
                    mediaPort: item.mediaPort
                )
            }
            remoteOwned.append(item)
        }
        remoteOwned.sort { lhs, rhs in
            if lhs.isOnline != rhs.isOnline { return lhs.isOnline && !rhs.isOnline }
            return lhs.displayName.localizedStandardCompare(rhs.displayName) == .orderedAscending
        }
        ownedDevices = [localHost] + remoteOwned
        if let host = remoteMediaHost, let hs = host.currentStatus() {
            hostStatus = hs
        }
    }

    // MARK: - Live Host Presence & RTT Probing

    func rttMs(for device: DeviceItem) -> UInt32? {
        guard let addr = device.observedAddress else { return nil }
        return hostReachabilityByEndpoint[addr]?.rtt_ms
    }

    func probeError(for device: DeviceItem) -> String? {
        guard let addr = device.observedAddress else { return nil }
        return hostReachabilityByEndpoint[addr]?.error
    }

    func startPresenceMonitoring() {
        presenceLoopTask?.cancel()
        if let obs = appActivePresenceObserver {
            NotificationCenter.default.removeObserver(obs)
            appActivePresenceObserver = nil
        }
        appActivePresenceObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didBecomeActiveNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                await self?.probeAllSavedHosts()
            }
        }
        presenceLoopTask = Task { @MainActor [weak self] in
            await self?.probeAllSavedHosts()
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(10))
                guard !Task.isCancelled, let self else { break }
                if NSApp.isActive && !self.savedHosts.isEmpty {
                    await self.probeAllSavedHosts()
                }
            }
        }
    }

    func probeAllSavedHosts() async {
        guard let unified = unifiedCore, unified.isOpen else { return }
        let endpoints = savedHosts.map(\.endpoint)
        guard !endpoints.isEmpty else {
            lastPresenceCheckAt = Date()
            return
        }
        isProbingPresence = true
        defer {
            isProbingPresence = false
            lastPresenceCheckAt = Date()
        }

        let results: [HostProbeResultDTO] = await withTaskGroup(of: HostProbeResultDTO.self) { group in
            for ep in endpoints {
                group.addTask {
                    await unified.probeHost(endpointAddr: ep, timeoutMs: 900)
                }
            }
            var collected: [HostProbeResultDTO] = []
            for await res in group {
                collected.append(res)
            }
            return collected
        }
        for res in results {
            hostReachabilityByEndpoint[res.endpoint] = res
        }
        reloadUnifiedStateFromRust()
    }

    func probeSingleHost(endpoint: String) async {
        guard let unified = unifiedCore, unified.isOpen else { return }
        isProbingPresence = true
        defer {
            isProbingPresence = false
            lastPresenceCheckAt = Date()
        }
        let res = await unified.probeHost(endpointAddr: endpoint, timeoutMs: 1_200)
        hostReachabilityByEndpoint[res.endpoint] = res
        reloadUnifiedStateFromRust()
    }

    // MARK: - Unified Single-Port (:52888) Host Lifecycle

    func startUnifiedSinglePortHost() {
        guard let unified = unifiedCore, unified.isOpen else {
            hostStatusMessage = unifiedCore?.openError ?? "统一状态仓库未打开"
            return
        }
        if remoteMediaHost == nil {
            let diag = diagnostics
            let priv = privacyScreen
            priv.onOverlayWindowIDsChanged = { [weak self] ids in
                self?.remoteMediaHost?.updateExcludedWindowIDs(ids)
            }
            remoteMediaHost = MacRemoteMediaHost(
                unifiedCore: unified,
                onPrivacyModeRequest: { [weak self] enabled in
                    Task { @MainActor in
                        if enabled {
                            priv.activate(muteLocalSpeaker: true)
                        } else {
                            priv.deactivate()
                        }
                        self?.remoteMediaHost?.updateExcludedWindowIDs(priv.activeOverlayWindowIDs)
                    }
                },
                onSendSasRequest: {
                    Task { @MainActor in
                        diag.log(level: "INFO", category: "unified-host", "收到远端 Ctrl+Alt+Del (SAS) 请求（macOS 本机无需 SAS 序列）")
                    }
                },
                onVirtualDisplayToggleRequest: { [weak self] enabled, width, height, refreshHz in
                    Task { @MainActor in
                        let bridge = SidecarClientBridge(rustCore: self?.rustCore)
                        let result = await Task.detached {
                            bridge.toggleMacVirtualDisplay(
                                enabled: enabled,
                                width: width,
                                height: height,
                                refreshHz: refreshHz
                            )
                        }.value
                        diag.log(
                            level: "INFO",
                            category: "unified-host",
                            "远端虚拟显示器控制(\(enabled ? "开启" : "关闭") \(width)×\(height)@\(refreshHz)Hz) -> \(result)"
                        )
                    }
                },
                onSessionEnded: {
                    Task { @MainActor in
                        if priv.isActive {
                            priv.deactivate()
                            diag.log(level: "INFO", category: "unified-host", "远端会话已断开，已自动关闭隐私屏并恢复本机显示与声音")
                        }
                    }
                },
                onStreamError: { [weak self] message in
                    Task { @MainActor in
                        guard let self else { return }
                        self.alertMessage = message
                        self.diagnostics.log(level: "ERROR", category: "unified-host", message)
                    }
                }
            ) { msg in
                Task { @MainActor in
                    diag.log(level: "INFO", category: "unified-host", msg)
                }
            }
        }
        let res = remoteMediaHost?.start(
            bindAddr: "0.0.0.0:52888",
            displayName: localMacDisplayName,
            tempPasscode: localTemporaryPasscode,
            permissions: hostPermissions
        ) ?? (false, "主机初始化失败")

        if res.started {
            hostStatus = remoteMediaHost?.currentStatus()
            let ip = KfrUnifiedCoreBridge.primaryLanIPv4Address() ?? "127.0.0.1"
            let port = hostStatus?.bind_addr.split(separator: ":").last.map(String.init) ?? "52888"
            localLanEndpoint = "\(ip):\(port)"
            refreshHostStatusMessage()
            syncHostAssistConfigToRust()
            refreshHostPermissions()
        } else {
            hostStatusMessage = "单端口 :52888 启动失败：\(res.error ?? "端口被占用")"
            diagnostics.log(level: "ERROR", category: "unified-host", hostStatusMessage)
        }
    }

    /// 读取宿主当前真正执行的权限位，供设置界面在打开时对齐开关状态。
    func refreshHostPermissions() {
        guard let host = remoteMediaHost else {
            hostPermissionStatusText = "被控服务未运行，开关选择会在下次启动被控服务时生效。"
            return
        }
        guard let granted = host.grantedPermissions() else {
            hostPermissionStatusText = "无法读取被控端权限（libkfr_core.dylib 缺少 kfr_core_host_granted_permissions）。"
            return
        }
        hostPermissions = granted | HostPermission.view.rawValue
        hostPermissionStatusText = granted == 0
            ? "宿主尚未对任何会话授权；开关在对方接入后立即生效。"
            : "已同步宿主当前授予的权限：\(HostPermission.titles(for: hostPermissions))。"
    }

    /// 实时切换单项被控权限；宿主会切断正在使用该能力的会话并回传本次撤销的位。
    func setHostPermission(_ permission: HostPermission, enabled: Bool) {
        let previous = hostPermissions
        var mask = previous
        if enabled {
            mask |= permission.rawValue
        } else {
            mask &= ~permission.rawValue
        }
        // 画面查看是被控会话的前提，始终保留，避免出现“已连接但永远黑屏”的不可解释状态。
        mask |= HostPermission.view.rawValue
        hostPermissions = mask

        guard let host = remoteMediaHost else {
            hostPermissionStatusText = "被控服务未运行，本次选择会在下次启动被控服务时生效。"
            return
        }
        guard let revoked = host.setPermissions(mask) else {
            // 写入失败时把开关退回真实状态，避免界面显示未生效的权限。
            hostPermissions = previous
            let message = "写入被控端权限失败：被控服务未运行，或 dylib 缺少 kfr_core_host_set_permissions。"
            hostPermissionStatusText = message
            alertMessage = message
            diagnostics.log(level: "ERROR", category: "unified-host", message)
            return
        }
        if let granted = host.grantedPermissions() {
            hostPermissions = granted | HostPermission.view.rawValue
        }
        hostPermissionStatusText = revoked == 0
            ? "已实时生效：当前授予 \(HostPermission.titles(for: hostPermissions))。"
            : "已实时生效，并立即切断了对方正在使用的：\(HostPermission.titles(for: revoked))。"
        diagnostics.log(level: "INFO", category: "unified-host", hostPermissionStatusText)
    }

    func setRemoteAssistEnabled(_ enabled: Bool) {
        if enabled {
            switch permissions.liveHostReadiness() {
            case .missingScreenCapture:
                allowRemoteAssist = false
                alertMessage = "缺少「录屏与系统录音」权限，已为您打开系统设置；授权后完全重启应用即可开启远程协助。"
                permissions.openSystemSettings(for: .screenCapture)
                return
            case .missingAccessibility:
                alertMessage = "已开启远程协助，但本机尚未授予「辅助功能」权限：远端仅可观看画面，无法控制鼠标键盘。已为您打开系统设置。"
                permissions.requestOrOpenSettings(for: .accessibility)
            case .ready:
                break
            }
        }
        allowRemoteAssist = enabled
        permissions.allowHostControl = allowRemoteAssist || allowUnattendedPaired
        persistPreferencesToRust()
        syncHostAssistConfigToRust()
        refreshHostStatusMessage()
    }

    func setUnattendedPairedEnabled(_ enabled: Bool) {
        if enabled {
            switch permissions.liveHostReadiness() {
            case .missingScreenCapture:
                allowUnattendedPaired = false
                alertMessage = "缺少「录屏与系统录音」权限，已为您打开系统设置；授权后即可允许已配对设备无人值守连接。"
                permissions.openSystemSettings(for: .screenCapture)
                return
            case .missingAccessibility:
                alertMessage = "已开启无人值守，但本机尚未授予「辅助功能」权限：远端仅可观看画面，无法控制键鼠。已为您打开系统设置。"
                permissions.requestOrOpenSettings(for: .accessibility)
            case .ready:
                break
            }
        }
        allowUnattendedPaired = enabled
        permissions.allowHostControl = allowRemoteAssist || allowUnattendedPaired
        persistPreferencesToRust()
        syncHostAssistConfigToRust()
        refreshHostStatusMessage()
    }

    func rotateTemporaryPasscode() {
        localTemporaryPasscode = String(format: "%06d", Int.random(in: 0...999_999))
        syncHostAssistConfigToRust()
    }

    func updateCustomPasscode(_ code: String) {
        customAssistPasscode = code
        persistPreferencesToRust()
        syncHostAssistConfigToRust()
    }

    func updateAssistCodePolicy(_ policy: String) {
        assistCodePolicy = policy
        persistPreferencesToRust()
        syncHostAssistConfigToRust()
    }

    func revokePairedClient(ed25519PubHex: String) {
        guard let unified = unifiedCore else { return }
        if unified.revokePairedClient(ed25519PubHex) {
            reloadUnifiedStateFromRust()
            refreshHostStatusMessage()
        }
    }

    func removeSavedHost(_ endpointOrId: String) {
        guard let unified = unifiedCore else { return }
        if unified.removeHost(endpointOrId) {
            reloadUnifiedStateFromRust()
        }
    }

    private func syncHostAssistConfigToRust() {
        let policyCode: UInt8 = switch assistCodePolicy {
        case "custom_only": 1
        case "both": 2
        default: 0
        }
        _ = remoteMediaHost?.updateAssistConfig(
            allowRemoteAssist: allowRemoteAssist && permissions.isScreenCaptureGranted,
            allowUnattendedPaired: allowUnattendedPaired && permissions.isScreenCaptureGranted,
            policyCode: policyCode,
            tempPasscode: localTemporaryPasscode,
            customPasscode: customAssistPasscode
        )
        hostStatus = remoteMediaHost?.currentStatus()
    }

    func setForceRelay(_ enabled: Bool) {
        forceRelay = enabled
        persistPreferencesToRust()
    }

    func requestRelayFallbackTicket(for device: DeviceItem, sessionId: String) async throws -> RelayTicketPairResponseDTO {
        let clientDeviceId = storeInfo?.local_device_id ?? localDeviceId
        return try await accountAuth.requestRelayTickets(
            sessionId: sessionId,
            hostDeviceId: device.id,
            clientDeviceId: clientDeviceId
        )
    }

    func stopSignalRelayPoller() {
        signalRelayPollerTask?.cancel()
        signalRelayPollerTask = nil
    }

    /// 登录 kfr-server 后自动注册本机并维持信令在线态，收到 RelayTicketIssued 立即触发宿主并发接入中转。
    func startSignalRelayPollerIfSignedIn() {
        stopSignalRelayPoller()
        guard signedInUser != nil,
              let unified = unifiedCore,
              let info = unified.info
        else { return }
        let auth = accountAuth
        let displayName = localMacDisplayName
        let deviceId = info.local_device_id
        let pubKey = info.ed25519_pub_hex
        signalRelayPollerTask = Task { [weak self] in
            var presenceToken: PresenceTokenDTO?
            try? await auth.registerMyDevice(
                id: deviceId,
                displayName: displayName,
                platform: "macos",
                publicKeyEd25519: pubKey
            )
            while !Task.isCancelled {
                let now = Int64(Date().timeIntervalSince1970)
                if presenceToken == nil || (presenceToken?.expires_at_unix ?? 0) <= now + 15 {
                    presenceToken = try? await auth.authenticateDevicePresence(
                        deviceId: deviceId,
                        publicKeyEd25519: pubKey,
                        signChallenge: { challenge in
                            unified.signSignalChallengeHex(
                                deviceId: challenge.device_id,
                                nonceHex: challenge.nonce_hex,
                                expiresAtUnix: challenge.expires_at_unix
                            )
                        }
                    )
                }
                if let tok = presenceToken?.token,
                   let events = try? await auth.pollSignalEvents(deviceId: deviceId, presenceToken: tok)
                {
                    for ev in events where ev.message.type == "relay_ticket_issued" {
                        guard let ticketId = ev.message.ticket_id,
                              let sid = ev.message.session_id,
                              let cid = ev.message.client_device_id,
                              let peerPub = ev.peer_public_key_ed25519,
                              let relayAddr = ev.relay_addr,
                              let relayPin = ev.relay_spki_pin_hex
                        else { continue }
                        let maxPerms: UInt16? = {
                            if ev.access?.is_owner == true { return 0x01FF }
                            switch ev.access?.effective_permission {
                            case "view_only": return 0x0001
                            case "control": return 0x004F // VIEW|INPUT|CLIPBOARD|AUDIO|PRIVACY_MODE（不含文件传输与端口映射）
                            case "admin": return 0x01FF
                            default: return nil
                            }
                        }()
                        guard let maxPerms else { continue }
                        let hostRef = await MainActor.run { self?.remoteMediaHost }
                        Task.detached(priority: .userInitiated) {
                            _ = await hostRef?.authorizeAndAttachRelay(
                                sessionId: sid,
                                clientDeviceId: cid,
                                clientEd25519PubHex: peerPub,
                                relayAddr: relayAddr,
                                ticketIdHex: ticketId,
                                relaySpkiPinHex: relayPin,
                                maxPermissions: maxPerms
                            )
                        }
                    }
                } else {
                    presenceToken = nil
                }
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    func persistPreferencesToRust() {
        guard let unified = unifiedCore, unified.isOpen else { return }
        let dto = KfrPreferencesDTO(
            language: "zh-CN",
            preferred_codec: settings.codec.rawValue,
            target_fps: UInt16(max(30, min(240, settings.targetFps))),
            bitrate_mbps: UInt16(max(4, min(500, Int(settings.bitrateMbps.rounded())))),
            allow_remote_assist: allowRemoteAssist,
            allow_unattended_paired: allowUnattendedPaired,
            assist_code_policy: assistCodePolicy,
            custom_assist_code: customAssistPasscode,
            server_url: settings.serverUrl,
            force_relay: forceRelay,
            onboarding_completed: true,
            diagnostics_opt_in: diagnostics.verboseLoggingEnabled
        )
        _ = unified.updatePreferences(dto)
    }

    private func refreshHostStatusMessage() {
        let pairedCount = pairedClients.count
        if allowRemoteAssist {
            hostStatusMessage = "单端口直连就绪：\(localLanEndpoint)（临时协助已开 · 已授信 \(pairedCount) 台免码设备）"
        } else if allowUnattendedPaired {
            hostStatusMessage = "单端口待命：\(localLanEndpoint)（仅已授信 \(pairedCount) 台设备免码直连，临时协助已关）"
        } else {
            hostStatusMessage = "单端口监听中（入站与免码均已关闭）"
        }
    }

    // MARK: - Direct Connect (Zero-Code PublicKeyAuth + 6-Digit Pair/Assist)

    func isDevicePaired(_ device: DeviceItem) -> Bool {
        guard let addr = device.observedAddress else { return false }
        return savedHosts.contains { $0.endpoint.caseInsensitiveCompare(addr) == .orderedSame && $0.paired }
    }

    func pairAndSaveDirectHost(
        endpoint: String,
        passcode: String,
        customAlias: String
    ) async -> (ok: Bool, message: String, result: DirectConnectResultDTO) {
        let res = await directConnect(endpoint: endpoint, passcode: passcode, pairPermanently: true)
        guard res.ok && res.accepted else {
            return (false, Self.formatDirectConnectError(res), res)
        }
        let trimmedAlias = customAlias.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedAlias.isEmpty, let unified = unifiedCore {
            let now = UInt64(Date().timeIntervalSince1970)
            let updated = SavedDirectHostDTO(
                id: res.endpoint,
                endpoint: res.endpoint,
                display_name: trimmedAlias,
                platform: res.host_platform,
                spki_sha256_hex: res.spki_sha256_hex,
                paired: res.paired,
                added_at_unix: now,
                last_connected_unix: now
            )
            _ = unified.upsertHost(updated)
            reloadUnifiedStateFromRust()
        }
        let name = trimmedAlias.isEmpty
            ? (res.host_display_name.isEmpty ? res.endpoint : res.host_display_name)
            : trimmedAlias
        let msg = res.paired
            ? "已永久配对「\(name)」，后续点击「进入远控」即可免验证码秒连。"
            : "已验证并保存「\(name)」（对端升级后将自动支持免码直连）。"
        return (true, msg, res)
    }

    func temporaryAssistConnect(
        endpoint: String,
        passcode: String
    ) async -> (ok: Bool, message: String, device: DeviceItem?, result: DirectConnectResultDTO) {
        let res = await directConnect(endpoint: endpoint, passcode: passcode, pairPermanently: false)
        guard res.ok && res.accepted, let sid = res.session_id else {
            return (false, Self.formatDirectConnectError(res), nil, res)
        }
        let mediaPort = UInt16(res.media_endpoint.split(separator: ":").last.flatMap { UInt16($0) } ?? 52_888)
        let target = DeviceItem(
            id: "assist-\(res.endpoint)",
            displayName: res.host_display_name.isEmpty ? res.endpoint : res.host_display_name,
            platform: DevicePlatform(rawValue: res.host_platform) ?? .windows,
            isOnline: true,
            route: .l1DirectUdp,
            observedAddress: res.endpoint,
            resolutionHint: "临时协助 (:\(mediaPort))",
            lanSessionId: sid,
            lanSpkiPin: res.spki_sha256_hex,
            mediaPort: mediaPort
        )
        return (true, "已进入一次性协助：\(target.displayName)", target, res)
    }

    static func formatDirectConnectError(_ res: DirectConnectResultDTO) -> String {
        if res.needs_passcode {
            return "首次连接或信任已失效，请输入对方屏幕上的 6 位验证码完成配对。"
        }
        switch res.reason {
        case "incoming_disabled":
            return "被控端未开启「允许临时远程协助」开关。"
        case "incorrect_passcode":
            return "6 位验证码错误，请核对对方屏幕。"
        case "rate_limited":
            return "错误次数过多，已被对方限流锁定 30 秒。"
        case "unpaired_client":
            return "本机未在对方信任列表中（可能已被撤销），请重新输入 6 位验证码配对。"
        default:
            return res.error ?? res.reason ?? "连接失败，请确认对方已启动且放行 UDP 52888。"
        }
    }

    func directConnect(
        endpoint: String,
        passcode: String?,
        pairPermanently: Bool
    ) async -> DirectConnectResultDTO {
        guard let unified = unifiedCore, unified.isOpen else {
            return DirectConnectResultDTO(
                ok: false, accepted: false, paired: false, needs_passcode: false,
                endpoint: endpoint, media_endpoint: "", host_display_name: "",
                host_platform: "", spki_sha256_hex: "", session_id: nil, reason: nil,
                error: unifiedCore?.openError ?? "统一状态库未加载"
            )
        }
        let result = await unified.directConnect(
            endpointAddr: endpoint,
            passcode: passcode,
            pairPermanently: pairPermanently,
            clientDisplayName: localMacDisplayName,
            timeoutMs: 4500
        )
        if result.accepted {
            hostReachabilityByEndpoint[result.endpoint] = HostProbeResultDTO(
                endpoint: result.endpoint, online: true, rtt_ms: hostReachabilityByEndpoint[result.endpoint]?.rtt_ms ?? 1,
                spki_match: true, error: nil
            )
            reloadUnifiedStateFromRust()
            // Only attach into ownedDevices when pairing permanently or reconnecting an already-paired host;
            // one-time Remote Assist sessions stay ephemeral and never pollute "我的设备".
            if pairPermanently || result.paired {
                let mediaPort = UInt16(result.media_endpoint.split(separator: ":").last.flatMap { UInt16($0) } ?? 52_888)
                let item = DeviceItem(
                    id: "direct-\(result.endpoint)",
                    displayName: result.host_display_name.isEmpty ? result.endpoint : result.host_display_name,
                    platform: DevicePlatform(rawValue: result.host_platform) ?? .windows,
                    isOnline: true,
                    route: .l1DirectUdp,
                    observedAddress: result.endpoint,
                    resolutionHint: result.paired ? "已配对 · 免码直连 (:\(mediaPort))" : "直连 (:\(mediaPort))",
                    lanSessionId: result.session_id,
                    lanSpkiPin: result.spki_sha256_hex,
                    mediaPort: mediaPort
                )
                upsertInMemoryDevice(item)
            }
        } else if !result.ok {
            hostReachabilityByEndpoint[result.endpoint] = HostProbeResultDTO(
                endpoint: result.endpoint, online: false, rtt_ms: nil, spki_match: false, error: result.error
            )
            reloadUnifiedStateFromRust()
        }
        return result
    }

    func connect(device: DeviceItem, viewOnly: Bool = false) async -> ActiveStreamSession? {
        var targetDevice = device

        // For saved remote Direct/LAN devices without a fresh session_id, attempt zero-code Ed25519 PublicKeyAuth first!
        if device.id != "local-this-mac",
           let addr = device.observedAddress,
           device.lanSessionId == nil
        {
            let res = await directConnect(endpoint: addr, passcode: nil, pairPermanently: false)
            if res.accepted, let sid = res.session_id {
                let mediaPort = UInt16(res.media_endpoint.split(separator: ":").last.flatMap { UInt16($0) } ?? 52_888)
                targetDevice = DeviceItem(
                    id: device.id,
                    displayName: res.host_display_name.isEmpty ? device.displayName : res.host_display_name,
                    platform: DevicePlatform(rawValue: res.host_platform) ?? device.platform,
                    isOnline: true,
                    route: .l1DirectUdp,
                    observedAddress: res.endpoint,
                    resolutionHint: res.paired ? "已配对 · 免码直连 (:\(mediaPort))" : "直连 (:\(mediaPort))",
                    lanSessionId: sid,
                    lanSpkiPin: res.spki_sha256_hex,
                    mediaPort: mediaPort
                )
                upsertInMemoryDevice(targetDevice)
            } else if res.needs_passcode {
                alertMessage = "与 \(device.displayName) 尚未完成永久配对（或信任已被对方撤销）。请在「添加直连设备」输入一次 6 位验证码完成配对，之后即可永久免码秒连。"
                selectedDestination = .directDevices
                lastLanTargetAddress = addr
                return nil
            } else {
                alertMessage = "连接 \(device.displayName) 失败：\(Self.formatDirectConnectError(res))"
                return nil
            }
        }

        do {
            let session = try await client.connect(
                device: targetDevice,
                settings: settings,
                viewOnly: viewOnly
            )
            streamInputs[session.id] = StreamInputRouter(
                isViewOnly: session.effectivePermission == .viewOnly,
                mayControl: session.device.sharePermission != .viewOnly && session.device.id != "local-this-mac"
            )
            activeSession = session
            activeSessionsById[session.id] = session
            return session
        } catch {
            alertMessage = error.localizedDescription
            return nil
        }
    }

    func syncFromServer() async {
        let uid = serverUserId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !uid.isEmpty else {
            alertMessage = "请先在「设置 → 网络」登录账号或填写用户 ID 后再同步设备。"
            return
        }
        isSyncing = true
        defer { isSyncing = false }

        do {
            let result = try await client.syncFromServer(
                userId: uid,
                adminToken: serverAdminToken.isEmpty ? nil : serverAdminToken
            )
            for item in result.owned { upsertInMemoryDevice(item) }
            sharedDevices = result.shared
            serverSyncStatus = "已同步 \(result.owned.count) 台自有 / \(sharedDevices.count) 台共享设备"
        } catch {
            serverSyncStatus = "同步失败"
            alertMessage = error.localizedDescription
        }
    }

    func saveSettings(_ updated: StreamSettings) async {
        do {
            try await client.saveSettings(updated)
            settings = updated
            persistPreferencesToRust()
        } catch {
            alertMessage = error.localizedDescription
        }
    }

    func openSettings(tab: SettingsTab = .general) {
        settingsInitialTab = tab
        settingsOpenRequestToken += 1
    }

    /// Re-authenticates a paired remote host via zero-code Ed25519 `PublicKeyAuth` to mint a fresh
    /// single-use media `session_id` for in-window retries after transient drops.
    func refreshRemoteSessionId(for device: DeviceItem) async -> String? {
        guard device.id != "local-this-mac", let addr = device.observedAddress else {
            return device.lanSessionId
        }
        let res = await directConnect(endpoint: addr, passcode: nil, pairPermanently: false)
        guard res.accepted, let sid = res.session_id else {
            return nil
        }
        return sid
    }

    func disconnect(sessionId: String) async {
        streamInputs.removeValue(forKey: sessionId)?.detach()
        await client.disconnect(sessionId: sessionId)
        let disconnectedDevId = activeSessionsById[sessionId]?.device.id
        activeSessionsById.removeValue(forKey: sessionId)
        if activeSession?.id == sessionId {
            activeSession = nil
        }
        // Clear single-use session_id on the device item so next connect refreshes cleanly via PublicKeyAuth
        if let devId = disconnectedDevId,
           let idx = ownedDevices.firstIndex(where: { $0.id == devId }),
           devId != "local-this-mac"
        {
            let old = ownedDevices[idx]
            ownedDevices[idx] = DeviceItem(
                id: old.id,
                displayName: old.displayName,
                platform: old.platform,
                isOnline: old.isOnline,
                route: old.route,
                observedAddress: old.observedAddress,
                resolutionHint: old.resolutionHint,
                lanSessionId: nil,
                lanSpkiPin: old.lanSpkiPin,
                mediaPort: old.mediaPort
            )
        }
        if activeSessionsById.isEmpty && privacyScreen.isActive {
            privacyScreen.deactivate()
        }
    }

    func upsertInMemoryDevice(_ device: DeviceItem) {
        if let idx = ownedDevices.firstIndex(where: { $0.id == device.id || ($0.observedAddress != nil && $0.observedAddress == device.observedAddress) }) {
            ownedDevices[idx] = device
        } else {
            ownedDevices.append(device)
        }
    }

    func revokeAccountDevice(deviceId: String) async -> Bool {
        do {
            let kicked = try await accountAuth.revokeMyDevice(deviceId: deviceId)
            ownedDevices.removeAll { $0.id == deviceId }
            accountAuthStatus = "已吊销设备 \(deviceId)（断开 \(kicked) 条中转会话）"
            return true
        } catch {
            accountAuthStatus = error.localizedDescription
            return false
        }
    }

    func shutdownForExit() {
        presenceLoopTask?.cancel()
        presenceLoopTask = nil
        signalRelayPollerTask?.cancel()
        signalRelayPollerTask = nil
        if let obs = appActivePresenceObserver {
            NotificationCenter.default.removeObserver(obs)
            appActivePresenceObserver = nil
        }
        remoteMediaHost?.stop()
        remoteMediaHost = nil
        privacyScreen.deactivate()
    }

    // MARK: - Helpers

    private static func parseCodec(_ raw: String) -> VideoCodec {
        switch raw.lowercased() {
        case "h264": .h264
        case "av1": .av1
        default: .hevc
        }
    }

    private func deviceItem(from saved: SavedDirectHostDTO) -> DeviceItem {
        let port = UInt16(saved.endpoint.split(separator: ":").last.flatMap { UInt16($0) } ?? 52_888)
        let probe = hostReachabilityByEndpoint[saved.endpoint]
        let isOnline = probe?.online ?? false
        let hint: String
        if let rtt = probe?.rtt_ms, isOnline {
            hint = saved.paired ? "已配对 · 免码直连 · \(rtt) ms" : "局域网设备 · \(rtt) ms"
        } else {
            hint = saved.paired ? "已配对 · 当前离线 (:\(port))" : "当前离线 (:\(port))"
        }
        return DeviceItem(
            id: saved.id.isEmpty ? "direct-\(saved.endpoint)" : saved.id,
            displayName: saved.displayNameOrFallback,
            platform: DevicePlatform(rawValue: saved.platform) ?? .windows,
            isOnline: isOnline,
            route: .l1DirectUdp,
            observedAddress: saved.endpoint,
            resolutionHint: hint,
            lanSessionId: nil,
            lanSpkiPin: saved.spki_sha256_hex.isEmpty ? nil : saved.spki_sha256_hex,
            mediaPort: port
        )
    }
}

enum StreamInputEvent: Equatable {
    case move(Double, Double)
    case button(Int32, Bool)
    case wheel(Int32, Int32)
    case key(UInt16, Bool, UInt8)
    case sas
}

@MainActor
@Observable
final class StreamInputRouter {
    private(set) var isViewOnly: Bool
    private let mayControl: Bool
    private var hostAllowsInput = false
    private var deliver: ((StreamInputEvent) -> Void)?
    @ObservationIgnored private var heldButtons: Set<Int32> = []
    @ObservationIgnored private var heldKeys: Set<UInt16> = []
    @ObservationIgnored private var physicalKeys: [UInt16: UInt16] = [:]

    init(isViewOnly: Bool, mayControl: Bool) {
        self.isViewOnly = isViewOnly || !mayControl
        self.mayControl = mayControl
    }

    var canControl: Bool { mayControl && hostAllowsInput && deliver != nil }
    var acceptsInput: Bool { canControl && !isViewOnly }

    func attach(_ deliver: @escaping (StreamInputEvent) -> Void) {
        self.deliver = deliver
    }

    func detach() {
        releaseHeldInput()
        deliver = nil
        hostAllowsInput = false
    }

    func grantInput(_ allowed: Bool) {
        if !allowed { releaseHeldInput() }
        hostAllowsInput = allowed
    }

    func setViewOnly(_ enabled: Bool) {
        guard enabled || canControl else { return }
        if enabled { releaseHeldInput() }
        isViewOnly = enabled
    }

    func send(_ event: StreamInputEvent) {
        guard acceptsInput else { return }
        switch event {
        case .button(let button, let pressed):
            if pressed {
                heldButtons.insert(button)
            } else if heldButtons.remove(button) == nil {
                return
            }
        case .key(let code, let pressed, _):
            if pressed {
                heldKeys.insert(code)
            } else if heldKeys.remove(code) == nil {
                return
            }
        default:
            break
        }
        deliver?(event)
    }

    func isHoldingPhysicalKey(_ keyCode: UInt16) -> Bool {
        physicalKeys[keyCode] != nil
    }

    func sendPhysicalKey(_ keyCode: UInt16, pressed: Bool, mapped: MappedStreamKey) {
        guard acceptsInput else { return }
        if pressed {
            let scanCode = physicalKeys[keyCode] ?? mapped.scanCode
            physicalKeys[keyCode] = scanCode
            send(.key(scanCode, true, mapped.modifiers))
        } else if let scanCode = physicalKeys.removeValue(forKey: keyCode),
                  !physicalKeys.values.contains(scanCode) {
            send(.key(scanCode, false, mapped.modifiers))
        }
    }

    func releaseHeldInput() {
        for button in heldButtons { deliver?(.button(button, false)) }
        for code in heldKeys { deliver?(.key(code, false, 0)) }
        heldButtons.removeAll()
        heldKeys.removeAll()
        physicalKeys.removeAll()
    }
}

private extension SavedDirectHostDTO {
    var displayNameOrFallback: String {
        display_name.isEmpty ? endpoint : display_name
    }
}
