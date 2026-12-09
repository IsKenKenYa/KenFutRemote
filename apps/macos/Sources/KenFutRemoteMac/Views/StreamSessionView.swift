// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live streaming window:
// - Local Mac loopback (`local-this-mac`): ScreenCaptureKit NV12 -> CAMetalDisplayLink zero-copy loop
// - RustDesk 设备由 kfr_rd_bridge 提供 GPU 帧或 Annex-B 视频。

import AppKit
import SwiftUI

private enum StreamSheetRoute: Identifiable {
    case fileTransfer
    case terminal
    case portForward

    var id: Self { self }
}

struct StreamSessionView: View {
    let session: ActiveStreamSession
    let input: StreamInputRouter
    @Binding var keyboardSettings: StreamKeyboardSettings
    let permissions: MacPermissionsManager
    let diagnostics: MacDiagnosticsManager
    let rustCore: RustCoreDynamicClient?
    let unifiedCore: KfrUnifiedCoreBridge?
    let rdService: KfrRdService
    let onRefreshSessionId: (() async -> String?)?
    let onDisconnect: () -> Void

    @State private var renderController = StreamRenderController()
    @State private var captureSource: LocalScreenCaptureSource?
    @State private var remoteClient: MacRemoteMediaClient?
    @State private var rdConnection: KfrRdBridge?
    @State private var rdHandle: UInt64?
    @State private var rdVideo: KfrRdMacVideo?
    @State private var rdStats: KfrRdSessionStats?
    @State private var rdEventObserver: UUID?
    @State private var rdFileProgress: Int?
    @State private var activeResolution: CaptureResolutionPreset
    @State private var activeTargetFps: Int
    @State private var filterMode: CaptureFilterMode = .sckWindowFilter
    @State private var showTelemetryOsd: Bool = false
    /// 远端宿主为本会话实际授予的权限位（握手完成后由 kfr_core_media_client_granted_permissions 回读）。
    @State private var remoteGrantedPermissions: UInt16 = 0

    @State private var measuredRenderFps: Double = 0
    @State private var measuredCaptureFps: Double = 0
    @State private var displayRefreshHz: Double = 0
    @State private var measuredGpuMs: Double = 0
    @State private var measuredEncodeMs: Double = 0
    @State private var coalescedDrops: Int = 0
    @State private var pixelFormatLabel: String = "NV12"
    @State private var captureWidth: Int = 0
    @State private var captureHeight: Int = 0
    @State private var presentedFrames: Int = 0
    @State private var idleCallbacksPerSec: Double = 0
    @State private var captureError: String?
    @State private var statusText: String = "正在初始化画面管线…"
    @State private var showNoFrameTimeoutHint = false
    @State private var isStartingCapture = false
    @State private var localKeyMonitor: Any?
    @State private var streamWindowRef = StreamWindowRef()
    @State private var didNotifyDisconnect = false
    @State private var activeLanSessionId: String?
    @State private var sidecarContext: SidecarSessionContext?
    @State private var activeRoute: ConnectionRoute
    @State private var liveTiming: MediaTimingSnapshotDTO?
    @State private var liveRouteTag: String?
    @State private var timingPollTask: Task<Void, Never>?
    @State private var remoteConnectTask: Task<Void, Never>?
    @State private var mediaAttempt: UUID?

    // P0 Control Center state (audio, clipboard, cursor shape, multi-display, quality, privacy)
    @State private var clipboardSync = MacClipboardSyncController()
    @State private var fileClipboardOffer = MacFileClipboardOfferController()
    @State private var clipboardSyncEnabled: Bool = true
    @State private var remoteAudioEnabled: Bool = true
    @State private var localAudioMuted: Bool = false
    @State private var syncRemoteCursorShape: Bool = true
    @State private var remoteCursorShape: String = "arrow"
    @State private var remoteDisplays: [RemoteDisplayDescriptor] = []
    @State private var activeDisplayIndex: UInt32 = 0
    @State private var activeBitrateKbps: UInt32
    @State private var remotePrivacyEnabled: Bool = false
    @State private var remoteVirtualDisplayEnabled: Bool = false
    @State private var activeSheet: StreamSheetRoute?
    @State private var fileTransferNotice: (isError: Bool, message: String)?

