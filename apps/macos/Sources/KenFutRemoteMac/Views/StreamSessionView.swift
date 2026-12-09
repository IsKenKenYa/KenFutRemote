// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live streaming window:
// - Local Mac loopback (`local-this-mac`): ScreenCaptureKit NV12 -> CAMetalDisplayLink zero-copy loop
// - Remote cross-machine host (Windows / macOS): 单端口 UDP `:52888` 上按 ALPN 多路复用
//   `kfr-lan-direct-v1`（配对认证）与 `kfr-media-v1`（E2EE 音视频/键鼠），共用同一张 TLS 1.3 证书 ->
//   VideoToolbox hardware Annex-B decode -> CAMetalDisplayLink zero-copy render + mouse/key DATAGRAM input.

import AppKit
import SwiftUI

struct StreamSessionView: View {
    let session: ActiveStreamSession
    let input: StreamInputRouter
    @Binding var keyboardSettings: StreamKeyboardSettings
    let permissions: MacPermissionsManager
    let diagnostics: MacDiagnosticsManager
    let rustCore: RustCoreDynamicClient?
    let unifiedCore: KfrUnifiedCoreBridge?
    let forceRelay: Bool
    let hasRelayAccount: Bool
    let onRefreshSessionId: (() async -> String?)?
    let onRequestRelayTicket: (@MainActor @Sendable (String) async throws -> RelayTicketPairResponseDTO)?
    let onDisconnect: () -> Void

    @State private var renderController = StreamRenderController()
    @State private var captureSource: LocalScreenCaptureSource?
    @State private var remoteClient: MacRemoteMediaClient?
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
    @State private var showFileTransferSheet: Bool = false
    @State private var showTerminalSheet: Bool = false
    @State private var showPortForwardSheet: Bool = false

