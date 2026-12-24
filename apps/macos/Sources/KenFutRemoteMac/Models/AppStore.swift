// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import AppKit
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
    let permissions: MacPermissionsManager
    private let screenRecordingGrantedAtLaunch: Bool
    let diagnostics: MacDiagnosticsManager
    let privacyScreen = MacPrivacyScreenController()
    let virtualDisplay: MacVirtualDisplayController
    let updateChecker: AppUpdateChecker
    let rdService = KfrRdService()
    let ownedDevices: [DeviceItem]
    private let defaults: UserDefaults
    private static let autoPrivacyScreenKey = "kfr.autoPrivacyScreenOnIncoming"
    private static let legacyKeepAwakeKey = "kfr.keepAwakeAlways"
    private static let sleepPreventionKey = "kfr.sleepPreventionMode"
    private static let streamSettingsKey = "kfr.streamSettings"
    private static let keyboardSettingsKey = "kfr.streamKeyboardSettings"
    private static let wakeOnLanMacsKey = "kfr.deviceWakeOnLanMacs"
    var rdIdentity: KfrRdLocalIdentity?
    var rdIdentityError: String?
    var rustDeskAccount: String?
    private(set) var rustDeskPeers: [KfrRdPeer] = []
    private(set) var incomingRequests: [KfrRdIncomingPeer] = [] {
        didSet { onIncomingRequestsChanged?(oldValue) }
    }
    private(set) var incomingControllers: [KfrRdIncomingPeer] = [] {
        didSet {
            if oldValue.isEmpty != incomingControllers.isEmpty {
                onSleepPreventionChanged?(sleepPreventionMode, hasActiveSession)
            }
        }
    }
    private(set) var pendingIncomingActions: Set<UInt32> = []
    private(set) var remoteAssistEnabled: Bool?
    private(set) var updatingRemoteAssist = false
    private(set) var remoteAssistError: String?

    var settings: StreamSettings {
        didSet { savePreference(settings, key: Self.streamSettingsKey) }
    }
    var selectedDestination: MainNavDestination? = .allDevices
    var activeSession: ActiveStreamSession?
    private(set) var activeSessionsById: [String: ActiveStreamSession] = [:] {
        didSet {
            if oldValue.isEmpty != activeSessionsById.isEmpty {
                onSleepPreventionChanged?(sleepPreventionMode, hasActiveSession)
            }
        }
    }
    private(set) var streamInputs: [String: StreamInputRouter] = [:]
    private(set) var wakeOnLanMacs: [String: String] = [:]
    private var remoteResolutionHints: [String: String] = [:]
    var streamKeyboardSettings: StreamKeyboardSettings {
        didSet { savePreference(streamKeyboardSettings, key: Self.keyboardSettingsKey) }
    }
    var settingsTab: SettingsTab = .general
    var autoPrivacyScreenOnIncoming: Bool {
        didSet { defaults.set(autoPrivacyScreenOnIncoming, forKey: Self.autoPrivacyScreenKey) }
    }
    var sleepPreventionMode: SleepPreventionMode {
        didSet {
            defaults.set(sleepPreventionMode.rawValue, forKey: Self.sleepPreventionKey)
            onSleepPreventionChanged?(sleepPreventionMode, hasActiveSession)
        }
    }
    var hasActiveSession: Bool {
        !activeSessionsById.isEmpty || !incomingControllers.isEmpty
    }
    var alertMessage: String?
    private var hostBridge: KfrRdBridge?
    var engineAbiVersion: UInt32? { hostBridge?.abiVersion }
    @ObservationIgnored private var eventTask: Task<Void, Never>?
    @ObservationIgnored var onIncomingRequestsChanged: (([KfrRdIncomingPeer]) -> Void)?
    @ObservationIgnored var onSleepPreventionChanged: ((SleepPreventionMode, Bool) -> Void)?
    @ObservationIgnored var showSettings: (() -> Void)?

    init(defaults: UserDefaults = .standard) {
        let permissions = MacPermissionsManager()
        self.permissions = permissions
        screenRecordingGrantedAtLaunch = Self.permitsIncomingControl(
            screenRecording: permissions.states[.screenCapture] ?? .unknown
        )
        self.defaults = defaults
        let diagnostics = MacDiagnosticsManager(defaults: defaults)
        self.diagnostics = diagnostics
        virtualDisplay = MacVirtualDisplayController(defaults: defaults)
        updateChecker = AppUpdateChecker(defaults: defaults)
        settings = Self.loadPreference(StreamSettings.default, defaults: defaults,
                                       key: Self.streamSettingsKey, diagnostics: diagnostics)
        streamKeyboardSettings = Self.loadPreference(StreamKeyboardSettings(), defaults: defaults,
                                                     key: Self.keyboardSettingsKey, diagnostics: diagnostics)
        autoPrivacyScreenOnIncoming = defaults.bool(forKey: Self.autoPrivacyScreenKey)
        wakeOnLanMacs = (defaults.dictionary(forKey: Self.wakeOnLanMacsKey) as? [String: String]) ?? [:]
        if let saved = defaults.string(forKey: Self.sleepPreventionKey) {
            sleepPreventionMode = SleepPreventionMode(rawValue: saved) ?? .off
        } else {
            sleepPreventionMode = defaults.bool(forKey: Self.legacyKeepAwakeKey) ? .always : .off
        }
        let screen = NSScreen.main
        let width = Int((screen?.frame.width ?? 0) * (screen?.backingScaleFactor ?? 1))
        let height = Int((screen?.frame.height ?? 0) * (screen?.backingScaleFactor ?? 1))
        let fps = screen?.maximumFramesPerSecond ?? 0
        ownedDevices = [DeviceItem(
            id: "local-this-mac", displayName: Host.current().localizedName ?? ProcessInfo.processInfo.hostName,
            platform: .macos, isOnline: true, route: .l1DirectUdp,
            resolutionHint: "\(width)×\(height) · \(fps)Hz"
        )]
    }

    var allKnownDevices: [DeviceItem] { ownedDevices + rustDeskDevices }

    var rustDeskDevices: [DeviceItem] {
        rustDeskPeers.map { peer in
            DeviceItem(
                id: peer.id, displayName: peer.label,
                platform: peer.platform.flatMap { DevicePlatform.from(raw: $0) } ?? .windows,
                isOnline: peer.online == true, route: .l1DirectUdp,
                resolutionHint: remoteResolutionHints[peer.id] ?? "",
                favorite: peer.favorite
            )
        }
    }

    var menuBarQuickConnectDevices: [DeviceItem] {
        Self.quickConnectDevices(from: rustDeskDevices)
    }

    /// 菜单栏快速连接列表：筛选在线或已收藏设备，按「收藏且在线 → 在线 → 已收藏」排序并截取前 N 项。
    nonisolated static func quickConnectDevices(from devices: [DeviceItem], limit: Int = 6) -> [DeviceItem] {
        guard limit > 0 else { return [] }
        let eligible = devices.filter { !$0.isLocalPreview && ($0.isOnline || $0.favorite == true) }
        let sorted = eligible.sorted { lhs, rhs in
            let lRank = quickConnectRank(lhs)
            let rRank = quickConnectRank(rhs)
            if lRank != rRank { return lRank < rRank }
            let nameOrder = lhs.cleanDisplayTitle.localizedStandardCompare(rhs.cleanDisplayTitle)
            if nameOrder != .orderedSame { return nameOrder == .orderedAscending }
            return lhs.id < rhs.id
        }
        return Array(sorted.prefix(limit))
    }

    private nonisolated static func quickConnectRank(_ device: DeviceItem) -> Int {
        let fav = device.favorite == true
        if fav && device.isOnline { return 0 }
        if device.isOnline { return 1 }
        return 2
    }

    func updateRemoteResolution(peerId: String, width: Int, height: Int) {
        guard width > 0, height > 0 else { return }
        let hint = "\(width)×\(height)"
        if remoteResolutionHints[peerId] != hint { remoteResolutionHints[peerId] = hint }
    }

    var selectedDevice: DeviceItem? {
        guard case .device(let id) = selectedDestination else { return nil }
        return allKnownDevices.first { $0.id == id }
    }

    func bootstrap() async {
        do {
            let bridge = try await rdService.connection()
            hostBridge = bridge
            if eventTask == nil {
                let events = rdService.hostEvents
                eventTask = Task { [weak self] in
                    for await event in events {
                        guard let self else { return }
                        applyRustDeskEvent(event)
                    }
                }
            }
            async let hardwareProfile = diagnostics.refreshHardwareProfile(engineAbiVersion: bridge.abiVersion)
            await refreshRustDeskIdentity()
            try await refreshRustDeskPeers()
            _ = await hardwareProfile
        } catch {
            rdIdentityError = error.localizedDescription
        }
    }

    func refreshRustDeskIdentity(rotatePassword: Bool = false) async {
        do {
            let identity = try await rdService.localIdentity(rotatePassword: rotatePassword)
            rdIdentity = identity
            if let account = identity.accountUsername, !account.isEmpty {
                rustDeskAccount = account
            }
            rdIdentityError = nil
        } catch {
            rdIdentityError = error.localizedDescription
        }
    }

    func refreshRustDeskPeers() async throws {
        rustDeskPeers = try await rdService.listPeers()
        let peerIDs = Set(rustDeskPeers.map(\.id)).union(activeSessionsById.values.map { $0.device.id })
        remoteResolutionHints = remoteResolutionHints.filter { peerIDs.contains($0.key) }
        if case .device(let id) = selectedDestination, !allKnownDevices.contains(where: { $0.id == id }) {
            selectedDestination = .allDevices
        }
    }

    nonisolated static func permitsIncomingControl(
        screenRecording: PermissionGrantState, grantedAtLaunch: Bool = true
    ) -> Bool {
        grantedAtLaunch && screenRecording == .granted
    }

    var canEnableIncomingControl: Bool {
        Self.permitsIncomingControl(
            screenRecording: permissions.states[.screenCapture] ?? .unknown,
            grantedAtLaunch: screenRecordingGrantedAtLaunch
        )
    }

    nonisolated static let screenRecordingRequiredMessage = "接收远程连接需要屏幕录制权限。授权后请重启应用。"

    func requireIncomingControlPermission(enabling: Bool) throws {
        if enabling && !canEnableIncomingControl {
            throw IncomingControlPermissionError.screenRecordingRequired
        }
    }

    func setAllowSameAccount(_ enabled: Bool) async throws {
        try requireIncomingControlPermission(enabling: enabled)
        try await rdService.setAllowSameAccount(enabled)
    }

    func updateRemoteAssist(_ enabled: Bool? = nil) async {
        guard !updatingRemoteAssist else { return }
        updatingRemoteAssist = true
        remoteAssistError = nil
        defer { updatingRemoteAssist = false }
        do {
            try requireIncomingControlPermission(enabling: enabled == true)
            remoteAssistEnabled = try await rdService.perform { bridge in
                if let enabled { return try bridge.setRemoteAssistEnabled(enabled) }
                return try bridge.getRemoteAssistEnabled()
            }
        } catch {
            remoteAssistError = error.localizedDescription
        }
    }

    func respondToIncoming(_ action: KfrRdIncomingAction, peer: KfrRdIncomingPeer) async {
        let matching = action == .disconnect ? incomingControllers : incomingRequests
        guard let hostBridge, matching.contains(where: { $0.id == peer.id }),
              pendingIncomingActions.insert(peer.id).inserted else { return }
        defer { pendingIncomingActions.remove(peer.id) }
        do {
            try requireIncomingControlPermission(enabling: action == .accept)
            try await Task.detached(priority: .userInitiated) {
                try hostBridge.incoming(action, connectionId: peer.id)
            }.value
            if action != .disconnect { incomingRequests.removeAll { $0.id == peer.id } }
        } catch {
            alertMessage = error.localizedDescription
        }
    }

    func applyRustDeskEvent(_ event: KfrRdEvent) {
        switch event.payload {
        case .incomingRequest(let peer):
            if peer.authorized == false, !incomingRequests.contains(where: { $0.id == peer.id }),
               !incomingControllers.contains(where: { $0.id == peer.id }) {
                incomingRequests.append(peer)
                if !canEnableIncomingControl {
                    Task { await respondToIncoming(.reject, peer: peer) }
                }
            }
        case .incomingConnected(let peer):
            incomingRequests.removeAll { $0.id == peer.id }
            if let index = incomingControllers.firstIndex(where: { $0.id == peer.id }) {
                incomingControllers[index] = peer
            } else {
                incomingControllers.append(peer)
            }
            if !canEnableIncomingControl {
                Task { await respondToIncoming(.disconnect, peer: peer) }
            } else if autoPrivacyScreenOnIncoming {
                privacyScreen.activate(muteLocalSpeaker: true)
            }
        case .incomingClosed(let peer):
            incomingRequests.removeAll { $0.id == peer.connectionId }
            incomingControllers.removeAll { $0.id == peer.connectionId }
            if incomingControllers.isEmpty { privacyScreen.deactivate() }
        default:
            break
        }

        switch event.type {
        case .peersChanged:
            Task {
                do { try await refreshRustDeskPeers() }
                catch { alertMessage = error.localizedDescription }
            }
        case .onlineState:
            if let identity = rdIdentity, let state = event.onlineState {
                rdIdentity = KfrRdLocalIdentity(
                    deviceId: identity.deviceId,
                    oneTimePassword: identity.oneTimePassword,
                    onlineState: state,
                    accountUsername: identity.accountUsername,
                    formattedId: identity.formattedId
                )
            }
        default:
            break
        }
    }

    func signInToRustDesk(username: String, password: String, totpCode: String?) async throws {
        try await rdService.login(username: username, password: password, totpCode: totpCode)
        rustDeskAccount = username
        try await refreshRustDeskPeers()
    }

    func signOutOfRustDesk() async throws {
        try await rdService.logout()
        rustDeskAccount = nil
        try await refreshRustDeskPeers()
    }

    func bootstrapServer(_ serverUrl: String) async throws -> KfrRdBootstrapServerResponse {
        let reply = try await rdService.bootstrapServer(serverUrl)
        await refreshRustDeskIdentity()
        return reply
    }

    func applyStreamPreset(_ preset: StreamPreset) async throws -> KfrRdStreamPresetReply {
        let previous = settings
        var updated = settings
        updated.streamPreset = preset
        updated.targetFps = preset.targetFps
        settings = updated
        do {
            return try await rdService.setStreamPreset(preset)
        } catch {
            if settings == updated {
                settings = previous
            }
            throw error
        }
    }

    func applyPreferredCodec(_ codec: PreferredVideoCodec) async throws -> KfrRdPreferredCodecReply {
        let previous = settings
        settings.preferredCodec = codec
        do {
            return try await rdService.setPreferredCodec(codec)
        } catch {
            if settings.preferredCodec == codec {
                settings.preferredCodec = previous.preferredCodec
            }
            throw error
        }
    }

    func changeRustDeskPeer(_ method: String, id: String, alias: String? = nil, favorite: Bool? = nil) async {
        do {
            try await rdService.changePeer(method, id: id, alias: alias, favorite: favorite)
            if method == "remove_peer", wakeOnLanMacs.removeValue(forKey: id) != nil {
                defaults.set(wakeOnLanMacs, forKey: Self.wakeOnLanMacsKey)
            }
            try await refreshRustDeskPeers()
        } catch {
            alertMessage = error.localizedDescription
        }
    }

    func wakeOnLanMac(for deviceId: String) -> String? {
        wakeOnLanMacs[deviceId]
    }

    @discardableResult
    func setWakeOnLanMac(_ rawMac: String, for deviceId: String) -> Bool {
        let trimmed = rawMac.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            wakeOnLanMacs.removeValue(forKey: deviceId)
            defaults.set(wakeOnLanMacs, forKey: Self.wakeOnLanMacsKey)
            return true
        }
        guard let normalized = WakeOnLanAddress.normalize(trimmed) else { return false }
        wakeOnLanMacs[deviceId] = normalized
        defaults.set(wakeOnLanMacs, forKey: Self.wakeOnLanMacsKey)
        return true
    }

    func sendWakeOnLan(for device: DeviceItem, broadcastIp: String? = nil, port: UInt16 = 9) async {
        guard let mac = wakeOnLanMac(for: device.id) else {
            alertMessage = "请先为「\(device.displayName)」配置 MAC 地址后再发送远程唤醒。"
            return
        }
        do {
            try await rdService.sendWakeOnLan(mac: mac, broadcastIp: broadcastIp, port: port)
            alertMessage = "已向「\(device.displayName)」（\(mac)）发送远程唤醒信号（WOL）。"
        } catch {
            alertMessage = error.localizedDescription
        }
    }

    func connect(device: DeviceItem, mode: KfrRdSessionMode = .control) -> ActiveStreamSession {
        if device.isLocalPreview {
            return openLocalPreview()
        }
        return openRustDeskSession(peerId: device.id, password: "", platform: device.platform, mode: mode)
    }

    func openLocalPreview() -> ActiveStreamSession {
        registerSession(device: ownedDevices[0], target: nil, viewOnly: true)
    }

    func openRustDeskSession(
        peerId: String, password: String, platform: DevicePlatform, viewOnly: Bool
    ) -> ActiveStreamSession {
        openRustDeskSession(peerId: peerId, password: password, platform: platform,
                            mode: viewOnly ? .viewOnly : .control)
    }

    func openRustDeskSession(
        peerId: String, password: String, platform: DevicePlatform, mode: KfrRdSessionMode
    ) -> ActiveStreamSession {
        let device = rustDeskDevices.first(where: { $0.id == peerId }) ?? DeviceItem(
            id: peerId, displayName: peerId, platform: platform, isOnline: false, route: .l1DirectUdp
        )
        return registerSession(
            device: device, target: KfrRdTarget(password: password, mode: mode), viewOnly: mode != .control
        )
    }

    private func registerSession(device: DeviceItem, target: KfrRdTarget?, viewOnly: Bool) -> ActiveStreamSession {
        var session = ActiveStreamSession(
            id: UUID().uuidString, device: device, settings: settings,
            effectivePermission: viewOnly ? .viewOnly : .control
        )
        session.rdTarget = target
        streamInputs[session.id] = StreamInputRouter(isViewOnly: viewOnly, mayControl: target?.mode == .control)
        activeSession = session
        activeSessionsById[session.id] = session
        return session
    }

    func openSettings(tab: SettingsTab = .general, using action: (() -> Void)? = nil) {
        settingsTab = tab
        NSApp.activate()
        if let show = action ?? showSettings {
            show()
        } else if !NSApp.sendAction(Selector(("showSettingsWindow:")), to: nil, from: nil) {
            diagnostics.log(level: "WARN", category: "settings", "无法打开设置窗口。")
        }
    }

    func disconnect(sessionId: String) {
        streamInputs.removeValue(forKey: sessionId)?.detach()
        activeSessionsById.removeValue(forKey: sessionId)
        if activeSession?.id == sessionId { activeSession = activeSessionsById.values.first }
    }

    func shutdownForExit() async {
        eventTask?.cancel()
        eventTask = nil
        privacyScreen.deactivate()
        virtualDisplay.destroy()
        for input in streamInputs.values { input.detach() }
        await virtualDisplay.waitForPendingOperations()
        await rdService.shutdownForExit()
    }

    private static func loadPreference<Value: Decodable>(
        _ defaultValue: Value, defaults: UserDefaults, key: String, diagnostics: MacDiagnosticsManager
    ) -> Value {
        guard let data = defaults.data(forKey: key) else { return defaultValue }
        do {
            return try JSONDecoder().decode(Value.self, from: data)
        } catch {
            diagnostics.log(level: "WARN", category: "settings", "无法读取 \(key)，已使用默认值。")
            return defaultValue
        }
    }

    private func savePreference<Value: Encodable>(_ value: Value, key: String) {
        do {
            defaults.set(try JSONEncoder().encode(value), forKey: key)
        } catch {
            alertMessage = "无法保存设置，请重试。"
        }
    }
}