    init(
        session: ActiveStreamSession,
        input: StreamInputRouter,
        keyboardSettings: Binding<StreamKeyboardSettings>,
        permissions: MacPermissionsManager,
        diagnostics: MacDiagnosticsManager,
        rustCore: RustCoreDynamicClient? = nil,
        unifiedCore: KfrUnifiedCoreBridge? = nil,
        rdService: KfrRdService,
        onRefreshSessionId: (() async -> String?)? = nil,
        onDisconnect: @escaping () -> Void
    ) {
        self.session = session
        self.input = input
        _keyboardSettings = keyboardSettings
        self.permissions = permissions
        self.diagnostics = diagnostics
        self.rustCore = rustCore
        self.unifiedCore = unifiedCore
        self.rdService = rdService
        self.onRefreshSessionId = onRefreshSessionId
        self.onDisconnect = onDisconnect
        _activeResolution = State(initialValue: session.settings.captureResolution)
        _activeTargetFps = State(initialValue: session.settings.targetFps)
        _activeLanSessionId = State(initialValue: session.device.lanSessionId)
        _activeRoute = State(initialValue: session.negotiatedRoute)
        _activeBitrateKbps = State(initialValue: UInt32(max(4_000, session.settings.bitrateKbps)))
    }

    private var isLocalMacLoopback: Bool {
        session.device.id == "local-this-mac"
    }

