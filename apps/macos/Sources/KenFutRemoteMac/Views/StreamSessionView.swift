// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live streaming window:
// - Local Mac loopback (`local-this-mac`): ScreenCaptureKit NV12 -> CAMetalDisplayLink zero-copy loop
// - RustDesk 设备由 kfr_rd_bridge 提供 GPU 帧或 Annex-B 视频。

import AppKit
import SwiftUI

private enum StreamSheetRoute: Identifiable {
    case fileTransfer
    case terminal

    var id: Self { self }
}

struct StreamAudioMuteState {
    var remoteAudioEnabled = true
    var localAudioMuted = false

    private var isMuted: Bool { localAudioMuted || !remoteAudioEnabled }

    func muteChange(from previous: Self) -> Bool? {
        isMuted == previous.isMuted ? nil : isMuted
    }
}

struct StreamDropHintTracker: Sendable {
    static let spikeThreshold = 3
    static let sustainedSampleThreshold = 3
    static let fecLossThreshold = 0.05
    static let cooldownDuration: Duration = .seconds(12)

    private(set) var isVisible = false
    private(set) var lastDropCount = 0
    private(set) var dismissedForSession = false
    private var sustainedSamples = 0
    private var cooldownUntil: ContinuousClock.Instant?

    mutating func record(coalescedDrops: Int, now: ContinuousClock.Instant) {
        guard !dismissedForSession else { return }
        if let cooldownUntil, now < cooldownUntil { return }
        if coalescedDrops > Self.spikeThreshold {
            lastDropCount = coalescedDrops
            sustainedSamples += 1
            isVisible = true
        } else if coalescedDrops > 0 {
            lastDropCount = coalescedDrops
            sustainedSamples += 1
            if sustainedSamples >= Self.sustainedSampleThreshold {
                isVisible = true
            }
        } else {
            sustainedSamples = 0
        }
    }

    mutating func recordPacketLoss(fecRecoveryRate: Double?, now: ContinuousClock.Instant) {
        guard !dismissedForSession, let rate = fecRecoveryRate else { return }
        if let cooldownUntil, now < cooldownUntil { return }
        if rate >= Self.fecLossThreshold {
            sustainedSamples += 1
            if sustainedSamples >= Self.sustainedSampleThreshold {
                isVisible = true
            }
        }
    }

    mutating func dismiss() {
        dismissedForSession = true
        isVisible = false
    }

    mutating func markBitrateLowered(now: ContinuousClock.Instant) {
        isVisible = false
        sustainedSamples = 0
        lastDropCount = 0
        cooldownUntil = now.advanced(by: Self.cooldownDuration)
    }

    mutating func reset() {
        isVisible = false
        lastDropCount = 0
        dismissedForSession = false
        sustainedSamples = 0
        cooldownUntil = nil
    }

    static func suggestedLowerBitrateMbps(currentKbps: Double?, targetMbps: Double?) -> UInt32 {
        let currentMbps = max(targetMbps ?? 0, (currentKbps ?? 0) / 1000.0)
        if currentMbps > 100 { return 50 }
        if currentMbps > 50 { return 25 }
        return 10
    }
}

/// 5 秒无响应输入保护（对齐 CrossDesk `stream_liveness`）：同时追踪视频帧与对端控制/遥测活性，
/// 避免桌面完全静止（DXGI/SCK/Apollo 停发画面但对端心跳/质量包仍活跃）时误锁键鼠；
/// 仅当视频帧与对端活性均超过 5 秒未更新且未发生本地休眠/定时跳变（>3 秒重置计时）时暂停输入并释放全部按键。
struct StreamLivenessGuard: Sendable, Equatable {
    static let staleThreshold: Duration = .seconds(5)
    static let timerStallThreshold: Duration = .seconds(3)

    enum Transition: Equatable, Sendable {
        case unchanged
        case becameStale
        case recovered
    }

    private(set) var isStale = false
    private(set) var lastFrameAt: ContinuousClock.Instant?
    private(set) var lastPeerActivityAt: ContinuousClock.Instant?
    private var lastTickAt: ContinuousClock.Instant?
    private var hasReceivedFirstFrame = false

    private var latestActivityAt: ContinuousClock.Instant? {
        switch (lastFrameAt, lastPeerActivityAt) {
        case let (frame?, peer?): frame > peer ? frame : peer
        case let (frame?, nil): frame
        case let (nil, peer?): peer
        case (nil, nil): nil
        }
    }

    @discardableResult
    mutating func recordFrame(at now: ContinuousClock.Instant) -> Bool {
        hasReceivedFirstFrame = true
        lastFrameAt = now
        let recovered = isStale
        isStale = false
        return recovered
    }

    /// 记录对端控制或遥测活性（实时 quality/cursor/displays/clipboard 事件，或引擎上报的 `last_peer_activity_age_ms`）。
    /// 传入 `ageMs` 时反推真实发生时刻并取较大值，避免陈旧快照反复推迟 5 秒超时判定。
    @discardableResult
    mutating func recordPeerActivity(at now: ContinuousClock.Instant, ageMs: UInt64? = nil) -> Bool {
        let observedAt: ContinuousClock.Instant
        if let ageMs {
            let age = Duration.milliseconds(Int64(min(ageMs, UInt64(Int64.max))))
            guard age <= Self.staleThreshold else { return false }
            observedAt = now.advanced(by: .milliseconds(-Int64(ageMs)))
        } else {
            observedAt = now
        }
        if let existing = lastPeerActivityAt {
            if observedAt > existing { lastPeerActivityAt = observedAt }
        } else {
            lastPeerActivityAt = observedAt
        }
        let recovered = isStale
        isStale = false
        return recovered
    }

    /// 基于会话遥测快照刷新对端活性：
    /// 优先采用桥接上报的 `last_peer_activity_age_ms`；旧桥接缺失该字段时仅依据 `last_frame_age_ms`
    /// 或实时流流量（`fps > 0 || bitrateKbps > 0`），绝不依据缓存 RTT（`rttMs > 0`）伪造活跃状态。
    @discardableResult
    mutating func recordStats(
        _ stats: KfrRdSessionStats,
        fromLiveQualityEvent: Bool,
        at now: ContinuousClock.Instant
    ) -> Bool {
        if let peerAgeMs = stats.lastPeerActivityAgeMs {
            return recordPeerActivity(at: now, ageMs: peerAgeMs)
        }
        if let frameAgeMs = stats.lastFrameAgeMs {
            return recordPeerActivity(at: now, ageMs: frameAgeMs)
        }
        if fromLiveQualityEvent && (stats.fps > 0 || stats.bitrateKbps > 0) {
            return recordPeerActivity(at: now)
        }
        return false
    }

    /// 窗口取消最小化或系统从休眠唤醒时刷新计时起点，并解除因挂起导致的瞬时超时保护。
    @discardableResult
    mutating func handleWake(at now: ContinuousClock.Instant) -> Bool {
        lastFrameAt = now
        lastPeerActivityAt = now
        lastTickAt = now
        let recovered = isStale
        isStale = false
        return recovered
    }

    mutating func resetActivityTimer(at now: ContinuousClock.Instant) {
        lastFrameAt = now
        lastPeerActivityAt = now
        lastTickAt = now
    }

    mutating func reset() {
        isStale = false
        lastFrameAt = nil
        lastPeerActivityAt = nil
        lastTickAt = nil
        hasReceivedFirstFrame = false
    }