private enum IncomingControlPermissionError: LocalizedError {
    case screenRecordingRequired

    var errorDescription: String? { AppStore.screenRecordingRequiredMessage }
}

enum StreamInputEvent: Equatable, Sendable {
    static let maxTextBytes = 1024

    case move(Double, Double)
    case moveRelative(Double, Double)
    case button(Int32, Bool)
    case wheel(Int32, Int32)
    case key(UInt16, Bool, UInt8)
    case releaseAll
    case text(String)
    case sas
}

@MainActor
@Observable
final class StreamInputRouter {
    private(set) var isViewOnly: Bool
    private(set) var isPausedForStaleFrame = false
    private let mayControl: Bool
    private var hostAllowsInput = false
    private var deliver: ((StreamInputEvent) -> Void)?
    @ObservationIgnored private var supportsReleaseAll = false
    @ObservationIgnored private var heldButtons: Set<Int32> = []
    @ObservationIgnored private var heldKeys: Set<UInt16> = []
    @ObservationIgnored private var physicalKeys: [UInt16: UInt16] = [:]
    @ObservationIgnored private var deferredCommands: [UInt16: MappedStreamKey] = [:]
    @ObservationIgnored private var suppressedCommandTaps: Set<UInt16> = []

    init(isViewOnly: Bool, mayControl: Bool) {
        self.isViewOnly = isViewOnly || !mayControl
        self.mayControl = mayControl
    }