    var body: some View {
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
                        measuredEncodeMs = stats.encodeMs
                        measuredGpuMs = stats.gpuMs
                        coalescedDrops = stats.coalescedDrops
                        pixelFormatLabel = stats.pixelFormatLabel
                        captureWidth = stats.width
                        captureHeight = stats.height
                        presentedFrames = stats.totalPresentedFrames
                        if rdHandle != nil, captureError == nil {
                            input.grantInput(session.effectivePermission != .viewOnly)
                        }
                        showNoFrameTimeoutHint = false
                        let cause = Self.inferLoopbackJankCause(
                            rustCore: rustCore,
                            captureFps: measuredCaptureFps,
                            renderFps: stats.fps,
                            gpuMs: stats.gpuMs,
                            encodeMs: stats.encodeMs,
                            coalescedDrops: stats.coalescedDrops
                        )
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
            .ignoresSafeArea()

            if !isLocalMacLoopback {
                RemotePointerInputCaptureView(
                    windowRef: streamWindowRef,
                    videoWidth: captureWidth,
                    videoHeight: captureHeight,
                    cursorShape: input.acceptsInput && syncRemoteCursorShape ? remoteCursorShape : "arrow",
                    input: input
                )
                .ignoresSafeArea()
            }

            if let captureError {
                StreamDiagnosticOverlay(
                    isLocalMacLoopback: isLocalMacLoopback,
                    title: isLocalMacLoopback ? "本地画面采集或渲染失败" : "远端媒体连接异常",
                    message: captureError,
                    icon: KfrIcon.warning.rawValue,
                    accent: CcPalette.warning,
                    onRequestPermission: { permissions.requestOrOpenSettings(for: .screenCapture) },
                    onRetry: {
                        permissions.refreshAllNoPrompt()
                        self.captureError = nil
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
            } else if presentedFrames == 0 {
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

            // 右侧连接质量面板（默认收起只留 22×72pt 边缘把手，不遮挡画面）
            StreamConnectionQualityPanel(
                isExpanded: $showTelemetryOsd,
                isLocalMacLoopback: isLocalMacLoopback,
                routeLabel: qualityRouteLabel,
                rdStats: rdStats,
                liveTiming: liveTiming,
                measuredRenderFps: measuredRenderFps,
                measuredCaptureFps: measuredCaptureFps,
                displayRefreshHz: displayRefreshHz,
                activeTargetFps: activeTargetFps,
                activeBitrateKbps: activeBitrateKbps,
                measuredGpuMs: measuredGpuMs,
                measuredEncodeMs: measuredEncodeMs,
                coalescedDrops: coalescedDrops,
                captureWidth: captureWidth,
                captureHeight: captureHeight,
                pixelFormatLabel: pixelFormatLabel
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)

            // 顶部居中悬浮毛玻璃胶囊控制栏
            StreamFloatingCapsuleBar(
                deviceName: session.device.displayName,
                usesRustDesk: session.rdTarget != nil,
                isLocalMacLoopback: isLocalMacLoopback,
                activeRoute: activeRoute,
                liveRouteTag: liveRouteTag,
                measuredRenderFps: measuredRenderFps,
                presentedFrames: presentedFrames,
                liveTiming: liveTiming,
                rustDeskRttMs: rdStats?.rttMs,
                rustDeskBitrateKbps: rdStats?.bitrateKbps,
                rustDeskReady: rdHandle != nil && presentedFrames > 0 && captureError == nil,
                remoteGrantedPermissions: remoteGrantedPermissions,
                hasSidecar: sidecarContext != nil,
                canSendRustDeskFiles: rdFileSender != nil,
                remoteDisplays: remoteDisplays,
                activeDisplayIndex: activeDisplayIndex,
                activeResolution: $activeResolution,
                activeTargetFps: $activeTargetFps,
                activeBitrateKbps: $activeBitrateKbps,
                filterMode: $filterMode,
                showQualityPanel: $showTelemetryOsd,
                remotePrivacyEnabled: $remotePrivacyEnabled,
                remoteVirtualDisplayEnabled: $remoteVirtualDisplayEnabled,
                remoteAudioEnabled: $remoteAudioEnabled,
                localAudioMuted: $localAudioMuted,
                clipboardSyncEnabled: $clipboardSyncEnabled,
                input: input,
                keyboardSettings: $keyboardSettings,
                syncRemoteCursorShape: $syncRemoteCursorShape,
                onSelectDisplay: { idx in sendLiveReconfigure(displayIndex: idx) },
                onSelectPreset: { fps, kbps in sendLiveReconfigure(fps: fps, bitrateKbps: kbps) },
                onTogglePrivacy: {
                    let enabled = !remotePrivacyEnabled
                    if let bridge = rdConnection, let handle = rdHandle {
                        runRustDeskCommand { try bridge.setPrivacyMode(handle, enabled) }
                        guard captureError == nil else { return }
                    } else {
                        remoteClient?.sendControl(.privacyMode(enabled: enabled))
                    }
                    remotePrivacyEnabled = enabled
                },
                onToggleVirtualDisplay: {
                    remoteVirtualDisplayEnabled.toggle()
                    let targetW = UInt32(max(1280, captureWidth > 0 ? captureWidth : 1920))
                    let targetH = UInt32(max(720, captureHeight > 0 ? captureHeight : 1080))
                    remoteClient?.sendControl(
                        .virtualDisplayToggle(
                            enabled: remoteVirtualDisplayEnabled,
                            width: targetW - (targetW % 2),
                            height: targetH - (targetH % 2),
                            refreshHz: UInt16(max(30, min(120, activeTargetFps)))
                        )
                    )
                },
                onToggleRemoteAudio: {
                    let enabled = !remoteAudioEnabled
                    if let bridge = rdConnection, let handle = rdHandle {
                        runRustDeskCommand { try bridge.setAudioMute(handle, !enabled || localAudioMuted) }
                        guard captureError == nil else { return }
                    } else {
                        remoteClient?.sendControl(.audioConfig(enabled: enabled))
                    }
                    remoteAudioEnabled = enabled
                },
                onToggleLocalMute: {
                    let muted = !localAudioMuted
                    if let bridge = rdConnection, let handle = rdHandle {
                        runRustDeskCommand { try bridge.setAudioMute(handle, muted || !remoteAudioEnabled) }
                        guard captureError == nil else { return }
                    } else {
                        remoteClient?.setAudioMuted(muted)
                    }
                    localAudioMuted = muted
                },
                onToggleClipboardSync: {
                    clipboardSyncEnabled.toggle()
                    clipboardSync.setEnabled(clipboardSyncEnabled)
                },
                onSendKeyChord: { chord in sendSystemKeyChord(chord) },
                onRefreshKeyframe: { remoteClient?.requestKeyframeThrottled(reason: "manual_refresh") },
                onOpenFileTransfer: {
                    if session.rdTarget != nil {
                        pickAndSendRustDeskFiles()
                    } else {
                        activeSheet = .fileTransfer
                    }
                },
                onOpenTerminal: { activeSheet = .terminal },
                onOpenPortForward: { activeSheet = .portForward },
                onToggleFullscreen: { (streamWindowRef.window ?? NSApp.keyWindow)?.toggleFullScreen(nil) },
                onDisconnect: { triggerDisconnect() }
            )
        }
        .modifier(StreamDragDropOverlay(
            enabled: !isLocalMacLoopback,
            rustCore: rustCore,
            context: sidecarContext,
            platform: session.device.platform,
            allowsTransfer: remoteGrantedPermissions & HostPermission.fileTransfer.rawValue != 0,
            sendRustDeskFiles: rdFileSender,
            rustDeskProgress: rdFileProgress
        ))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .overlay(alignment: .bottomTrailing) {
            if let notice = fileTransferNotice {
                HStack(spacing: CcSpace.s2) {
                    Image(systemName: notice.isError ? KfrIcon.warning.rawValue : KfrIcon.upload.rawValue)
                        .foregroundStyle(notice.isError ? CcPalette.warning : CcPalette.accentText)
                    Text(notice.message)
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.overlayText)
                        .lineLimit(2)
                    KfrIconButton(icon: .close, label: "关闭提示", color: CcPalette.overlayMuted) {
                        fileTransferNotice = nil
                    }
                }
                .padding(.horizontal, CcSpace.s3)
                .padding(.vertical, CcSpace.s2)
                .modifier(CcGlassSurface(shape: RoundedRectangle(cornerRadius: CcRadius.row), tint: CcPalette.overlayBg, dark: true))
                .padding(CcSpace.s4)
            }
        }
        .sheet(item: $activeSheet) { sheet in
            switch sheet {
            case .fileTransfer:
                FileTransferSplitView(
                    device: session.device,
                    isLocalDevice: isLocalMacLoopback,
                    unifiedCore: unifiedCore,
                    sidecar: SidecarClientBridge(rustCore: rustCore)
                ) {
                    activeSheet = nil
                }
            case .terminal:
                TerminalSessionView(
                    device: session.device,
                    isLocalDevice: isLocalMacLoopback,
                    unifiedCore: unifiedCore,
                    sidecar: SidecarClientBridge(rustCore: rustCore)
                ) {
                    activeSheet = nil
                }
            case .portForward:
                PortForwardPanelView(
                    device: session.device,
                    rustCore: rustCore,
                    unifiedCore: unifiedCore,
                    sidecar: SidecarClientBridge(rustCore: rustCore)
                ) {
                    activeSheet = nil
                }
            }
        }
        .task(id: session.id) {
            if isLocalMacLoopback {
                await startLocalLoopbackIfApplicable(bypassPreflight: false)
            } else if let target = session.rdTarget {
                await startRustDesk(target)
            } else {
                startRemoteMediaSession()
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
        .onDisappear {
            // Closing the remote streaming window (red X / Cmd+W) immediately disconnects the session,
            // matching Windows `StreamSessionWindow.OnWindowClosed` so no orphaned "connected" banner remains.
            let shouldDisconnect = !didNotifyDisconnect
            didNotifyDisconnect = true
            Task {
                await stopAllStreaming()
                if shouldDisconnect {
                    onDisconnect()
                }
            }
        }
    }

    private func triggerDisconnect() {
        let shouldDisconnect = !didNotifyDisconnect
        didNotifyDisconnect = true
        Task {
            await stopAllStreaming()
            if shouldDisconnect {
                onDisconnect()
            }
        }
    }

    private func sendLiveReconfigure(
        width: UInt32 = 0,
        height: UInt32 = 0,
        fps: Int? = nil,
        bitrateKbps: UInt32? = nil,
        displayIndex: UInt32? = nil
    ) {
        if let bridge = rdConnection, let handle = rdHandle {
            runRustDeskCommand {
                if let fps {
                    try bridge.setFps(handle, UInt32(fps))
                    activeTargetFps = fps
                }
                if let displayIndex {
                    try bridge.switchDisplay(handle, displayIndex)
                    activeDisplayIndex = displayIndex
                }
            }
            return
        }
        if let fps { activeTargetFps = fps }
        if let bitrateKbps { activeBitrateKbps = bitrateKbps }
        if let displayIndex { activeDisplayIndex = displayIndex }
        let rawW = width >= 320 ? width : UInt32(max(320, captureWidth > 0 ? captureWidth : 1920))
        let rawH = height >= 200 ? height : UInt32(max(200, captureHeight > 0 ? captureHeight : 1080))
        let effW = rawW - (rawW % 2)
        let effH = rawH - (rawH % 2)
        remoteClient?.sendControl(
            .reconfigureStream(
                width: effW,
                height: effH,
                fps: UInt16(activeTargetFps),
                bitrateKbps: activeBitrateKbps,
                displayIndex: displayIndex
            )
        )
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

    static func inferLoopbackJankCause(
        rustCore: RustCoreDynamicClient?,
        captureFps: Double,
        renderFps: Double,
        gpuMs: Double,
        encodeMs: Double,
        coalescedDrops: Int
    ) -> String {
        let isDegraded = coalescedDrops > 0 || gpuMs > 4.5 || (captureFps > 0 && captureFps < 50 && renderFps >= captureFps * 0.9)
        guard isDegraded else { return "healthy" }

        if let rustCore, rustCore.isLoaded {
            let captureUs: UInt64 = captureFps > 0 && captureFps < 50 ? UInt64((1_000_000.0 / captureFps).rounded()) : 0
            let renderUs = UInt64(max(0, gpuMs * 1000.0).rounded())
            let encodeUs = UInt64(max(0, encodeMs * 1000.0).rounded())
            if let classified = rustCore.classifyJank(
                captureUs: captureUs,
                encodeUs: encodeUs,
                networkUs: 0,
                jitterUs: 0,
                decodeUs: 0,
                renderUs: renderUs,
                droppedBefore: UInt32(max(0, coalescedDrops))
            ) {
                return classified
            }
        }
        if coalescedDrops > 4 { return "frame_loss" }
        if gpuMs > 6.5 { return "render" }
        if captureFps > 0 && captureFps < 50 && renderFps >= captureFps * 0.9 { return "capture" }
        return "healthy"
    }

    // MARK: - Remote Cross-Machine QUIC Media Client (:52888 `kfr-media-v1` ALPN)

    /// Safe, type-checked HUD telemetry formatter (avoids C-varargs `String(format:)` arity mismatches
    /// between local loopback and remote E2EE QUIC modes).
    nonisolated static func formatTelemetrySummary(
        isLocalMacLoopback: Bool,
        renderFps: Double,
        captureFps: Double,
        displayRefreshHz: Double,
        width: Int,
        height: Int,
        pixelFormatLabel: String,
        gpuMs: Double
    ) -> String {
        let renderStr = String(format: "%.0f", renderFps)
        let gpuStr = String(format: "%.2f", gpuMs)
        if isLocalMacLoopback {
            let capStr = String(format: "%.0f", captureFps)
            let hzStr = String(format: "%.0f", displayRefreshHz)
            return "\(renderStr) FPS (采集 \(capStr) / 屏 \(hzStr)Hz) · \(width)×\(height) \(pixelFormatLabel) · GPU \(gpuStr)ms"
        }
        return "\(renderStr) FPS (E2EE QUIC) · \(width)×\(height) \(pixelFormatLabel) · GPU \(gpuStr)ms"
    }

    private func retryStreamingSession() async {
        await stopAllStreaming()
        if isLocalMacLoopback {
            await startLocalLoopbackIfApplicable(bypassPreflight: true)
            return
        }
        if let target = session.rdTarget {
            await startRustDesk(target)
            return
        }
        statusText = "正在重新验证免码凭证并建立 E2EE 串流…"
        if let refreshed = await onRefreshSessionId?() {
            activeLanSessionId = refreshed
        }
        startRemoteMediaSession()
    }

    private func startRemoteMediaSession() {
        guard remoteClient == nil else { return }
        guard let rustCore, rustCore.isMediaTransportSupported else {
            captureError = "无法加载局域网传输组件，请检查应用安装。"
            return
        }
        guard let observed = session.device.observedAddress, !observed.isEmpty,
              let pin = session.device.lanSpkiPin,
              let sessionId = activeLanSessionId else {
            captureError = "缺少直连会话凭证，请重新验证远端设备。"
            return
        }
        let endpoint: String
        if let port = session.device.mediaPort, let separator = observed.lastIndex(of: ":") {
            endpoint = "\(observed[...separator])\(port)"
        } else {
            endpoint = observed
        }
        activeRoute = .l1DirectUdp
        sidecarContext = SidecarSessionContext(endpoint: endpoint, spkiSha256Hex: pin, sessionId: sessionId)
        statusText = "正在连接局域网设备…"
        showNoFrameTimeoutHint = false
        let fps = UInt16(activeTargetFps)
        let bitrate = activeBitrateKbps
        remoteConnectTask = Task {
            await launchRemoteMediaClient(rustCore: rustCore) { client in
                client.connect(
                    endpointAddr: endpoint,
                    spkiPinHex: pin,
                    sessionId: sessionId,
                    preferredWidth: 0,
                    preferredHeight: 0,
                    preferredFps: fps,
                    bitrateKbps: bitrate,
                    enableE2ee: false
                )
            }
        }
    }

    private func startRustDesk(_ target: KfrRdTarget) async {
        guard rdHandle == nil, !didNotifyDisconnect else { return }
        let attempt = UUID()
        mediaAttempt = attempt
        statusText = "正在连接 RustDesk 设备…"
        let deviceId = session.device.id
        let renderer = renderController
        do {
            let bridge = try await rdService.connection()
            let handle = try await Task.detached {
                try bridge.connect(peerId: deviceId, password: target.password, mode: target.mode)
            }.value
            guard !Task.isCancelled, !didNotifyDisconnect, mediaAttempt == attempt else {
                await Task.detached { bridge.disconnect(handle) }.value
                return
            }
            let video = KfrRdMacVideo(renderer: renderer) { error in
                Task { @MainActor in
                    if mediaAttempt == attempt { captureError = error }
                }
            }
            rdConnection = bridge
            rdHandle = handle
            rdVideo = video
            rdEventObserver = bridge.observeEvents { event in
                guard event.sessionHandle == handle else { return }
                Task { @MainActor in
                    guard mediaAttempt == attempt else { return }
                    applyRustDeskEvent(event)
                }
            }
            video.attach(bridge: bridge, session: handle)
            input.attach { event in
                runRustDeskCommand {
                    if event == .sas {
                        try bridge.sendSas(handle)
                    } else {
                        try bridge.sendInput(handle, event.rustDeskJSON())
                    }
                }
            }
            localKeyMonitor = monitorStreamKeyboard(windowRef: streamWindowRef, input: input, target: session.device.platform) {
                keyboardSettings
            }
            timingPollTask = Task {
                do {
                    while !Task.isCancelled && mediaAttempt == attempt {
                        try await Task.sleep(for: .seconds(1))
                        guard mediaAttempt == attempt else { return }
                        let stats = try await Task.detached { try bridge.stats(handle) }.value
                        guard mediaAttempt == attempt else { return }
                        rdStats = stats
                        liveRouteTag = stats.routeTag
                        if stats.fps > 0 { measuredCaptureFps = stats.fps }
                    }
                } catch is CancellationError {
                    return
                } catch {
                    if mediaAttempt == attempt { statusText = error.localizedDescription }
                }
            }
        } catch {
            if mediaAttempt == attempt { captureError = error.localizedDescription }
        }
    }

    private func applyRustDeskEvent(_ event: KfrRdEvent) {
        switch event.type {
        case .sessionState:
            switch event.state {
            case "connecting": statusText = "正在连接 RustDesk 设备…"
            case "connected":
                statusText = "已连接，正在等待远端画面…"
                input.grantInput(session.effectivePermission != .viewOnly)
            case "closed", "disconnected", "error", "failed":
                input.grantInput(false)
                captureError = "远端会话已断开，请检查对方设备状态后重试。"
            default: break
            }
        case .routeChanged:
            liveRouteTag = event.routeTag
        case .displays:
            if let displays = event.displays, let index = event.activeIndex {
                remoteDisplays = displays
                activeDisplayIndex = index
            }
        case .cursor:
            if let shape = event.shape { remoteCursorShape = shape }
        case .clipboard:
            if clipboardSyncEnabled, let text = event.text { clipboardSync.applyRemoteText(text) }
        case .fileProgress:
            if let percent = event.percent, (0...100).contains(percent) { rdFileProgress = percent }
        default:
            break
        }
    }

    private var qualityRouteLabel: String {
        if isLocalMacLoopback { return "本机预览" }
        switch liveRouteTag {
        case "DERP-Relay-PQ", "DERP-Relay", "QUIC-Relay-PQ", "QUIC-Relay", "Relay":
            return "中转 · 加密"
        case "WG-P2P-IPv6-PQ", "WG-P2P-IPv6", "IPv6":
            return "P2P 直连 (IPv6)"
        case "WG-P2P-Cone-PQ", "WG-P2P-Cone", "WG-P2P-NAT4-PQ", "WG-P2P-NAT4", "WG":
            return "P2P 直连"
        case "P2P", "Direct", "LAN":
            return "直连 · 加密"
        case let tag?:
            return tag
        case nil:
            return session.rdTarget != nil ? "连接中" : (activeRoute == .l1DirectUdp ? "直连 · 加密" : "中转 · 加密")
        }
    }

    private func pickAndSendRustDeskFiles() {
        guard let sender = rdFileSender else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = true
        panel.prompt = "发送"
        guard panel.runModal() == .OK else { return }
        let paths = panel.urls.map(\.path)
        guard !paths.isEmpty else { return }
        Task.detached(priority: .utility) {
            do {
                try sender(paths)
                await MainActor.run {
                    fileTransferNotice = (false, "已提交 \(paths.count) 个文件传输请求")
                }
            } catch {
                await MainActor.run {
                    fileTransferNotice = (true, error.localizedDescription)
                }
            }
        }
    }

    private var rdFileSender: (@Sendable ([String]) throws -> Void)? {
        guard let bridge = rdConnection, let handle = rdHandle,
              input.acceptsInput, presentedFrames > 0, captureError == nil else { return nil }
        return { paths in try bridge.sendFiles(handle, paths) }
    }

    private func runRustDeskCommand(_ command: () throws -> Void) {
        do {
            try command()
        } catch {
            if captureError == nil { captureError = error.localizedDescription }
        }
    }

    private func launchRemoteMediaClient(
        rustCore: RustCoreDynamicClient,
        dial: @escaping @Sendable (MacRemoteMediaClient) -> Bool
    ) async {
        let attempt = UUID()
        mediaAttempt = attempt
        let client = MacRemoteMediaClient(
            rustCore: rustCore,
            renderController: renderController,
            onControlMessage: { json in
                Task { @MainActor in
                    guard mediaAttempt == attempt, let msg = SessionControlPayload.decodeJson(json) else { return }
                    switch msg {
                    case .clipboardText(_, let text):
                        clipboardSync.applyRemoteText(text)
                    case .clipboardImage(_, _, _, _, let dataBase64):
                        clipboardSync.applyRemoteImage(dataBase64: dataBase64)
                    case .clipboardFileOffer(let offerId, let entries):
                        guard clipboardSyncEnabled,
                              let endpoint = session.device.observedAddress, !endpoint.isEmpty,
                              let spki = session.device.lanSpkiPin, !spki.isEmpty
                        else { break }
                        let ctx = SidecarSessionContext(
                            endpoint: endpoint,
                            spkiSha256Hex: spki,
                            sessionId: activeLanSessionId ?? session.id
                        )
                        let bridge = SidecarClientBridge(rustCore: rustCore)
                        let offerEntries = entries.map { MacClipboardFileEntry(name: $0.name, size: $0.size) }
                        let promise = MacClipboardFilePromise(id: offerId, entries: offerEntries) {
                            let staging = FileManager.default.temporaryDirectory
                                .appendingPathComponent("kfr-clip-dl-\(offerId)", isDirectory: true)
                            try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
                            var downloaded: [URL] = []
                            for item in entries {
                                let safeName = MacFileClipboardOfferController.sanitizeFilename(item.name)
                                let dest = staging.appendingPathComponent(safeName)
                                switch bridge.downloadFile(ctx: ctx, remotePath: item.remote_path, localPath: dest.path) {
                                case .success:
                                    downloaded.append(dest)
                                case .failure(let err):
                                    throw err
                                }
                            }
                            return downloaded
                        }
                        _ = fileClipboardOffer.offer(promise)
                    case .displayList(let displays, let activeIndex):
                        remoteDisplays = displays
                        activeDisplayIndex = activeIndex
                    case .cursorShape(let shape):
                        remoteCursorShape = shape
                    case .permissionRevoked(let permission, _):
                        statusText = "对方撤销了远程权限：\(HostPermission.titles(for: permission))，对应操作已停止。"
                    default:
                        break
                    }
                }
            },
            onGrantedPermissionsChange: { permissions in
                Task { @MainActor in
                    guard mediaAttempt == attempt else { return }
                    remoteGrantedPermissions = permissions
                    input.grantInput(permissions & HostPermission.input.rawValue != 0)
                }
            }
        ) { state, detail in
            let localized = MediaStatusMapper.localizedMessage(for: detail)
            Task { @MainActor in
                guard mediaAttempt == attempt else { return }
                switch state {
                case 1:
                    statusText = localized
                case 2:
                    statusText = localized
                    captureError = nil
                    diagnostics.log(level: "INFO", category: "media-client", "\(detail): \(localized)")
                case 3:
                    statusText = localized
                case 4:
                    captureError = localized
                    diagnostics.log(level: "ERROR", category: "media-client", "\(detail): \(localized)")
                default:
                    break
                }
            }
        }

        let started = await Task.detached { dial(client) }.value
        guard mediaAttempt == attempt, !Task.isCancelled else {
            await Task.detached { client.disconnect() }.value
            return
        }
        if started {
            client.setAudioMuted(localAudioMuted)
            remoteClient = client
            input.attach { [weak client] event in
                guard let client else { return }
                switch event {
                case .move(let x, let y): client.sendMouseAbs(normX: x, normY: y)
                case .button(let button, let pressed): client.sendMouseButton(button: button, pressed: pressed)
                case .wheel(let x, let y): client.sendMouseWheel(dx: x, dy: y)
                case .key(let code, let pressed, let flags): client.sendKey(keyCode: code, pressed: pressed, modifiers: flags)
                case .sas: client.sendControl(.sendSas)
                }
            }
            localKeyMonitor = monitorStreamKeyboard(windowRef: streamWindowRef, input: input, target: session.device.platform) {
                keyboardSettings
            }
            clipboardSync.start(
                enabled: clipboardSyncEnabled,
                onLocalTextChanged: { seq, text in
                    client.sendControl(.clipboardText(seq: seq, text: text))
                },
                onLocalImageChanged: { seq, mime, width, height, dataBase64 in
                    client.sendControl(.clipboardImage(seq: seq, mime: mime, width: width, height: height, dataBase64: dataBase64))
                },
                onLocalFilesChanged: { offerId, entries in
                    guard let endpoint = session.device.observedAddress, !endpoint.isEmpty,
                          let spki = session.device.lanSpkiPin, !spki.isEmpty
                    else { return }
                    let ctx = SidecarSessionContext(
                        endpoint: endpoint,
                        spkiSha256Hex: spki,
                        sessionId: activeLanSessionId ?? session.id
                    )
                    let bridge = SidecarClientBridge(rustCore: rustCore)
                    let localPaths = entries.map(\.remote_path)
                    Task.detached(priority: .utility) {
                        switch bridge.stageClipboardFiles(ctx: ctx, localPaths: localPaths) {
                        case .success(let staged) where !staged.isEmpty:
                            await MainActor.run {
                                guard remoteClient === client, clipboardSyncEnabled else { return }
                                if staged.count < localPaths.count {
                                    statusText = "部分文件超出 4 MiB 剪贴板快传上限，请使用双栏文件传输"
                                }
                                client.sendControl(.clipboardFileOffer(offerId: offerId, entries: staged))
                            }
                        case .failure(let err):
                            let msg = err.localizedDescription
                            await MainActor.run {
                                statusText = msg
                                diagnostics.log(level: "WARN", category: "clipboard", msg)
                            }
                        default:
                            break
                        }
                    }
                }
            )
            startTimingPolling(client: client)
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(4))
                if presentedFrames == 0 && captureError == nil {
                    showNoFrameTimeoutHint = true
                }
            }
        }
    }

    /// 4Hz（每 250ms）低频轮询 Rust 客户端逐阶段时延分位与 JankCause，避免高频桥接开销。
    private func startTimingPolling(client: MacRemoteMediaClient) {
        timingPollTask?.cancel()
        timingPollTask = Task { @MainActor in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(250))
                guard !Task.isCancelled else { break }
                let metrics = await Task.detached { client.streamMetrics() }.value
                guard !Task.isCancelled else { break }
                if liveTiming != metrics.timing { liveTiming = metrics.timing }
                if liveRouteTag != metrics.routeTag { liveRouteTag = metrics.routeTag }
            }
        }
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
        statusText = "正在启动 ScreenCaptureKit NV12 零拷贝采集…"
        defer { isStartingCapture = false }

        let controller = renderController
        let source = LocalScreenCaptureSource(
            onFrame: { pixelBuffer in
                controller.submitPixelBuffer(pixelBuffer)
            },
            onTelemetry: { telemetry in
                Task { @MainActor in
                    measuredCaptureFps = telemetry.deliveredFps
                    idleCallbacksPerSec = telemetry.idleCallbacksPerSec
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
            captureError = nil
            statusText = "ScreenCaptureKit 已启动，正在等待首帧画面…"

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

    private func stopAllStreaming() async {
        remoteConnectTask?.cancel()
        remoteConnectTask = nil
        timingPollTask?.cancel()
        timingPollTask = nil
        liveTiming = nil
        liveRouteTag = nil
        mediaAttempt = nil
        input.detach()
        remoteGrantedPermissions = 0
        sidecarContext = nil
        removeRemoteKeyboardMonitor()
        clipboardSync.stop()
        fileClipboardOffer.clear()
        rdStats = nil
        rdFileProgress = nil
        presentedFrames = 0
        if let bridge = rdConnection, let handle = rdHandle {
            if let observer = rdEventObserver { bridge.removeEventObserver(observer) }
            rdEventObserver = nil
            let video = rdVideo
            rdHandle = nil
            rdConnection = nil
            rdVideo = nil
            await Task.detached {
                bridge.setVideoCallback(handle, nil, context: nil)
                bridge.disconnect(handle)
                video?.invalidate()
            }.value
        }
        renderController.clearPendingFrame()
        if let rc = remoteClient {
            remoteClient = nil
            await Task.detached { rc.disconnect() }.value
        }
        if let source = captureSource {
            captureSource = nil
            await source.stop()
        }
    }
}