    init(
        session: ActiveStreamSession,
        input: StreamInputRouter,
        keyboardSettings: Binding<StreamKeyboardSettings>,
        permissions: MacPermissionsManager,
        diagnostics: MacDiagnosticsManager,
        rustCore: RustCoreDynamicClient? = nil,
        unifiedCore: KfrUnifiedCoreBridge? = nil,
        forceRelay: Bool = false,
        hasRelayAccount: Bool = false,
        onRefreshSessionId: (() async -> String?)? = nil,
        onRequestRelayTicket: (@MainActor @Sendable (String) async throws -> RelayTicketPairResponseDTO)? = nil,
        onDisconnect: @escaping () -> Void
    ) {
        self.session = session
        self.input = input
        _keyboardSettings = keyboardSettings
        self.permissions = permissions
        self.diagnostics = diagnostics
        self.rustCore = rustCore
        self.unifiedCore = unifiedCore
        self.forceRelay = forceRelay
        self.hasRelayAccount = hasRelayAccount
        self.onRefreshSessionId = onRefreshSessionId
        self.onRequestRelayTicket = onRequestRelayTicket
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

            if showTelemetryOsd {
                StreamTelemetryOsdPanel(
                    rustCore: rustCore,
                    liveTiming: liveTiming,
                    measuredRenderFps: measuredRenderFps,
                    measuredCaptureFps: measuredCaptureFps,
                    displayRefreshHz: displayRefreshHz,
                    activeTargetFps: activeTargetFps,
                    measuredGpuMs: measuredGpuMs,
                    measuredEncodeMs: measuredEncodeMs,
                    coalescedDrops: coalescedDrops,
                    idleCallbacksPerSec: idleCallbacksPerSec,
                    captureWidth: captureWidth,
                    captureHeight: captureHeight,
                    pixelFormatLabel: pixelFormatLabel
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .padding(.top, 56)
                .padding(.leading, 14)
                .allowsHitTesting(false)
            }

            if let captureError {
                StreamDiagnosticOverlay(
                    isLocalMacLoopback: isLocalMacLoopback,
                    title: isLocalMacLoopback ? "本地画面采集或渲染失败" : "远端媒体连接异常",
                    message: captureError,
                    icon: "exclamationmark.triangle",
                    accent: .orange,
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
                    icon: "lock.shield",
                    accent: .orange,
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

            // UU 风格双态悬浮毛玻璃胶囊控制栏（顶部居中，默认收起不遮挡视频内容）
            StreamFloatingCapsuleBar(
                deviceName: session.device.displayName,
                isLocalMacLoopback: isLocalMacLoopback,
                activeRoute: activeRoute,
                liveRouteTag: liveRouteTag,
                measuredRenderFps: measuredRenderFps,
                presentedFrames: presentedFrames,
                liveTiming: liveTiming,
                remoteGrantedPermissions: remoteGrantedPermissions,
                hasSidecar: sidecarContext != nil,
                remoteDisplays: remoteDisplays,
                activeDisplayIndex: activeDisplayIndex,
                activeResolution: $activeResolution,
                activeTargetFps: $activeTargetFps,
                activeBitrateKbps: $activeBitrateKbps,
                filterMode: $filterMode,
                showTelemetryOsd: $showTelemetryOsd,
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
                    remotePrivacyEnabled.toggle()
                    remoteClient?.sendControl(.privacyMode(enabled: remotePrivacyEnabled))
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
                    remoteAudioEnabled.toggle()
                    remoteClient?.sendControl(.audioConfig(enabled: remoteAudioEnabled))
                },
                onToggleLocalMute: {
                    localAudioMuted.toggle()
                    remoteClient?.setAudioMuted(localAudioMuted)
                },
                onToggleClipboardSync: {
                    clipboardSyncEnabled.toggle()
                    clipboardSync.setEnabled(clipboardSyncEnabled)
                },
                onSendKeyChord: { chord in sendSystemKeyChord(chord) },
                onRefreshKeyframe: { remoteClient?.requestKeyframeThrottled(reason: "manual_refresh") },
                onOpenFileTransfer: { showFileTransferSheet = true },
                onOpenTerminal: { showTerminalSheet = true },
                onOpenPortForward: { showPortForwardSheet = true },
                onToggleFullscreen: { (streamWindowRef.window ?? NSApp.keyWindow)?.toggleFullScreen(nil) },
                onDisconnect: { triggerDisconnect() }
            )
        }
        .modifier(StreamDragDropOverlay(
            enabled: !isLocalMacLoopback,
            rustCore: rustCore,
            context: sidecarContext,
            platform: session.device.platform,
            allowsTransfer: remoteGrantedPermissions & HostPermission.fileTransfer.rawValue != 0
        ))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .sheet(isPresented: $showFileTransferSheet) {
            FileTransferSplitView(
                device: session.device,
                isLocalDevice: isLocalMacLoopback,
                unifiedCore: unifiedCore,
                sidecar: SidecarClientBridge(rustCore: rustCore)
            ) {
                showFileTransferSheet = false
            }
        }
        .sheet(isPresented: $showTerminalSheet) {
            TerminalSessionView(
                device: session.device,
                isLocalDevice: isLocalMacLoopback,
                unifiedCore: unifiedCore,
                sidecar: SidecarClientBridge(rustCore: rustCore)
            ) {
                showTerminalSheet = false
            }
        }
        .sheet(isPresented: $showPortForwardSheet) {
            PortForwardPanelView(
                device: session.device,
                rustCore: rustCore,
                unifiedCore: unifiedCore,
                sidecar: SidecarClientBridge(rustCore: rustCore)
            ) {
                showPortForwardSheet = false
            }
        }
        .task(id: session.id) {
            if isLocalMacLoopback {
                await startLocalLoopbackIfApplicable(bypassPreflight: false)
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
        statusText = "正在重新验证免码凭证并建立 E2EE 串流…"
        if let refreshed = await onRefreshSessionId?() {
            activeLanSessionId = refreshed
        }
        startRemoteMediaSession()
    }

    private func startRemoteMediaSession() {
        guard remoteClient == nil else { return }
        guard let rustCore, rustCore.isMediaTransportSupported else {
            captureError = "共享 Rust 核心 libkfr_core.dylib 未加载 kfr-media-v1 传输模块，请重新运行 ./scripts/build-macos.sh。"
            return
        }

        let observed = session.device.observedAddress
        let spkiPin = session.device.lanSpkiPin
        let lanSessionId = activeLanSessionId ?? session.device.lanSessionId
        let hasDirect = observed != nil && spkiPin != nil && lanSessionId != nil
        let hostIp = observed?.split(separator: ":").first.map(String.init) ?? (observed ?? "")
        let mediaPort = session.device.mediaPort ?? 52_888
        let mediaEndpoint = hasDirect ? "\(hostIp):\(mediaPort)" : ""

        statusText = forceRelay
            ? "已启用强制中转模式，正在向服务器申请 RelayTicket…"
            : "正在探测直连路径（最长 2.5 秒），失败将自动切换中转…"
        showNoFrameTimeoutHint = false

        remoteConnectTask?.cancel()
        remoteConnectTask = Task { @MainActor in
            let relaySessionId = "relay-\(UUID().uuidString.lowercased())"
            let unified = unifiedCore
            let reqTicket = onRequestRelayTicket
            let plan = await MacRelayFallbackScheduler.decideRoute(
                forceRelay: forceRelay,
                hasDirectEndpoint: hasDirect,
                hasRelayAccount: hasRelayAccount && reqTicket != nil,
                probeDirect: { timeoutMs in
                    guard let unified, !mediaEndpoint.isEmpty else { return true }
                    let res = await unified.probeHost(endpointAddr: mediaEndpoint, timeoutMs: timeoutMs)
                    return res.online
                },
                attemptStunPunch: {
                    guard let unified, !mediaEndpoint.isEmpty else { return nil }
                    let res = await unified.directConnectWithCandidates(
                        endpointAddr: mediaEndpoint,
                        stunCandidates: [mediaEndpoint],
                        timeoutMs: 2_500
                    )
                    return (res.ok && res.accepted && !res.media_endpoint.isEmpty) ? res.media_endpoint : nil
                },
                requestRelayTicket: {
                    guard let reqTicket else {
                        throw AccountAuthError.serverError(401, "未配置中转取票回调")
                    }
                    return try await reqTicket(relaySessionId)
                }
            )
            guard !Task.isCancelled else { return }
            let fps = UInt16(activeTargetFps)
            let bitrate = activeBitrateKbps
            switch plan {
            case .failed(let reason):
                captureError = reason
                diagnostics.log(level: "ERROR", category: "relay-scheduler", reason)
            case .direct:
                guard let spkiPin, let lanSessionId, !mediaEndpoint.isEmpty else {
                    captureError = "该设备缺少已验证的 :52888 会话凭证与 SPKI 指纹，请先在「添加直连设备」或「发起或接受协助」完成认证后再进入远控。"
                    return
                }
                activeRoute = .l1DirectUdp
                sidecarContext = SidecarSessionContext(endpoint: mediaEndpoint, spkiSha256Hex: spkiPin, sessionId: lanSessionId)
                statusText = "正在通过 QUIC/TLS 1.3 直连 \(mediaEndpoint)…"
                await launchRemoteMediaClient(rustCore: rustCore) { client in
                    // 局域网直连默认 enableE2ee = false（TLS 1.3 + TOFU 指纹已提供传输加密）。
                    client.connect(
                        endpointAddr: mediaEndpoint,
                        spkiPinHex: spkiPin,
                        sessionId: lanSessionId,
                        preferredWidth: 0,
                        preferredHeight: 0,
                        preferredFps: fps,
                        bitrateKbps: bitrate,
                        enableE2ee: false
                    )
                }
            case .stunDirect(let punchedEndpoint):
                guard let spkiPin, let lanSessionId else {
                    captureError = "STUN 打洞成功但缺少会话凭证与 SPKI 指纹，无法建立加密媒体流。"
                    return
                }
                activeRoute = .l1DirectUdp
                sidecarContext = SidecarSessionContext(endpoint: punchedEndpoint, spkiSha256Hex: spkiPin, sessionId: lanSessionId)
                statusText = "STUN 打洞成功，正在直连 \(punchedEndpoint)…"
                await launchRemoteMediaClient(rustCore: rustCore) { client in
                    client.connect(
                        endpointAddr: punchedEndpoint,
                        spkiPinHex: spkiPin,
                        sessionId: lanSessionId,
                        preferredWidth: 0,
                        preferredHeight: 0,
                        preferredFps: fps,
                        bitrateKbps: bitrate,
                        enableE2ee: true
                    )
                }
            case .relay(let granted):
                activeRoute = .l2QuicRelay
                statusText = "正在通过加密中转（\(granted.relay_addr)）接入远端（强制内层 E2EE）…"
                if let unified {
                    let prepRc = unified.prepareRelayIdentity(
                        sessionId: granted.session_id,
                        hostEd25519PubHex: granted.host_public_key_ed25519
                    )
                    if prepRc != 0 {
                        captureError = MediaStatusMapper.localizedMessage(for: "relay_identity_untrusted")
                        return
                    }
                }
                await launchRemoteMediaClient(rustCore: rustCore) { client in
                    client.connectRelay(
                        relayAddr: granted.relay_addr,
                        ticketIdHex: granted.client_ticket.ticket_id,
                        relaySpkiPinHex: granted.relay_spki_pin_hex,
                        sessionId: granted.session_id,
                        preferredWidth: 0,
                        preferredHeight: 0,
                        preferredFps: fps,
                        bitrateKbps: bitrate
                    )
                }
            }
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