    @discardableResult
    mutating func evaluate(
        now: ContinuousClock.Instant,
        isConnected: Bool,
        isReconnecting: Bool,
        isWindowVisible: Bool
    ) -> Transition {
        guard isConnected, !isReconnecting else {
            let wasStale = isStale
            isStale = false
            lastFrameAt = nil
            lastPeerActivityAt = nil
            lastTickAt = nil
            return wasStale ? .recovered : .unchanged
        }
        guard isWindowVisible else {
            // 窗口最小化或被完全遮挡时不触发输入保护，持续刷新基准时间，恢复可见后重新计 5 秒。
            lastFrameAt = now
            lastPeerActivityAt = now
            lastTickAt = now
            return .unchanged
        }
        guard hasReceivedFirstFrame else {
            lastTickAt = now
            return .unchanged
        }
        if let prevTick = lastTickAt, prevTick.duration(to: now) > Self.timerStallThreshold {
            // 本地休眠或调度卡顿导致两次检查间隔跳变超过 3 秒：重置计时，避免误判远端失联。
            lastFrameAt = now
            lastPeerActivityAt = now
            lastTickAt = now
            if isStale {
                isStale = false
                return .recovered
            }
            return .unchanged
        }
        lastTickAt = now

        guard let anchor = latestActivityAt else {
            lastFrameAt = now
            lastPeerActivityAt = now
            return .unchanged
        }
        if anchor.duration(to: now) > Self.staleThreshold {
            if !isStale {
                isStale = true
                return .becameStale
            }
        }
        return .unchanged
    }
}

struct StreamSessionView: View {
    let session: ActiveStreamSession
    let input: StreamInputRouter
    @Binding var keyboardSettings: StreamKeyboardSettings
    let permissions: MacPermissionsManager
    let diagnostics: MacDiagnosticsManager
    let rdService: KfrRdService
    let onRemoteResolution: (Int, Int) -> Void
    let onPersistStreamPreset: ((StreamPreset) -> Void)?
    let onPersistTransportMode: ((StreamTransportMode) -> Void)?
    let onDisconnect: () -> Void

    @State private var renderController = StreamRenderController()
    @State private var captureSource: LocalScreenCaptureSource?
    @State private var rdLink: KfrRdSessionLink?
    @State private var rdReady = false
    @State private var isReconnecting = false
    @State private var authentication: KfrRdAuthenticationChallenge?
    @State private var attempt = UUID()
    @State private var nextPassword: String?
    @State private var terminalPassword: String?
    @State private var rdStats: KfrRdSessionStats?
    @State private var activeResolution: CaptureResolutionPreset
    @State private var activeTargetFps: Int
    @State private var activeStreamPreset: StreamPreset
    @State private var dismissedLoadWarning: String?
    @State private var filterMode: CaptureFilterMode = .sckWindowFilter
    @State private var showQualityPanel = false

    @State private var measuredRenderFps: Double = 0
    @State private var measuredCaptureFps: Double = 0
    @State private var displayRefreshHz: Double = 0
    @State private var measuredGpuMs: Double = 0
    @State private var measuredRenderMs: Double = 0
    @State private var coalescedDrops: Int = 0
    @State private var pixelFormatLabel: String = "NV12"
    @State private var captureWidth: Int = 0
    @State private var captureHeight: Int = 0
    @State private var presentedFrames: Int = 0
    @State private var captureError: String?
    @State private var commandToast: String?
    @State private var commandToastTask: Task<Void, Never>?
    @State private var lastInputErrorAt: ContinuousClock.Instant?
    @State private var captureErrorCode: String?
    @State private var captureErrorDetail: String?
    @State private var captureDiagnosticReport: String?
    @State private var captureVerboseMode: Bool = false
    @State private var statusText: String = "正在初始化画面管线…"
    @State private var showNoFrameTimeoutHint = false
    @State private var isStartingCapture = false
    @State private var localKeyMonitor: Any?
    @State private var streamWindowRef = StreamWindowRef()
    @State private var isFullScreen = false
    @State private var isStreamWindowVisible = true
    @State private var isConfirmingQuit = false
    @State private var isConfirmingDisconnect = false
    @State private var pendingDisconnectReason = ""
    @State private var activeFileJobIds: Set<Int32> = []
    @State private var hasDragDropUpload = false
    @State private var dropHint = StreamDropHintTracker()
    @State private var livenessGuard = StreamLivenessGuard()
    @State private var lastObservedSubmittedFrameAt: ContinuousClock.Instant?
    @State private var presetMutationToken: UInt64 = 0
    @State private var fpsMutationToken: UInt64 = 0
    @State private var displayMutationToken: UInt64 = 0
    @State private var privacyMutationToken: UInt64 = 0
    @State private var didNotifyDisconnect = false
    @State private var liveRouteTag: String?
    @State private var clipboardSync = MacClipboardSyncController()
    @State private var clipboardSyncEnabled: Bool = true
    @State private var clipboardPollTask: Task<Void, Never>?
    @State private var clipboardWriteTask: Task<Void, Never>?
    @State private var gamepadForwarder = MacGamepadForwarder()
    @State private var audioMute = StreamAudioMuteState()
    @State private var updatingAudioMute = false
    @State private var syncRemoteCursorShape: Bool = true
    @State private var remoteCursorShape: String = "arrow"
    @State private var remoteCursorVisible = true
    @State private var remoteHardwareCursor: NSCursor?
    @State private var cursorCache = MacHardwareCursorCache()
    @State private var remoteDisplays: [RemoteDisplayDescriptor] = []
    @State private var activeDisplayIndex: UInt32 = 0
    @State private var remotePrivacyEnabled: Bool = false
    @State private var activeSheet: StreamSheetRoute?

    init(
        session: ActiveStreamSession,
        input: StreamInputRouter,
        keyboardSettings: Binding<StreamKeyboardSettings>,
        permissions: MacPermissionsManager,
        diagnostics: MacDiagnosticsManager,
        rdService: KfrRdService,
        onRemoteResolution: @escaping (Int, Int) -> Void,
        onPersistStreamPreset: ((StreamPreset) -> Void)? = nil,
        onPersistTransportMode: ((StreamTransportMode) -> Void)? = nil,
        onDisconnect: @escaping () -> Void
    ) {
        self.session = session
        self.input = input
        _keyboardSettings = keyboardSettings
        self.permissions = permissions
        self.diagnostics = diagnostics
        self.rdService = rdService
        self.onRemoteResolution = onRemoteResolution
        self.onPersistStreamPreset = onPersistStreamPreset
        self.onPersistTransportMode = onPersistTransportMode
        self.onDisconnect = onDisconnect
        _activeResolution = State(initialValue: session.settings.captureResolution)
        _activeTargetFps = State(initialValue: session.settings.targetFps)
        _activeStreamPreset = State(initialValue: session.settings.streamPreset)
    }

    private var isLocalMacLoopback: Bool {
        session.device.id == "local-this-mac"
    }

    private var sessionCapabilities: KfrRdSessionCapabilities {
        rdStats?.capabilities ?? .rustdeskDefault
    }

    private var activeRemoteDisplay: RemoteDisplayDescriptor? {
        remoteDisplays.first(where: { $0.index == activeDisplayIndex }) ?? remoteDisplays.first
    }

    private var localPhysicalRefreshHz: Int {
        if displayRefreshHz > 0 { return Int(displayRefreshHz.rounded()) }
        return streamWindowRef.window?.screen?.maximumFramesPerSecond
            ?? NSScreen.main?.maximumFramesPerSecond
            ?? 60
    }

    private var activeHighLoadWarning: String? {
        guard !isLocalMacLoopback, rdReady else { return nil }
        return StreamPreset.highLoadWarning(
            preset: activeStreamPreset,
            activeDisplay: activeRemoteDisplay,
            localPhysicalHz: localPhysicalRefreshHz
        )
    }