    var canControl: Bool { mayControl && hostAllowsInput && deliver != nil }
    var acceptsInput: Bool { canControl && !isViewOnly && !isPausedForStaleFrame }

    func attach(supportsReleaseAll: Bool = false, _ deliver: @escaping (StreamInputEvent) -> Void) {
        self.supportsReleaseAll = supportsReleaseAll
        self.deliver = deliver
    }

    func detach() {
        releaseHeldInput()
        deliver = nil
        hostAllowsInput = false
        isPausedForStaleFrame = false
    }

    func grantInput(_ allowed: Bool) {
        if !allowed {
            releaseHeldInput()
            isPausedForStaleFrame = false
        }
        hostAllowsInput = allowed
    }

    func setStaleFramePaused(_ paused: Bool) {
        guard isPausedForStaleFrame != paused else { return }
        if paused { releaseHeldInput() }
        isPausedForStaleFrame = paused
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
        case .text(let text):
            guard !text.isEmpty, text.utf8.count <= StreamInputEvent.maxTextBytes else { return }
        case .releaseAll:
            releaseHeldInput()
            return
        default:
            break
        }
        deliver?(event)
    }

    func isHoldingPhysicalKey(_ keyCode: UInt16) -> Bool {
        physicalKeys[keyCode] != nil
    }

    func isTrackingCommandKey(_ keyCode: UInt16) -> Bool {
        deferredCommands[keyCode] != nil || isHoldingPhysicalKey(keyCode)
    }

    func deferCommandKey(_ keyCode: UInt16, mapped: MappedStreamKey) {
        guard acceptsInput else { return }
        deferredCommands[keyCode] = mapped
    }

    func suppressDeferredCommandTaps() {
        suppressedCommandTaps.formUnion(deferredCommands.keys)
    }

    func forwardDeferredCommands() {
        for (keyCode, mapped) in deferredCommands {
            sendPhysicalKey(keyCode, pressed: true, mapped: mapped)
        }
        deferredCommands.removeAll()
        suppressedCommandTaps.removeAll()
    }

    func releaseCommandKey(_ keyCode: UInt16, mapped: MappedStreamKey) {
        let suppressed = suppressedCommandTaps.remove(keyCode) != nil
        if let pending = deferredCommands.removeValue(forKey: keyCode), !suppressed {
            sendPhysicalKey(keyCode, pressed: true, mapped: pending)
        }
        sendPhysicalKey(keyCode, pressed: false, mapped: mapped)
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
        let shouldReleaseAll = acceptsInput
        if !supportsReleaseAll {
            for button in heldButtons { deliver?(.button(button, false)) }
            for code in heldKeys { deliver?(.key(code, false, 0)) }
        }
        heldButtons.removeAll()
        heldKeys.removeAll()
        physicalKeys.removeAll()
        deferredCommands.removeAll()
        suppressedCommandTaps.removeAll()
        if shouldReleaseAll { deliver?(.releaseAll) }
    }
}
