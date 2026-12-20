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

struct StreamSessionView: View {
    let session: ActiveStreamSession
    let input: StreamInputRouter
    @Binding var keyboardSettings: StreamKeyboardSettings
    let permissions: MacPermissionsManager
    let diagnostics: MacDiagnosticsManager
    let rdService: KfrRdService
    let onRemoteResolution: (Int, Int) -> Void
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
    @State private var isConfirmingQuit = false
    @State private var isConfirmingDisconnect = false
    @State private var pendingDisconnectReason = ""
    @State private var activeFileJobIds: Set<Int32> = []
    @State private var hasDragDropUpload = false
    @State private var dropHint = StreamDropHintTracker()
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
        onDisconnect: @escaping () -> Void
    ) {
        self.session = session
        self.input = input
        _keyboardSettings = keyboardSettings
        self.permissions = permissions
        self.diagnostics = diagnostics
        self.rdService = rdService
        self.onRemoteResolution = onRemoteResolution
        self.onDisconnect = onDisconnect
        _activeResolution = State(initialValue: session.settings.captureResolution)
        _activeTargetFps = State(initialValue: session.settings.targetFps)
        _activeStreamPreset = State(initialValue: session.settings.streamPreset)
    }

    private var isLocalMacLoopback: Bool {
        session.device.id == "local-this-mac"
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
                        measuredRenderFps = stats.fps
                        measuredGpuMs = stats.gpuMs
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
                            dropHint.record(coalescedDrops: stats.coalescedDrops, now: .now)
                        }
                        let cause = stats.coalescedDrops > 4 ? "frame_loss" : (stats.gpuMs > 6.5 ? "render" : "healthy")
                        diagnostics.recordPerfSample(
                            renderFps: stats.fps,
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

            if streamWindowRef.relativeMouseLocked {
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
                onTogglePrivacy: {
                    let enabled = !remotePrivacyEnabled
                    runRustDeskCommand({ try $0.setPrivacyMode($1, enabled) }) {
                        remotePrivacyEnabled = enabled
                    }
                },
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
            coalescedDrops: coalescedDrops,
            captureWidth: captureWidth,
            captureHeight: captureHeight,
            pixelFormatLabel: pixelFormatLabel,
            service: rdService,
            peerId: session.device.id.contains(":") ? nil : session.device.id,
            sessionHandle: rdReady ? rdLink?.handle : nil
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

    private func lowerBitrateForPacketLoss(to targetMbps: UInt32) {
        dropHint.markBitrateLowered(now: .now)
        let peerId = session.device.id.contains(":") ? nil : session.device.id
        runRustDeskCommand({ bridge, handle in
            _ = try bridge.setStreamBitrate(targetMbps, chroma444: false, peerId: peerId, sessionHandle: handle)
        }) {
            showCommandToast("已将码率降至 \(targetMbps) Mbps")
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
        activeStreamPreset = preset
        activeTargetFps = preset.targetFps
        dismissedLoadWarning = nil
        guard !isLocalMacLoopback else { return }
        let peerId = session.device.id.contains(":") ? nil : session.device.id
        runRustDeskCommand({ bridge, handle in
            _ = try bridge.setStreamPreset(preset, peerId: peerId, sessionHandle: handle)
        }) {
            activeStreamPreset = preset
            activeTargetFps = preset.targetFps
        }
    }

    private func sendLiveReconfigure(fps: Int? = nil, displayIndex: UInt32? = nil) {
        if isLocalMacLoopback {
            if let fps { activeTargetFps = fps }
            return
        }
        runRustDeskCommand({ bridge, handle in
            if let fps { try bridge.setFps(handle, UInt32(fps)) }
            if let displayIndex { try bridge.switchDisplay(handle, displayIndex) }
        }) {
            if let fps { activeTargetFps = fps }
            if let displayIndex { activeDisplayIndex = displayIndex }
        }
    }

    private func sendSystemKeyChord(_ chord: StreamKeyChord) {
        guard input.acceptsInput else { return }
        switch chord {
        case .sas:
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
        do {
            let connected = try await rdService.openSession(peerId: session.device.id, password: password, mode: mode, video: video)
            link = connected
            if current == attempt, !Task.isCancelled, !didNotifyDisconnect {
                rdLink = connected
                setupInput(connected, attempt: current)
                statsTask = pollStats(handle: connected.handle, attempt: current)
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
                    rdStats = stats
                    liveRouteTag = stats.routeTag
                    if stats.fps > 0 { measuredCaptureFps = stats.fps }
                } catch is CancellationError {
                    return
                } catch {
                    if current == attempt && rdReady { statusText = error.localizedDescription }
                    return
                }
            }
        }
    }

    private func applyRustDeskEvent(_ event: KfrRdEvent) async -> Bool {
        if case .authentication(let challenge) = event.payload {
            clearCaptureError()
            streamWindowRef.pointerView?.releaseRelativeMouseLock()
            rdReady = false
            isReconnecting = false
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
                input.grantInput(false)
                updateClipboardSync()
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
                rdStats = stats
                if stats.fps > 0 { measuredCaptureFps = stats.fps }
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
            if let displays = event.displays, let index = event.activeIndex {
                remoteDisplays = displays
                activeDisplayIndex = index
                if let display = displays.first(where: { $0.index == index }) {
                    onRemoteResolution(Int(display.width), Int(display.height))
                }
            }
        case .cursorVisibility:
            if let visible = event.visible { remoteCursorVisible = visible }
        case .cursor:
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
            if case .cursorShape(let cursorShape) = event.payload,
               let cursor = cursorCache.cursor(for: cursorShape) {
                remoteHardwareCursor = cursor
            }
        case .clipboard:
            if !Task.isCancelled, clipboardPollingHandle != nil, let text = event.text {
                let task = Task { await clipboardSync.applyRemoteText(text) }
                clipboardWriteTask = task
                await task.value
            }
        case .clipboardImage:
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
        guard rdReady, clipboardSyncEnabled, input.acceptsInput else { return nil }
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
        if !isLocalMacLoopback, rdReady, input.acceptsInput, let link = rdLink {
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
        onSuccess: @escaping () -> Void
    ) {
        guard rdReady, let handle = rdLink?.handle else { return }
        Task {
            do {
                try await rdService.perform { try command($0, handle) }
                if handle == rdLink?.handle { onSuccess() }
            } catch {
                diagnostics.log(level: "WARN", category: "session-command", error.localizedDescription)
                if rdReady, handle == rdLink?.handle { showCommandToast("远端操作失败，请重试。") }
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
        showQualityPanel = false
        input.detach()
        removeRemoteKeyboardMonitor()
        rdStats = nil
        liveRouteTag = nil
        remoteDisplays = []
        captureWidth = 0
        captureHeight = 0
        remoteCursorVisible = true
        remoteCursorShape = "arrow"
        remoteHardwareCursor = nil
        cursorCache.clear()
        presentedFrames = 0
        renderController.clearPendingFrame()
    }
}