    var body: some View {
        VStack(spacing: 0) {
            if !isFullScreen { streamControls }
            remoteCanvas
        }
        .ignoresSafeArea(.container, edges: isFullScreen ? .all : .top)
        .background {
            WindowChromeConfigurator { window in
                streamWindowRef.window = window
                Task { @MainActor in
                    guard streamWindowRef.window === window else { return }
                    isFullScreen = window.styleMask.contains(.fullScreen)
                }
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didEnterFullScreenNotification)) { notification in
            if notification.object as? NSWindow === streamWindowRef.window {
                showQualityPanel = false
                isFullScreen = true
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didExitFullScreenNotification)) { notification in
            if notification.object as? NSWindow === streamWindowRef.window {
                showQualityPanel = false
                isFullScreen = false
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.willCloseNotification)) { notification in
            if notification.object as? NSWindow === streamWindowRef.window { triggerDisconnect() }
        }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didWakeNotification)) { _ in
            handleSystemWake()
        }
        .alert("结束远控会话？", isPresented: $isConfirmingQuit) {
            Button("仅断开当前会话", action: triggerDisconnect)
            Button("退出 KenFutRemote", role: .destructive) { NSApp.terminate(nil) }
            Button("取消", role: .cancel) {}
        }
        .alert("断开与 \(session.device.displayName) 的连接？", isPresented: $isConfirmingDisconnect) {
            Button("取消", role: .cancel) {}
            Button("断开", role: .destructive, action: triggerDisconnect)
        } message: {
            Text(pendingDisconnectReason)
        }
        .sheet(item: $activeSheet) { sheet in
            if let handle = rdLink?.handle, rdReady {
                switch sheet {
                case .fileTransfer:
                    FileTransferSplitView(service: rdService, handle: handle, peerName: session.device.displayName)
                case .terminal:
                    TerminalSessionView(service: rdService, peerId: session.device.id,
                        peerName: session.device.displayName, cachedPassword: terminalPassword,
                        onAuthenticated: { terminalPassword = $0 })
                }
            }
        }
        .sheet(item: $authentication) { challenge in
            SessionAuthenticationSheet(challenge: challenge, submit: { code, trusted in
                try await authenticate(challenge, code: code, trusted: trusted)
            }, cancel: triggerDisconnect)
            .id(challenge.id)
        }
        .task(id: attempt) {
            if isLocalMacLoopback {
                await startLocalLoopbackIfApplicable(bypassPreflight: false)
            } else if let target = session.rdTarget {
                let password = nextPassword ?? target.password
                nextPassword = nil
                await startRustDesk(mode: target.mode, password: password, attempt: attempt)
            }
        }
        .onChange(of: activeResolution) { _, newPreset in
            Task { await captureSource?.update(targetFps: activeTargetFps, resolutionPreset: newPreset) }
        }
        .onChange(of: activeTargetFps) { _, newFps in
            Task { await captureSource?.update(targetFps: newFps, resolutionPreset: activeResolution) }
        }
        .onChange(of: filterMode) { _, newMode in
            Task { await captureSource?.updateFilterMode(newMode) }
        }
        .onDisappear { triggerDisconnect() }
    }

    private var remoteCanvas: some View {
        ZStack(alignment: .top) {
            MetalStreamView(
                configuration: MetalRenderConfiguration(
                    targetFps: activeTargetFps,
                    excludeWindowFromCapture: false
                ),
                controller: renderController,
                onStatsUpdate: { stats in
                    Task { @MainActor in
                        measuredRenderFps = stats.renderedFps
                        measuredGpuMs = stats.gpuMs
                        measuredRenderMs = stats.renderMs
                        coalescedDrops = stats.coalescedDrops
                        pixelFormatLabel = stats.pixelFormatLabel
                        if stats.width != captureWidth || stats.height != captureHeight {
                            captureWidth = stats.width
                            captureHeight = stats.height
                            if !isLocalMacLoopback, remoteDisplays.isEmpty {
                                onRemoteResolution(stats.width, stats.height)
                            }
                        }
                        presentedFrames = stats.totalPresentedFrames
                        showNoFrameTimeoutHint = false
                        if !isLocalMacLoopback && rdReady {
                            recordLivenessFrame(at: .now)
                            dropHint.record(coalescedDrops: stats.coalescedDrops, now: .now)
                        }
                        let cause = stats.coalescedDrops > 4 ? "frame_loss" : (stats.gpuMs > 6.5 ? "render" : "healthy")
                        diagnostics.recordPerfSample(
                            renderFps: stats.renderedFps,
                            captureFps: measuredCaptureFps,
                            gpuMs: stats.gpuMs,
                            encodeMs: stats.encodeMs,
                            width: stats.width,
                            height: stats.height,
                            pixelFormat: stats.pixelFormatLabel,
                            jankCause: cause
                        )
                    }
                },
                onError: { err in
                    Task { @MainActor in
                        captureError = err
                        diagnostics.log(level: "ERROR", category: "metal", err)
                    }
                },
                onWindowVisibilityChanged: { visible in
                    handleWindowVisibilityChanged(visible)
                }
            )

            if !isLocalMacLoopback {
                RemotePointerInputCaptureView(
                    videoWidth: captureWidth,
                    videoHeight: captureHeight,
                    cursorShape: input.acceptsInput && syncRemoteCursorShape ? remoteCursorShape : "arrow",
                    hardwareCursor: input.acceptsInput && syncRemoteCursorShape ? remoteHardwareCursor : nil,
                    remoteCursorVisible: remoteCursorVisible,
                    naturalScroll: keyboardSettings.naturalScroll,
                    acceptsInput: input.acceptsInput,
                    input: input,
                    windowRef: streamWindowRef
                )
            }

            if let captureError, authentication == nil, !isReconnecting {
                StreamDiagnosticOverlay(
                    isLocalMacLoopback: isLocalMacLoopback,
                    title: isLocalMacLoopback ? "本地画面采集或渲染失败" : "远端媒体连接异常",
                    message: captureError,
                    errorCode: captureErrorCode,
                    errorDetail: captureErrorDetail,
                    diagnosticReport: captureDiagnosticReport,
                    verboseMode: captureVerboseMode,
                    icon: KfrIcon.warning.rawValue,
                    accent: CcPalette.warning,
                    onRequestPermission: { permissions.requestOrOpenSettings(for: .screenCapture) },
                    onRetry: {
                        permissions.refreshAllNoPrompt()
                        clearCaptureError()
                        Task { await retryStreamingSession() }
                    }
                )
            } else if isLocalMacLoopback && !permissions.isScreenCaptureGranted && presentedFrames == 0 {
                StreamDiagnosticOverlay(
                    isLocalMacLoopback: true,
                    title: "需要系统录屏权限以显示画面",
                    message: "当前系统预检显示未开启「录屏与系统录音」权限。若您已在系统设置勾选，请确认已移除旧签名条目、完全退出重开应用，或点击「重试连接」。",
                    icon: KfrIcon.secure.rawValue,
                    accent: CcPalette.warning,
                    onRequestPermission: { permissions.requestOrOpenSettings(for: .screenCapture) },
                    onRetry: {
                        permissions.refreshAllNoPrompt()
                        captureError = nil
                        Task { await retryStreamingSession() }
                    }
                )
            } else if presentedFrames == 0 || isReconnecting {
                StreamWaitingOverlay(
                    isLocalMacLoopback: isLocalMacLoopback,
                    deviceName: session.device.displayName,
                    statusText: statusText,
                    showNoFrameTimeoutHint: showNoFrameTimeoutHint,
                    submittedFrameCount: renderController.submittedFrameCount,
                    presentedFrames: presentedFrames,
                    onRetry: { Task { await retryStreamingSession() } }
                )
            }

            if isFullScreen { streamControls }

            if livenessGuard.isStale && !isLocalMacLoopback && rdReady && !isReconnecting {
                staleFrameBanner
                    .padding(.top, isFullScreen ? 56 : 8)
                    .transition(.opacity)
            } else if streamWindowRef.relativeMouseLocked {
                Text("相对鼠标已锁定 · 按 Option+Esc 释放")
                    .font(CcType.footnoteMedium)
                    .foregroundStyle(.white)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 5)
                    .background(.black.opacity(0.72), in: Capsule())
                    .padding(.top, isFullScreen ? 56 : 8)
                    .allowsHitTesting(false)
            } else if dropHint.isVisible && !isLocalMacLoopback && rdReady {
                packetLossHintBanner
                    .padding(.top, isFullScreen ? 56 : 8)
                    .padding(.horizontal, CcSpace.s4)
                    .transition(.opacity)
            } else if let warning = activeHighLoadWarning, warning != dismissedLoadWarning {
                highLoadWarningBanner(warning)
                    .padding(.top, isFullScreen ? 56 : 8)
                    .padding(.horizontal, CcSpace.s4)
                    .transition(.opacity)
            }
        }
        .modifier(StreamDragDropOverlay(
            service: rdService,
            handle: fileTransferHandle,
            canUpload: input.acceptsInput,
            onActiveUploadChanged: { hasDragDropUpload = $0 }
        ))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .overlay(alignment: .bottomTrailing) {
            if let commandToast {
                HStack(spacing: CcSpace.s2) {
                    Text(commandToast)
                        .font(CcType.footnote)
                        .lineLimit(3)
                    Button(action: dismissCommandToast) {
                        Image(systemName: "xmark")
                            .frame(width: 24, height: 24)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("关闭提示")
                }
                .padding(8)
                .frame(maxWidth: 320)
                .background(.regularMaterial, in: .rect(cornerRadius: 10))
                .padding(12)
            }
        }
    }

    private var streamControls: some View {
        StreamFloatingCapsuleBar(
                isFullScreen: isFullScreen,
                deviceName: session.device.displayName,
                devicePlatform: session.device.platform,
                isLocalMacLoopback: isLocalMacLoopback,
                routeLabel: qualityRouteLabel,
                measuredRenderFps: measuredRenderFps,
                presentedFrames: presentedFrames,
                rustDeskRttMs: rdStats?.rttMs,
                rustDeskBitrateKbps: rdStats?.bitrateKbps,
                rustDeskReady: isLocalMacLoopback || rdReady,
                capabilities: sessionCapabilities,
                canSendRustDeskFiles: fileTransferHandle != nil && input.acceptsInput,
                canOpenTerminal: rdReady && rdLink?.supportsTerminal == true && input.acceptsInput,
                remoteDisplays: remoteDisplays,
                activeDisplayIndex: activeDisplayIndex,
                activeResolution: $activeResolution,
                activeTargetFps: $activeTargetFps,
                activeStreamPreset: $activeStreamPreset,
                filterMode: $filterMode,
                showQualityPanel: Binding(get: { showQualityPanel }, set: { isOpen in
                    if isOpen { streamWindowRef.pointerView?.releaseHeldInput() }
                    showQualityPanel = isOpen
                }),
                qualityPanel: qualityPanel,
                remotePrivacyEnabled: $remotePrivacyEnabled,
                audioMute: audioMute,
                canUpdateAudioMute: rdReady && !updatingAudioMute,
                clipboardSyncEnabled: clipboardSyncEnabled,
                relativeMouseLocked: streamWindowRef.relativeMouseLocked,
                canLockRelativeMouse: canLockRelativeMouse,
                input: input,
                keyboardSettings: $keyboardSettings,
                syncRemoteCursorShape: $syncRemoteCursorShape,
                onSelectDisplay: { idx in sendLiveReconfigure(displayIndex: idx) },
                onSelectPreset: { fps in sendLiveReconfigure(fps: fps) },
                onSelectStreamPreset: { preset in applyStreamPreset(preset) },
                onTogglePrivacy: { togglePrivacyMode() },
                onToggleRemoteAudio: { toggleAudioMute(\.remoteAudioEnabled) },
                onToggleLocalMute: { toggleAudioMute(\.localAudioMuted) },
                onToggleClipboardSync: {
                    clipboardSyncEnabled.toggle()
                    updateClipboardSync()
                },
                onToggleRelativeMouseLock: toggleRelativeMouseLock,
                onToggleViewOnly: {
                    streamWindowRef.pointerView?.releaseRelativeMouseLock()
                    input.setViewOnly(!input.isViewOnly)
                    updateClipboardSync()
                },
                onSendKeyChord: { chord in sendSystemKeyChord(chord) },
                onOpenFileTransfer: { activeSheet = .fileTransfer },
                onOpenTerminal: { activeSheet = .terminal },
                onToggleFullscreen: { streamWindowRef.window?.toggleFullScreen(nil) },
                onDisconnect: { requestDisconnect() }
        )
    }

    private var canLockRelativeMouse: Bool {
        rdReady && input.acceptsInput && captureWidth > 0 && captureHeight > 0 &&
            !showQualityPanel && rdLink?.bridge.supportsBinaryInput == true
    }

    private func toggleRelativeMouseLock() {
        guard let pointer = streamWindowRef.pointerView else { return }
        if streamWindowRef.relativeMouseLocked {
            pointer.releaseHeldInput()
        } else if canLockRelativeMouse, !pointer.lockRelativeMouse() {
            showCommandToast("无法锁定鼠标，请激活远控窗口后重试。")
        }
    }

    private func toggleAudioMute(_ toggle: WritableKeyPath<StreamAudioMuteState, Bool>) {
        guard rdReady, let handle = rdLink?.handle, !updatingAudioMute else { return }
        var next = audioMute
        next[keyPath: toggle].toggle()
        guard let muted = next.muteChange(from: audioMute) else {
            audioMute = next
            return
        }
        updatingAudioMute = true
        Task {
            defer {
                if rdLink?.handle == handle { updatingAudioMute = false }
            }
            do {
                try await rdService.perform { try $0.setAudioMute(handle, muted) }
                if rdLink?.handle == handle { audioMute = next }
            } catch {
                guard rdLink?.handle == handle else { return }
                diagnostics.log(level: "WARN", category: "session-command", error.localizedDescription)
                showCommandToast("无法调整声音，请重试。")
            }
        }
    }

    private var qualityPanel: StreamConnectionQualityPanel {
        StreamConnectionQualityPanel(
            isLocalMacLoopback: isLocalMacLoopback,
            routeLabel: qualityRouteLabel,
            rdStats: rdStats,
            measuredRenderFps: measuredRenderFps,
            measuredCaptureFps: measuredCaptureFps,
            displayRefreshHz: displayRefreshHz,
            measuredGpuMs: measuredGpuMs,
            measuredRenderMs: measuredRenderMs,
            coalescedDrops: coalescedDrops,
            captureWidth: captureWidth,
            captureHeight: captureHeight,
            pixelFormatLabel: pixelFormatLabel,
            service: rdService,
            peerId: session.device.id.contains(":") ? nil : session.device.id,
            sessionHandle: rdReady ? rdLink?.handle : nil,
            onPersistTransportMode: onPersistTransportMode
        )
    }

    nonisolated static func disconnectConfirmationReason(hasActiveFileTransfers: Bool, hasOpenTerminal: Bool) -> String? {
        switch (hasActiveFileTransfers, hasOpenTerminal) {
        case (true, true): "正在进行的文件传输和已打开的远程终端都会中止。"
        case (true, false): "正在进行的文件传输会中止。"
        case (false, true): "已打开的远程终端会话将会关闭。"
        case (false, false): nil
        }
    }

    private func requestDisconnect() {
        if let reason = Self.disconnectConfirmationReason(
            hasActiveFileTransfers: !activeFileJobIds.isEmpty || hasDragDropUpload,
            hasOpenTerminal: activeSheet == .terminal
        ) {
            pendingDisconnectReason = reason
            isConfirmingDisconnect = true
        } else {
            triggerDisconnect()
        }
    }

    private func triggerDisconnect() {
        guard !didNotifyDisconnect else { return }
        didNotifyDisconnect = true
        let handle = rdLink?.handle
        pauseRemoteSession()
        if let handle {
            let service = rdService
            service.sessionTeardownQueue.async { service.closeSessionSync(handle) }
        }
        if let source = captureSource {
            captureSource = nil
            Task { await source.stop() }
        }
        renderController.clearPendingFrame()
        onDisconnect()
    }

    private var suggestedLowerBitrateMbps: UInt32 {
        StreamDropHintTracker.suggestedLowerBitrateMbps(
            currentKbps: rdStats?.bitrateKbps,
            targetMbps: rdStats?.targetBitrateMbps
        )
    }

    private var packetLossHintBanner: some View {
        let targetMbps = suggestedLowerBitrateMbps
        let message = dropHint.lastDropCount > 0
            ? "网络波动 · 丢帧 \(dropHint.lastDropCount)，建议将码率降至 \(targetMbps) Mbps"
            : "网络波动，建议将码率降至 \(targetMbps) Mbps"
        return HStack(spacing: CcSpace.s2) {
            Image(systemName: KfrIcon.warning.rawValue)
                .font(.system(size: 13))
                .foregroundStyle(CcPalette.warning)
            Text(message)
                .font(CcType.footnote)
                .foregroundStyle(CcPalette.overlayText)
                .lineLimit(1)
            Button("降低码率") {
                lowerBitrateForPacketLoss(to: targetMbps)
            }
            .buttonStyle(.plain)
            .font(CcType.footnoteMedium)
            .foregroundStyle(.white)
            .padding(.horizontal, 10)
            .frame(height: 22)
            .background(CcPalette.accent, in: Capsule())
            Button("忽略") {
                dropHint.dismiss()
            }
            .buttonStyle(.plain)
            .font(CcType.footnote)
            .foregroundStyle(CcPalette.overlayMuted)
            .padding(.horizontal, 6)
            .frame(height: 22)
        }
        .padding(.horizontal, CcSpace.s3)
        .padding(.vertical, 6)
        .modifier(CcGlassSurface(
            shape: Capsule(),
            tint: CcPalette.overlayBg,
            dark: true
        ))
    }

    private var staleFrameBanner: some View {
        HStack(spacing: CcSpace.s2) {
            ProgressView()
                .controlSize(.mini)
                .tint(CcPalette.overlayText)
            Text("等待远端画面响应…")
                .font(CcType.footnoteMedium)
                .foregroundStyle(CcPalette.overlayText)
                .lineLimit(1)
        }
        .padding(.horizontal, CcSpace.s3)
        .padding(.vertical, 6)
        .modifier(CcGlassSurface(
            shape: Capsule(),
            tint: CcPalette.overlayBg,
            dark: true
        ))
        .allowsHitTesting(false)
    }

    private func lowerBitrateForPacketLoss(to targetMbps: UInt32) {
        dropHint.markBitrateLowered(now: .now)
        let peerId = session.device.id.contains(":") ? nil : session.device.id
        let liveBitrate = sessionCapabilities.liveBitrateSwitch
        runRustDeskCommand({ bridge, handle in
            _ = try bridge.setStreamBitrate(
                targetMbps,
                chroma444: false,
                peerId: peerId,
                sessionHandle: liveBitrate ? handle : nil
            )
        }) {
            if liveBitrate {
                showCommandToast("已将码率降至 \(targetMbps) Mbps")
            } else {
                showCommandToast("已保存码率偏好（\(targetMbps) Mbps），重连后生效")
            }
        }
    }

    private func highLoadWarningBanner(_ message: String) -> some View {
        HStack(spacing: CcSpace.s2) {
            Image(systemName: KfrIcon.warning.rawValue)
                .font(.system(size: 13))
                .foregroundStyle(CcPalette.warning)
            Text(message)
                .font(CcType.footnote)
                .foregroundStyle(CcPalette.overlayText)
                .lineLimit(2)
            Button {
                dismissedLoadWarning = message
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(CcPalette.overlayMuted)
                    .frame(width: 20, height: 20)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("关闭提示")
        }
        .padding(.horizontal, CcSpace.s3)
        .padding(.vertical, 7)
        .modifier(CcGlassSurface(
            shape: Capsule(),
            tint: CcPalette.overlayBg,
            dark: true
        ))
    }

    private func applyStreamPreset(_ preset: StreamPreset) {
        let previousPreset = activeStreamPreset
        let previousFps = activeTargetFps
        presetMutationToken &+= 1
        let token = presetMutationToken
        activeStreamPreset = preset
        activeTargetFps = preset.targetFps
        dismissedLoadWarning = nil
        guard !isLocalMacLoopback else { return }
        let peerId = session.device.id.contains(":") ? nil : session.device.id
        let liveSwitch = sessionCapabilities.liveFpsSwitch
        runRustDeskCommand(
            { bridge, handle in
                _ = try bridge.setStreamPreset(
                    preset,
                    peerId: peerId,
                    sessionHandle: liveSwitch ? handle : nil
                )
            },
            onSuccess: {
                onPersistStreamPreset?(preset)
                if !liveSwitch {
                    showCommandToast("已保存「\(preset.shortLabel)」，重连后生效")
                }
            },
            onFailure: { _ in
                if presetMutationToken == token {
                    activeStreamPreset = previousPreset
                    activeTargetFps = previousFps
                }
            }
        )
    }

    private func sendLiveReconfigure(fps: Int? = nil, displayIndex: UInt32? = nil) {
        if isLocalMacLoopback {
            if let fps { activeTargetFps = fps }
            return
        }
        if let fps {
            let previousFps = activeTargetFps
            let previousPreset = activeStreamPreset
            fpsMutationToken &+= 1
            let token = fpsMutationToken
            activeTargetFps = fps
            let liveSwitch = sessionCapabilities.liveFpsSwitch
            if liveSwitch {
                runRustDeskCommand(
                    { bridge, handle in
                        try bridge.setFps(handle, UInt32(fps))
                    },
                    onSuccess: {
                        activeTargetFps = fps
                    },
                    onFailure: { _ in
                        if fpsMutationToken == token {
                            activeTargetFps = previousFps
                        }
                    }
                )
            } else {
                let targetPreset = StreamPreset.from(targetFps: fps)
                activeStreamPreset = targetPreset
                let peerId = session.device.id.contains(":") ? nil : session.device.id
                runRustDeskCommand(
                    { bridge, _ in
                        _ = try bridge.setStreamPreset(targetPreset, peerId: peerId, sessionHandle: nil)
                    },
                    onSuccess: {
                        onPersistStreamPreset?(targetPreset)
                        showCommandToast("已保存帧率偏好（\(fps) FPS），重连后生效")
                    },
                    onFailure: { _ in
                        if fpsMutationToken == token {
                            activeTargetFps = previousFps
                            activeStreamPreset = previousPreset
                        }
                    }
                )
            }
        }
        if let displayIndex {
            guard sessionCapabilities.liveDisplaySwitch else {
                showCommandToast("当前串流引擎不支持实时切换显示器。")
                return
            }
            let previousDisplay = activeDisplayIndex
            displayMutationToken &+= 1
            let token = displayMutationToken
            activeDisplayIndex = displayIndex
            runRustDeskCommand(
                { bridge, handle in
                    try bridge.switchDisplay(handle, displayIndex)
                },
                onSuccess: {
                    activeDisplayIndex = displayIndex
                },
                onFailure: { _ in
                    if displayMutationToken == token {
                        activeDisplayIndex = previousDisplay
                    }
                }
            )
        }
    }

    private func togglePrivacyMode() {
        guard sessionCapabilities.livePrivacyMode else {
            showCommandToast("当前串流引擎不支持实时切换远端隐私屏。")
            return
        }
        let previous = remotePrivacyEnabled
        let next = !previous
        privacyMutationToken &+= 1
        let token = privacyMutationToken
        remotePrivacyEnabled = next
        runRustDeskCommand(
            { try $0.setPrivacyMode($1, next) },
            onSuccess: {
                remotePrivacyEnabled = next
            },
            onFailure: { _ in
                if privacyMutationToken == token {
                    remotePrivacyEnabled = previous
                }
            }
        )
    }

    private func sendSystemKeyChord(_ chord: StreamKeyChord) {
        guard input.acceptsInput else { return }
        switch chord {
        case .sas:
            guard sessionCapabilities.sas else {
                showCommandToast("当前串流引擎不支持发送 Ctrl+Alt+Del。")
                return
            }
            input.send(.sas)
        case .winOrCmd:
            input.send(.key(MacKeycodeMapper.set1LeftWin, true, 0x08))
            input.send(.key(MacKeycodeMapper.set1LeftWin, false, 0))
        case .altTab:
            input.send(.key(MacKeycodeMapper.set1LeftAlt, true, 0x04))
            input.send(.key(0x000F, true, 0x04))
            input.send(.key(0x000F, false, 0x04))
            input.send(.key(MacKeycodeMapper.set1LeftAlt, false, 0))
        case .lockScreen:
            if session.device.platform == .macos {
                input.send(.key(MacKeycodeMapper.set1LeftCtrl, true, 0x02))
                input.send(.key(MacKeycodeMapper.set1LeftWin, true, 0x0A))
                input.send(.key(0x0010, true, 0x0A))
                input.send(.key(0x0010, false, 0x0A))
                input.send(.key(MacKeycodeMapper.set1LeftWin, false, 0x02))
                input.send(.key(MacKeycodeMapper.set1LeftCtrl, false, 0))
            } else {
                input.send(.key(MacKeycodeMapper.set1LeftWin, true, 0x08))
                input.send(.key(0x0026, true, 0x08))
                input.send(.key(0x0026, false, 0x08))
                input.send(.key(MacKeycodeMapper.set1LeftWin, false, 0))
            }
        }
    }

    private func retryStreamingSession() async {
        clearCaptureError()
        if isLocalMacLoopback {
            if let source = captureSource {
                captureSource = nil
                await source.stop()
            }
            await startLocalLoopbackIfApplicable(bypassPreflight: true)
        } else {
            pauseRemoteSession()
            attempt = UUID()
        }
    }

    private func startRustDesk(mode: KfrRdSessionMode, password: String, attempt current: UUID) async {
        guard !didNotifyDisconnect, !Task.isCancelled else { return }
        statusText = "正在连接远端设备…"
        let video = KfrRdMacVideo(renderer: renderController) { error in
            Task { @MainActor in
                if attempt == current, rdReady { captureError = error }
            }
        }
        var link: KfrRdSessionLink?
        var statsTask: Task<Void, Never>?
        var livenessTask: Task<Void, Never>?
        do {
            let connected = try await rdService.openSession(peerId: session.device.id, password: password, mode: mode, video: video)
            link = connected
            if current == attempt, !Task.isCancelled, !didNotifyDisconnect {
                rdLink = connected
                setupInput(connected, attempt: current)
                statsTask = pollStats(handle: connected.handle, attempt: current)
                livenessTask = monitorFrameLiveness(attempt: current)
                for await event in connected.events where event.sessionHandle == connected.handle {
                    guard attempt == current, !didNotifyDisconnect, !Task.isCancelled else { break }
                    if event.type == .sessionState, event.state == "connected", terminalPassword == nil {
                        terminalPassword = password
                    }
                    if !(await applyRustDeskEvent(event)) { break }
                }
                if attempt == current, !Task.isCancelled, !didNotifyDisconnect, captureError == nil {
                    captureError = "远端会话已断开，请检查对方设备状态后重试。"
                }
            }
        } catch {
            if current == attempt, !Task.isCancelled, !didNotifyDisconnect {
                captureError = error.localizedDescription
            }
        }
        statsTask?.cancel()
        livenessTask?.cancel()
        if current == attempt { pauseRemoteSession() }
        if let link { await rdService.closeSession(link.handle) }
    }

    private func setupInput(_ link: KfrRdSessionLink, attempt current: UUID) {
        let reportError: @MainActor @Sendable (String) -> Void = { message in
            let now = ContinuousClock.now
            if current == attempt, rdReady,
               lastInputErrorAt.map({ $0.duration(to: now) >= .seconds(3) }) ?? true {
                lastInputErrorAt = now
                diagnostics.log(level: "WARN", category: "input", message)
                showCommandToast("远端未收到此输入，请重试。")
            }
        }
        func dispatch(_ transmissions: [StreamInputBatchCoalescer.Transmission]) {
            guard !transmissions.isEmpty else { return }
            link.inputQueue.async {
                for transmission in transmissions {
                    do {
                        try transmission.send(on: link.bridge, handle: link.handle)
                    } catch {
                        let message = error.localizedDescription
                        Task { await reportError(message) }
                    }
                }
            }
        }

        var batch = StreamInputBatchCoalescer()
        var flushTask: Task<Void, Never>?
        input.attach(supportsReleaseAll: link.bridge.supportsBinaryInput) { event in
            dispatch(batch.append(event))
            if batch.hasPendingMove {
                guard flushTask == nil else { return }
                flushTask = Task { @MainActor in
                    try? await Task.sleep(for: StreamInputBatchCoalescer.motionInterval)
                    guard !Task.isCancelled else { return }
                    flushTask = nil
                    dispatch(batch.flush())
                }
            } else {
                flushTask?.cancel()
                flushTask = nil
            }
        }
        localKeyMonitor = monitorStreamKeyboard(
            windowRef: streamWindowRef, input: input, target: session.device.platform,
            settings: { keyboardSettings },
            isQualityPanelOpen: { showQualityPanel },
            supportsRelativeMouseLock: link.bridge.supportsBinaryInput,
            onToggleRelativeMouseLock: toggleRelativeMouseLock,
            onQuit: { isConfirmingQuit = true }
        )
    }

    private func pollStats(handle: UInt64, attempt current: UUID) -> Task<Void, Never> {
        Task {
            while !Task.isCancelled {
                do {
                    try await Task.sleep(for: .seconds(1))
                    guard current == attempt, rdReady else { continue }
                    let stats = try await rdService.perform { try $0.stats(handle) }
                    guard current == attempt, rdReady else { return }
                    applySessionStats(stats, fromLiveQualityEvent: false)
                } catch is CancellationError {
                    return
                } catch {
                    if current == attempt && rdReady { statusText = error.localizedDescription }
                    return
                }
            }
        }
    }

    private func monitorFrameLiveness(attempt current: UUID) -> Task<Void, Never> {
        Task { @MainActor in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(500))
                guard !Task.isCancelled, current == attempt else { return }
                if let submittedAt = renderController.lastFrameSubmittedAt,
                   lastObservedSubmittedFrameAt.map({ submittedAt > $0 }) ?? true {
                    lastObservedSubmittedFrameAt = submittedAt
                    recordLivenessFrame(at: submittedAt)
                }
                let transition = livenessGuard.evaluate(
                    now: .now,
                    isConnected: rdReady,
                    isReconnecting: isReconnecting,
                    isWindowVisible: isStreamWindowVisible
                )
                switch transition {
                case .becameStale:
                    streamWindowRef.pointerView?.releaseHeldInput()
                    input.setStaleFramePaused(true)
                    updateClipboardSync()
                    updateGamepadForwarder()
                    renderController.armNextFrameWake {
                        Task { @MainActor in
                            guard current == attempt, rdReady, !isReconnecting else { return }
                            let now = ContinuousClock.now
                            lastObservedSubmittedFrameAt = renderController.lastFrameSubmittedAt ?? now
                            recordLivenessFrame(at: now)
                        }
                    }
                case .recovered:
                    restoreInputFromStaleFrame()
                case .unchanged:
                    break
                }
            }
        }
    }

    private func applySessionStats(_ stats: KfrRdSessionStats, fromLiveQualityEvent: Bool) {
        let previousCaps = rdStats?.capabilities
        rdStats = stats
        liveRouteTag = stats.routeTag
        if let rx = stats.rxFps, rx > 0 {
            measuredCaptureFps = Double(rx)
        } else if stats.fps > 0 {
            measuredCaptureFps = stats.fps
        }
        if rdReady && !isReconnecting,
           livenessGuard.recordStats(stats, fromLiveQualityEvent: fromLiveQualityEvent, at: .now) {
            restoreInputFromStaleFrame()
        }
        if previousCaps != stats.capabilities {
            updateClipboardSync()
            updateGamepadForwarder()
        }
    }

    private func recordLivenessFrame(at timestamp: ContinuousClock.Instant) {
        if livenessGuard.recordFrame(at: timestamp) {
            restoreInputFromStaleFrame()
        }
    }

    private func recordLivenessPeerActivity(at timestamp: ContinuousClock.Instant, ageMs: UInt64? = nil) {
        if livenessGuard.recordPeerActivity(at: timestamp, ageMs: ageMs) {
            restoreInputFromStaleFrame()
        }
    }

    private func restoreInputFromStaleFrame() {
        renderController.clearNextFrameWake()
        input.setStaleFramePaused(false)
        updateClipboardSync()
        updateGamepadForwarder()
    }

    private func handleWindowVisibilityChanged(_ visible: Bool) {
        isStreamWindowVisible = visible
        guard !isLocalMacLoopback else { return }
        if visible {
            if let submittedAt = renderController.lastFrameSubmittedAt,
               lastObservedSubmittedFrameAt.map({ submittedAt > $0 }) ?? true {
                lastObservedSubmittedFrameAt = submittedAt
                recordLivenessFrame(at: submittedAt)
            }
            if livenessGuard.handleWake(at: .now) {
                restoreInputFromStaleFrame()
            }
        } else {
            livenessGuard.evaluate(
                now: .now,
                isConnected: rdReady,
                isReconnecting: isReconnecting,
                isWindowVisible: false
            )
        }
    }

    private func handleSystemWake() {
        guard !isLocalMacLoopback else { return }
        if livenessGuard.handleWake(at: .now) {
            restoreInputFromStaleFrame()
        }
    }

    private func applyRustDeskEvent(_ event: KfrRdEvent) async -> Bool {
        if case .authentication(let challenge) = event.payload {
            clearCaptureError()
            streamWindowRef.pointerView?.releaseRelativeMouseLock()
            rdReady = false
            isReconnecting = false
            livenessGuard.reset()
            renderController.clearNextFrameWake()
            input.grantInput(false)
            updateClipboardSync()
            updateGamepadForwarder()
            activeSheet = nil
            statusText = challenge.isTwoFactor ? "等待两步验证…" : "等待设备密码…"
            if authentication?.isTwoFactor != challenge.isTwoFactor || authentication?.isRetry != challenge.isRetry {
                authentication = challenge
            }
            return true
        }
        switch event.type {
        case .sessionState:
            switch event.state {
            case "connecting" where !isReconnecting: statusText = "正在连接远端设备…"
            case "reconnecting":
                clearCaptureError()
                streamWindowRef.pointerView?.releaseRelativeMouseLock()
                rdReady = false
                isReconnecting = true
                authentication = nil
                livenessGuard.reset()
                renderController.clearNextFrameWake()
                input.grantInput(false)
                updateClipboardSync()
                updateGamepadForwarder()
                activeSheet = nil
                if let attempt = event.reconnectAttempt, let maxAttempts = event.reconnectMaxAttempts {
                    statusText = "正在重新连接远端设备…（\(attempt)/\(maxAttempts)）"
                } else {
                    statusText = "正在重新连接远端设备…"
                }
            case "connected":
                authentication = nil
                isReconnecting = false
                rdReady = true
                livenessGuard.reset()
                livenessGuard.resetActivityTimer(at: .now)
                lastObservedSubmittedFrameAt = renderController.lastFrameSubmittedAt
                statusText = "已连接，正在等待远端画面…"
                input.grantInput(session.effectivePermission != .viewOnly)
                updateClipboardSync()
                updateGamepadForwarder()
                if let handle = rdLink?.handle {
                    let preset = activeStreamPreset
                    let codec = session.settings.preferredCodec
                    let peerId = session.device.id.contains(":") ? nil : session.device.id
                    Task {
                        _ = try? await rdService.perform {
                            try $0.setStreamPreset(preset, peerId: peerId, sessionHandle: handle)
                        }
                        _ = try? await rdService.perform {
                            try $0.setPreferredCodec(codec, peerId: peerId, sessionHandle: handle)
                        }
                    }
                }
            case "error" where authentication != nil:
                break
            case "closed", "disconnected", "failed", "error":
                authentication = nil
                isReconnecting = false
                let incomingMessage = event.errorMessage ?? "远端会话已断开，请检查对方设备状态后重试。"
                let incomingHasSpecificCode = event.errorCode != nil && event.errorCode != "KFR-CONN-1000"
                if captureError == nil || incomingHasSpecificCode {
                    captureError = incomingMessage
                    captureErrorCode = event.errorCode
                    captureErrorDetail = event.errorDetail
                    captureDiagnosticReport = event.diagnosticReport
                    #if DEBUG
                    captureVerboseMode = event.verboseMode ?? true
                    #else
                    captureVerboseMode = event.verboseMode ?? false
                    #endif
                }
                diagnostics.log(
                    level: "ERROR",
                    category: "session",
                    "[\(event.errorCode ?? "KFR-CONN-1000")] \(incomingMessage) | \(event.errorDetail ?? "")"
                )
                return false
            default: break
            }
        case .routeChanged:
            liveRouteTag = event.routeTag
        case .quality:
            if case .quality(let stats) = event.payload {
                applySessionStats(stats, fromLiveQualityEvent: true)
                dropHint.recordPacketLoss(fecRecoveryRate: stats.fecRecoveryRate, now: .now)
            }
        case .fsJobProgress:
            if case .fileJob(let job) = event.payload, job.id != 0 {
                if job.done || (job.error?.isEmpty == false) {
                    activeFileJobIds.remove(job.id)
                } else {
                    activeFileJobIds.insert(job.id)
                }
            }
        case .displays:
            if rdReady { recordLivenessPeerActivity(at: .now) }
            if let displays = event.displays, let index = event.activeIndex {
                remoteDisplays = displays
                activeDisplayIndex = index
                if let display = displays.first(where: { $0.index == index }) {
                    onRemoteResolution(Int(display.width), Int(display.height))
                }
            }
        case .cursorVisibility:
            if rdReady { recordLivenessPeerActivity(at: .now) }
            if let visible = event.visible { remoteCursorVisible = visible }
        case .cursor:
            if rdReady { recordLivenessPeerActivity(at: .now) }
            if let visible = event.visible { remoteCursorVisible = visible }
            if let shape = event.shape {
                if let cursorId = UInt64(shape) {
                    if let cached = cursorCache.cachedCursor(id: cursorId) {
                        remoteHardwareCursor = cached
                    }
                } else {
                    remoteHardwareCursor = nil
                    remoteCursorShape = shape
                }
            }
        case .cursorShape:
            if rdReady { recordLivenessPeerActivity(at: .now) }
            if case .cursorShape(let cursorShape) = event.payload,
               let cursor = cursorCache.cursor(for: cursorShape) {
                remoteHardwareCursor = cursor
            }
        case .clipboard:
            if rdReady { recordLivenessPeerActivity(at: .now) }
            if !Task.isCancelled, clipboardPollingHandle != nil, let text = event.text {
                let task = Task { await clipboardSync.applyRemoteText(text) }
                clipboardWriteTask = task
                await task.value
            }
        case .clipboardImage:
            if rdReady { recordLivenessPeerActivity(at: .now) }
            if !Task.isCancelled, clipboardPollingHandle != nil,
               let pngBase64 = event.pngBase64,
               let pngData = Data(base64Encoded: pngBase64),
               !pngData.isEmpty {
                let task = Task { await clipboardSync.applyRemoteImage(pngData) }
                clipboardWriteTask = task
                await task.value
            }
        default:
            break
        }
        return true
    }

    private func clearCaptureError() {
        captureError = nil
        captureErrorCode = nil
        captureErrorDetail = nil
        captureDiagnosticReport = nil
        captureVerboseMode = false
    }

    private func authenticate(_ challenge: KfrRdAuthenticationChallenge, code: String, trusted: Bool) async throws {
        guard let handle = rdLink?.handle, authentication?.id == challenge.id else { return }
        if challenge.isTwoFactor {
            try await rdService.perform { try $0.submitTwoFactor(handle, code: code, trustDevice: trusted) }
            if authentication?.id == challenge.id { authentication = nil }
        } else {
            pauseRemoteSession()
            nextPassword = code
            attempt = UUID()
        }
    }

    private var qualityRouteLabel: String {
        if isLocalMacLoopback { return "本机预览" }
        return StreamTransportMode.routeLabel(transportTier: rdStats?.transportTier,
                                              routeTag: liveRouteTag ?? rdStats?.routeTag)
    }

    private var fileTransferHandle: UInt64? {
        guard rdReady, let rdLink, rdLink.supportsFileTransfer else { return nil }
        return rdLink.handle
    }

    private var clipboardPollingHandle: UInt64? {
        guard rdReady, clipboardSyncEnabled, sessionCapabilities.clipboard, input.acceptsInput else { return nil }
        return rdLink?.handle
    }

    private func updateClipboardSync() {
        clipboardPollTask?.cancel()
        clipboardWriteTask?.cancel()
        clipboardWriteTask = nil
        clipboardPollTask = clipboardPollingHandle.map { handle in
            Task { await pollClipboard(handle: handle) }
        }
    }

    private func updateGamepadForwarder() {
        if !isLocalMacLoopback, rdReady, sessionCapabilities.gamepad, input.acceptsInput, let link = rdLink {
            gamepadForwarder.start(link: link)
        } else {
            gamepadForwarder.stop()
        }
    }

    private func pollClipboard(handle: UInt64) async {
        await clipboardSync.beginPolling()
        while !Task.isCancelled {
            do {
                try await Task.sleep(for: .milliseconds(350))
                guard clipboardPollingHandle == handle else { return }
                guard let content = await clipboardSync.pollLocalContent() else { continue }
                guard clipboardPollingHandle == handle, !Task.isCancelled else { return }
                try await rdService.perform {
                    try Task.checkCancellation()
                    switch content {
                    case .text(let text):
                        try $0.setClipboard(handle, text: text)
                    case .image(let pngData):
                        try $0.setClipboardImage(handle, pngData: pngData)
                    }
                }
            } catch is CancellationError {
                return
            } catch {
                diagnostics.log(level: "WARN", category: "clipboard", "同步本地剪贴板失败。")
            }
        }
    }

    private func runRustDeskCommand(
        _ command: @escaping @Sendable (KfrRdBridge, UInt64) throws -> Void,
        onSuccess: @escaping () -> Void,
        onFailure: ((Error) -> Void)? = nil
    ) {
        guard rdReady, let handle = rdLink?.handle else {
            onFailure?(KfrRdBridgeError.connectionFailed)
            return
        }
        Task {
            do {
                try await rdService.perform { try command($0, handle) }
                if handle == rdLink?.handle { onSuccess() }
            } catch {
                diagnostics.log(level: "WARN", category: "session-command", error.localizedDescription)
                if handle == rdLink?.handle {
                    onFailure?(error)
                    if rdReady { showCommandToast("远端操作失败，已恢复原设置。") }
                }
            }
        }
    }

    private func showCommandToast(_ message: String) {
        commandToastTask?.cancel()
        commandToast = message
        commandToastTask = Task {
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            dismissCommandToast()
        }
    }

    private func dismissCommandToast() {
        commandToastTask?.cancel()
        commandToastTask = nil
        commandToast = nil
    }

    private func removeRemoteKeyboardMonitor() {
        if let mon = localKeyMonitor {
            NSEvent.removeMonitor(mon)
            localKeyMonitor = nil
        }
    }

    // MARK: - Local Loopback Capture

    private func startLocalLoopbackIfApplicable(bypassPreflight: Bool) async {
        guard isLocalMacLoopback,
              captureSource == nil,
              !isStartingCapture
        else { return }

        permissions.refreshAllNoPrompt()
        if !bypassPreflight && !permissions.isScreenCaptureGranted {
            return
        }

        isStartingCapture = true
        showNoFrameTimeoutHint = false
        statusText = "正在启动系统硬件采集…"
        defer { isStartingCapture = false }

        let controller = renderController
        let source = LocalScreenCaptureSource(
            onFrame: { pixelBuffer in
                controller.submitPixelBuffer(pixelBuffer)
            },
            onTelemetry: { telemetry in
                Task { @MainActor in
                    measuredCaptureFps = telemetry.deliveredFps
                    displayRefreshHz = telemetry.displayRefreshHz
                }
            },
            onError: { err in
                Task { @MainActor in
                    captureError = err
                    diagnostics.log(level: "ERROR", category: "capture", err)
                }
            }
        )

        do {
            try await source.start(
                targetFps: activeTargetFps,
                resolutionPreset: activeResolution,
                filterMode: filterMode,
                bypassPreflight: bypassPreflight
            )
            captureSource = source
            clearCaptureError()
            statusText = "系统硬件采集已启动，正在等待首帧画面…"

            Task { @MainActor in
                try? await Task.sleep(for: .seconds(3))
                if presentedFrames == 0 && captureError == nil {
                    showNoFrameTimeoutHint = true
                }
            }
        } catch {
            captureError = error.localizedDescription
            diagnostics.log(level: "ERROR", category: "capture", error.localizedDescription)
        }
    }

    private func pauseRemoteSession() {
        streamWindowRef.pointerView?.releaseRelativeMouseLock()
        dismissCommandToast()
        lastInputErrorAt = nil
        rdReady = false
        updateClipboardSync()
        gamepadForwarder.stop()
        isReconnecting = false
        rdLink = nil
        updatingAudioMute = false
        terminalPassword = nil
        authentication = nil
        activeSheet = nil
        isConfirmingDisconnect = false
        activeFileJobIds.removeAll()
        hasDragDropUpload = false
        dropHint.reset()
        livenessGuard.reset()
        lastObservedSubmittedFrameAt = nil
        showQualityPanel = false
        input.detach()
        removeRemoteKeyboardMonitor()
        rdStats = nil
        liveRouteTag = nil
        remoteDisplays = []
        captureWidth = 0
        captureHeight = 0
        measuredRenderFps = 0
        measuredCaptureFps = 0
        measuredGpuMs = 0
        measuredRenderMs = 0
        coalescedDrops = 0
        remoteCursorVisible = true
        remoteCursorShape = "arrow"
        remoteHardwareCursor = nil
        cursorCache.clear()
        presentedFrames = 0
        renderController.clearPendingFrame()
    }
}
