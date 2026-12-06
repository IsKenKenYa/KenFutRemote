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
    @State private var swapCtrlCmd: Bool = true
    @State private var localKeyMonitor: Any?
    @State private var streamWindowRef = StreamWindowRef()
    @State private var didNotifyDisconnect = false
    @State private var activeLanSessionId: String?
    @State private var activeRoute: ConnectionRoute
    @State private var liveTiming: MediaTimingSnapshotDTO?
    @State private var timingPollTask: Task<Void, Never>?
    @State private var remoteConnectTask: Task<Void, Never>?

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

    init(
        session: ActiveStreamSession,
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
        _swapCtrlCmd = State(initialValue: session.device.platform == .windows)
        _activeLanSessionId = State(initialValue: session.device.lanSessionId)
        _activeRoute = State(initialValue: session.negotiatedRoute)
        _activeBitrateKbps = State(initialValue: UInt32(max(4_000, session.settings.bitrateKbps)))
    }

    private var isLocalMacLoopback: Bool {
        session.device.id == "local-this-mac"
    }

    var body: some View {
        VStack(spacing: 0) {
            streamTopBar
            Divider().opacity(0.35)

            ZStack {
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

                // Transparent pointer/scroll capture layer active ONLY for remote control sessions
                // (never interferes with local loopback, view-only mode, or window focus switching).
                if !isLocalMacLoopback && session.effectivePermission != .viewOnly, let remote = remoteClient {
                    RemotePointerInputCaptureView(
                        windowRef: streamWindowRef,
                        videoWidth: captureWidth,
                        videoHeight: captureHeight,
                        cursorShape: syncRemoteCursorShape ? remoteCursorShape : "arrow",
                        onMove: { nx, ny in remote.sendMouseAbs(normX: nx, normY: ny) },
                        onButton: { btn, down in remote.sendMouseButton(button: btn, pressed: down) },
                        onWheel: { dx, dy in remote.sendMouseWheel(dx: dx, dy: dy) },
                        onFocusLost: {
                            let swapFlag: UInt8 = swapCtrlCmd ? 0x10 : 0
                            for modKey in [
                                MacKeycodeMapper.set1LeftShift,
                                MacKeycodeMapper.set1RightShift,
                                MacKeycodeMapper.set1LeftCtrl,
                                MacKeycodeMapper.set1RightCtrl,
                                MacKeycodeMapper.set1LeftAlt,
                                MacKeycodeMapper.set1RightAlt,
                                MacKeycodeMapper.set1LeftWin,
                                MacKeycodeMapper.set1RightWin,
                            ] {
                                remote.sendKey(keyCode: modKey, pressed: false, modifiers: swapFlag)
                            }
                        }
                    )
                }

                if showTelemetryOsd {
                    telemetryOsdPanel
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        .padding(14)
                        .allowsHitTesting(false)
                }

                if let captureError {
                    diagnosticOverlay(
                        title: isLocalMacLoopback ? "本地画面采集或渲染失败" : "远端媒体连接异常",
                        message: captureError,
                        icon: "exclamationmark.triangle",
                        accent: .orange
                    )
                } else if isLocalMacLoopback && !permissions.isScreenCaptureGranted && presentedFrames == 0 {
                    diagnosticOverlay(
                        title: "需要系统录屏权限以显示画面",
                        message: "当前系统预检显示未开启「录屏与系统录音」权限。若您已在系统设置勾选，请确认已移除旧签名条目、完全退出重开应用，或点击「强制重试采集」。",
                        icon: "lock.shield",
                        accent: .orange
                    )
                } else if presentedFrames == 0 {
                    waitingForFirstFrameOverlay
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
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

    private var streamTopBar: some View {
        HStack(spacing: 10) {
            Text(session.device.displayName)
                .font(.headline)
            Text(activeRoute.shortLabel)
                .font(.caption.weight(.medium))
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(.quaternary, in: Capsule())

            if measuredRenderFps > 0 || measuredCaptureFps > 0 {
                Text(
                    Self.formatTelemetrySummary(
                        isLocalMacLoopback: isLocalMacLoopback,
                        renderFps: measuredRenderFps,
                        captureFps: measuredCaptureFps,
                        displayRefreshHz: displayRefreshHz > 0 ? displayRefreshHz : Double(activeTargetFps),
                        width: captureWidth,
                        height: captureHeight,
                        pixelFormatLabel: pixelFormatLabel,
                        gpuMs: measuredGpuMs > 0 ? measuredGpuMs : measuredEncodeMs
                    )
                )
                .font(.caption.monospacedDigit())
                .foregroundStyle(measuredRenderFps >= 55 ? .green : .mint)

                if isLocalMacLoopback && idleCallbacksPerSec > 2 && measuredCaptureFps < Double(activeTargetFps) * 0.5 {
                    Text("静止节能")
                        .font(.caption2.weight(.medium))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(.quaternary, in: Capsule())
                }
            } else if presentedFrames > 0 {
                Text("已出画 · \(captureWidth)×\(captureHeight) \(pixelFormatLabel)")
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.green)
            } else {
                Text("\(session.settings.codec.displayName) · 目标 \(activeTargetFps) FPS · \(Int(session.settings.bitrateMbps))M")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            if !isLocalMacLoopback && remoteGrantedPermissions != 0 {
                Text("对方授予：\(HostPermission.titles(for: remoteGrantedPermissions))")
                    .font(.caption2.weight(.medium))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(.quaternary, in: Capsule())
            }

            Spacer()

            if !isLocalMacLoopback {
                remoteControlCenterMenu
            } else {
                Button(showTelemetryOsd ? "隐藏 OSD" : "性能 OSD") {
                    showTelemetryOsd.toggle()
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Button(filterMode.shortLabel) {
                    filterMode = (filterMode == .fastDisplayDirect) ? .sckWindowFilter : .fastDisplayDirect
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Picker("", selection: $activeResolution) {
                    ForEach(CaptureResolutionPreset.allCases) { preset in
                        Text(preset.displayName).tag(preset)
                    }
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                .frame(width: 200)
                .controlSize(.small)

                Picker("", selection: $activeTargetFps) {
                    ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                        Text("\(fps)").tag(fps)
                    }
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                .frame(width: 150)
                .controlSize(.small)

                Button("断开", role: .destructive) {
                    triggerDisconnect()
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(Color(nsColor: .windowBackgroundColor))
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
        remoteClient?.sendControl(
            .reconfigureStream(
                width: width,
                height: height,
                fps: UInt16(activeTargetFps),
                bitrateKbps: activeBitrateKbps,
                displayIndex: displayIndex
            )
        )
    }

    private var remoteControlCenterMenu: some View {
        Menu {
            // Displays
            if remoteDisplays.isEmpty {
                Label("显示屏 1（\(captureWidth > 0 ? "\(captureWidth)×\(captureHeight)" : "主屏幕")）", systemImage: "display")
            } else {
                ForEach(remoteDisplays) { disp in
                    Button {
                        sendLiveReconfigure(displayIndex: disp.index)
                    } label: {
                        if disp.index == activeDisplayIndex {
                            Label(disp.label, systemImage: "checkmark")
                        } else {
                            Label(disp.label, systemImage: "display")
                        }
                    }
                }
                if remoteDisplays.count > 1 {
                    Button("切换下一个屏幕") {
                        let next = (Int(activeDisplayIndex) + 1) % remoteDisplays.count
                        sendLiveReconfigure(displayIndex: remoteDisplays[next].index)
                    }
                    .keyboardShortcut("n", modifiers: [.option, .command])
                }
            }

            Divider()

            // 画质（码率 + 帧率）
            Menu("画质") {
                ForEach([
                    ("自动（原画 30M）", UInt32(30_000)),
                    ("极致 60M", UInt32(60_000)),
                    ("原画 30M", UInt32(30_000)),
                    ("超清 14M", UInt32(14_000)),
                    ("高清 8M", UInt32(8_000)),
                ], id: \.0) { label, kbps in
                    Button {
                        sendLiveReconfigure(bitrateKbps: kbps)
                    } label: {
                        if activeBitrateKbps == kbps && label != "自动（原画 30M）" {
                            Label(label, systemImage: "checkmark")
                        } else {
                            Text(label)
                        }
                    }
                }
                Divider()
                ForEach([144, 120, 90, 60, 30], id: \.self) { fps in
                    Button {
                        sendLiveReconfigure(fps: fps)
                    } label: {
                        if activeTargetFps == fps {
                            Label("\(fps) 帧", systemImage: "checkmark")
                        } else {
                            Text("\(fps) 帧")
                        }
                    }
                }
            }

            // 声音
            Menu("声音") {
                Button {
                    remoteAudioEnabled.toggle()
                    remoteClient?.sendControl(.audioConfig(enabled: remoteAudioEnabled))
                } label: {
                    Label("开启远端系统声音", systemImage: remoteAudioEnabled ? "checkmark" : "speaker.wave.2")
                }
                Button {
                    localAudioMuted.toggle()
                    remoteClient?.setAudioMuted(localAudioMuted)
                } label: {
                    Label(localAudioMuted ? "取消本地静音" : "本地静音", systemImage: localAudioMuted ? "speaker.slash.fill" : "speaker.slash")
                }
            }

            // 外设（键盘、鼠标形态、双向剪贴板）
            Menu("外设") {
                Button {
                    clipboardSyncEnabled.toggle()
                    clipboardSync.setEnabled(clipboardSyncEnabled)
                } label: {
                    Label("双向剪贴板自动同步", systemImage: clipboardSyncEnabled ? "checkmark" : "doc.on.clipboard")
                }
                Button {
                    swapCtrlCmd.toggle()
                } label: {
                    Label("Ctrl ↔ Cmd 跨平台互换", systemImage: swapCtrlCmd ? "checkmark" : "keyboard")
                }
                Button {
                    syncRemoteCursorShape.toggle()
                } label: {
                    Label("智能鼠标（同步远端光标形态）", systemImage: syncRemoteCursorShape ? "checkmark" : "cursorarrow")
                }
            }

            // 安全与系统控制
            Menu("安全") {
                Button {
                    remotePrivacyEnabled.toggle()
                    remoteClient?.sendControl(.privacyMode(enabled: remotePrivacyEnabled))
                } label: {
                    Label(remotePrivacyEnabled ? "关闭被控端隐私遮罩" : "开启被控端隐私遮罩", systemImage: "eye.slash")
                }
                Button {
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
                } label: {
                    Label(
                        remoteVirtualDisplayEnabled ? "卸载远端虚拟显示器" : "挂载远端虚拟显示器",
                        systemImage: remoteVirtualDisplayEnabled ? "display.trianglebadge.exclamationmark" : "plus.rectangle.on.rectangle"
                    )
                }
                Divider()
                Button {
                    remoteClient?.sendControl(.sendSas)
                } label: {
                    Label("发送 Ctrl+Alt+Del (SAS)", systemImage: "lock.shield")
                }
            }

            // 工具
            Menu("工具") {
                Button {
                    showTelemetryOsd.toggle()
                } label: {
                    Label(showTelemetryOsd ? "隐藏性能 OSD" : "显示性能 OSD", systemImage: "waveform.path.ecg")
                }
                Button {
                    remoteClient?.requestKeyframeThrottled(reason: "manual_refresh")
                } label: {
                    Label("立即刷新画面 (发送 PLI 关键帧)", systemImage: "arrow.clockwise")
                }
            }

            Divider()

            Button {
                streamWindowRef.window?.toggleFullScreen(nil)
            } label: {
                Label("进入 / 退出全屏幕", systemImage: "arrow.up.left.and.arrow.down.right")
            }

            Button(role: .destructive) {
                triggerDisconnect()
            } label: {
                Label("退出远控", systemImage: "rectangle.portrait.and.arrow.right")
            }
        } label: {
            Label("控制中心", systemImage: "slider.horizontal.3")
                .font(.system(size: 12.5, weight: .medium))
        }
        .menuStyle(.borderedButton)
        .controlSize(.small)
        .fixedSize()
    }

    private var telemetryOsdPanel: some View {
        let jank = liveTiming?.last_jank ?? Self.inferLoopbackJankCause(
            rustCore: rustCore,
            captureFps: measuredCaptureFps,
            renderFps: measuredRenderFps,
            gpuMs: measuredGpuMs,
            encodeMs: measuredEncodeMs,
            coalescedDrops: coalescedDrops
        )
        let verdict = rustCore?.evaluateLocalGpuPolicy(role: "client")
        return VStack(alignment: .leading, spacing: 5) {
            Text("KenFutRemote 性能归因 OSD")
                .font(.caption.weight(.bold))
                .foregroundStyle(.white)
            Text(String(format: "Render %.1f FPS | Capture %.1f FPS | Display %.0f Hz", measuredRenderFps, measuredCaptureFps, displayRefreshHz > 0 ? displayRefreshHz : Double(activeTargetFps)))
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.green)
            if let timing = liveTiming, timing.samples > 0 {
                Text(
                    "Recv p50/p90 \(MediaTimingSnapshotDTO.formatUsAsMs(timing.recv_to_assembly.p50))/\(MediaTimingSnapshotDTO.formatUsAsMs(timing.recv_to_assembly.p90))ms | Decode \(MediaTimingSnapshotDTO.formatUsAsMs(timing.decode.p50))/\(MediaTimingSnapshotDTO.formatUsAsMs(timing.decode.p90))ms | Render \(MediaTimingSnapshotDTO.formatUsAsMs(timing.render.p50))/\(MediaTimingSnapshotDTO.formatUsAsMs(timing.render.p90))ms"
                )
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.white.opacity(0.92))
                Text("Samples \(timing.samples) | Accepted \(timing.accepted) | Dropped \(timing.dropped) | JankCause: \(timing.last_jank)")
                    .font(.caption2.monospaced())
                    .foregroundStyle(.cyan)
            } else {
                Text(String(format: "GPU %.2f ms | CPU Submit %.2f ms | Coalesced Drops %d | Idle %.0f/s", measuredGpuMs, measuredEncodeMs, coalescedDrops, idleCallbacksPerSec))
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.white.opacity(0.88))
                Text("Surface: \(captureWidth)×\(captureHeight) \(pixelFormatLabel) | Primary Bottleneck: \(jank)")
                    .font(.caption2.monospaced())
                    .foregroundStyle(.cyan)
            }
            if let verdict {
                Text("Rust Policy: \(verdict.matched_rule_id ?? "Default") (max \(verdict.max_fps) FPS)")
                    .font(.caption2.monospaced())
                    .foregroundStyle(.white.opacity(0.75))
            }
        }
        .padding(10)
        .background(Color.black.opacity(0.76), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    private static func inferLoopbackJankCause(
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

    private var waitingForFirstFrameOverlay: some View {
        VStack(spacing: 12) {
            ProgressView()
                .controlSize(.regular)
            Text(statusText)
                .font(.callout.weight(.medium))
            if showNoFrameTimeoutHint {
                Text(
                    isLocalMacLoopback
                        ? "已收到采集帧：\(renderController.submittedFrameCount) · 已渲染帧：\(presentedFrames)。若桌面完全静止可移动鼠标触发刷新。"
                        : "已建立信令/控制连接，正在等待远端 (\(session.device.displayName)) 推送单端口 :52888 kfr-media-v1 视频首帧。请确认对方已放行 UDP 52888 并启用画面推流。"
                )
                .font(.caption)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 460)
                HStack(spacing: 10) {
                    Button("重新连接画面") {
                        Task { await retryStreamingSession() }
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
        }
        .padding(24)
        .background(.ultraThickMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func diagnosticOverlay(
        title: String,
        message: String,
        icon: String,
        accent: Color
    ) -> some View {
        VStack(spacing: 14) {
            Image(systemName: icon)
                .font(.system(size: 38, weight: .light))
                .foregroundStyle(accent)
            Text(title)
                .font(.title3.weight(.semibold))
            Text(message)
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 480)

            HStack(spacing: 10) {
                if isLocalMacLoopback {
                    Button("申请权限并打开系统设置") {
                        permissions.requestOrOpenSettings(for: .screenCapture)
                    }
                    .buttonStyle(.borderedProminent)
                }

                Button("重试连接") {
                    permissions.refreshAllNoPrompt()
                    captureError = nil
                    Task { await retryStreamingSession() }
                }
                .buttonStyle(.bordered)
            }
        }
        .padding(28)
        .background(.ultraThickMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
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
                statusText = "正在通过 QUIC/TLS 1.3 直连 \(mediaEndpoint)…"
                launchRemoteMediaClient(rustCore: rustCore) { client in
                    // 局域网直连默认 enableE2ee = false（TLS 1.3 + TOFU 指纹已提供传输加密）。
                    client.connect(
                        endpointAddr: mediaEndpoint,
                        spkiPinHex: spkiPin,
                        sessionId: lanSessionId,
                        preferredWidth: 0,
                        preferredHeight: 0,
                        preferredFps: UInt16(activeTargetFps),
                        bitrateKbps: activeBitrateKbps,
                        enableE2ee: false
                    )
                }
            case .stunDirect(let punchedEndpoint):
                guard let spkiPin, let lanSessionId else {
                    captureError = "STUN 打洞成功但缺少会话凭证与 SPKI 指纹，无法建立加密媒体流。"
                    return
                }
                activeRoute = .l1DirectUdp
                statusText = "STUN 打洞成功，正在直连 \(punchedEndpoint)…"
                launchRemoteMediaClient(rustCore: rustCore) { client in
                    client.connect(
                        endpointAddr: punchedEndpoint,
                        spkiPinHex: spkiPin,
                        sessionId: lanSessionId,
                        preferredWidth: 0,
                        preferredHeight: 0,
                        preferredFps: UInt16(activeTargetFps),
                        bitrateKbps: activeBitrateKbps,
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
                launchRemoteMediaClient(rustCore: rustCore) { client in
                    client.connectRelay(
                        relayAddr: granted.relay_addr,
                        ticketIdHex: granted.client_ticket.ticket_id,
                        relaySpkiPinHex: granted.relay_spki_pin_hex,
                        sessionId: granted.session_id,
                        preferredWidth: 0,
                        preferredHeight: 0,
                        preferredFps: UInt16(activeTargetFps),
                        bitrateKbps: activeBitrateKbps
                    )
                }
            }
        }
    }

    private func launchRemoteMediaClient(
        rustCore: RustCoreDynamicClient,
        dial: (MacRemoteMediaClient) -> Bool
    ) {
        let client = MacRemoteMediaClient(
            rustCore: rustCore,
            renderController: renderController,
            onControlMessage: { json in
                Task { @MainActor in
                    guard let msg = SessionControlPayload.decodeJson(json) else { return }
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
                    remoteGrantedPermissions = permissions
                }
            }
        ) { state, detail in
            let localized = MediaStatusMapper.localizedMessage(for: detail)
            Task { @MainActor in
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

        if dial(client) {
            client.setAudioMuted(localAudioMuted)
            remoteClient = client
            installRemoteKeyboardMonitor(client: client)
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
                if let snap = client.timingSnapshot() {
                    liveTiming = snap
                }
            }
        }
    }

    private func installRemoteKeyboardMonitor(client: MacRemoteMediaClient) {
        guard session.effectivePermission != .viewOnly else { return }
        removeRemoteKeyboardMonitor()
        let windowRef = streamWindowRef
        var previousMods: NSEvent.ModifierFlags = []
        localKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) { event in
            // Only forward keyboard input when THIS stream window is the active key window.
            // Never intercept keys destined for MainSidebarView, Settings, dialogs, or other windows.
            guard let targetWindow = windowRef.window,
                  event.window === targetWindow,
                  targetWindow.isKeyWindow
            else {
                return event
            }

            let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
            var mods: UInt8 = 0
            if flags.contains(.shift) { mods |= 0x01 }
            if flags.contains(.control) { mods |= 0x02 }
            if flags.contains(.option) { mods |= 0x04 }
            if flags.contains(.command) { mods |= 0x08 }
            if swapCtrlCmd { mods |= 0x10 }

            if event.type == .flagsChanged {
                guard let set1 = MacKeycodeMapper.macKeyCodeToSet1Scancode(event.keyCode) else {
                    previousMods = flags
                    return event
                }
                let isPressed: Bool = switch set1 {
                case MacKeycodeMapper.set1LeftShift, MacKeycodeMapper.set1RightShift:
                    flags.contains(.shift)
                case MacKeycodeMapper.set1LeftCtrl, MacKeycodeMapper.set1RightCtrl:
                    flags.contains(.control)
                case MacKeycodeMapper.set1LeftAlt, MacKeycodeMapper.set1RightAlt:
                    flags.contains(.option)
                case MacKeycodeMapper.set1LeftWin, MacKeycodeMapper.set1RightWin:
                    flags.contains(.command)
                case MacKeycodeMapper.set1CapsLock:
                    flags.contains(.capsLock)
                default:
                    flags.rawValue > previousMods.rawValue
                }
                previousMods = flags
                client.sendKey(keyCode: set1, pressed: isPressed, modifiers: mods)
                return event
            }

            // Always let macOS system / window-switching shortcuts pass through cleanly:
            // Cmd+` (switch windows), Cmd+H (hide), Cmd+M (minimize), Cmd+W (close),
            // Cmd+Q (quit), Cmd+, (settings), Cmd+Tab (app switcher).
            if flags.contains(.command) && !flags.contains(.control) {
                let chars = event.charactersIgnoringModifiers?.lowercased() ?? ""
                if chars == "`" || chars == "h" || chars == "m" || chars == "w" || chars == "q" || chars == "," || event.keyCode == 48 {
                    return event
                }
            }

            guard let set1 = MacKeycodeMapper.macKeyCodeToSet1Scancode(event.keyCode) else {
                return nil
            }
            let pressed = (event.type == .keyDown)
            client.sendKey(keyCode: set1, pressed: pressed, modifiers: mods)
            return nil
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
        removeRemoteKeyboardMonitor()
        clipboardSync.stop()
        fileClipboardOffer.clear()
        renderController.clearPendingFrame()
        if let rc = remoteClient {
            remoteClient = nil
            rc.disconnect()
        }
        if let source = captureSource {
            captureSource = nil
            await source.stop()
        }
    }
}

@MainActor
private final class StreamWindowRef {
    weak var window: NSWindow?
}

/// Transparent AppKit pointer/scroll capture view forwarding aspect-fit normalized (0..1) mouse
/// coordinates, clicks, and scroll wheel deltas to `MacRemoteMediaClient`.
/// Automatically releases held remote buttons when window focus or app activation is lost.
private struct RemotePointerInputCaptureView: NSViewRepresentable {
    let windowRef: StreamWindowRef
    let videoWidth: Int
    let videoHeight: Int
    let cursorShape: String
    let onMove: (Double, Double) -> Void
    let onButton: (Int32, Bool) -> Void
    let onWheel: (Int32, Int32) -> Void
    let onFocusLost: () -> Void

    func makeNSView(context: Context) -> PointerCaptureNSView {
        let v = PointerCaptureNSView()
        v.windowRef = windowRef
        v.videoWidth = videoWidth
        v.videoHeight = videoHeight
        v.updateCursorShape(cursorShape)
        v.onMove = onMove
        v.onButton = onButton
        v.onWheel = onWheel
        v.onFocusLost = onFocusLost
        return v
    }

    func updateNSView(_ nsView: PointerCaptureNSView, context: Context) {
        nsView.windowRef = windowRef
        nsView.videoWidth = videoWidth
        nsView.videoHeight = videoHeight
        nsView.updateCursorShape(cursorShape)
        nsView.onMove = onMove
        nsView.onButton = onButton
        nsView.onWheel = onWheel
        nsView.onFocusLost = onFocusLost
    }
}

private final class PointerCaptureNSView: NSView {
    weak var windowRef: StreamWindowRef?
    var videoWidth: Int = 0
    var videoHeight: Int = 0
    var onMove: ((Double, Double) -> Void)?
    var onButton: ((Int32, Bool) -> Void)?
    var onWheel: ((Int32, Int32) -> Void)?
    var onFocusLost: (() -> Void)?

    private var activeCursorShape: String = "arrow"
    private var leftHeld = false
    private var rightHeld = false
    private var middleHeld = false
    private var focusObservers: [NSObjectProtocol] = []

    override var acceptsFirstResponder: Bool { true }

    func updateCursorShape(_ shape: String) {
        guard shape != activeCursorShape else { return }
        activeCursorShape = shape
        window?.invalidateCursorRects(for: self)
    }

    override func resetCursorRects() {
        super.resetCursorRects()
        if let cursor = MacCursorShapeHelper.nsCursor(for: activeCursorShape) {
            addCursorRect(bounds, cursor: cursor)
        }
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow == nil {
            releaseHeldButtons()
            removeFocusObservers()
            if windowRef?.window === window {
                windowRef?.window = nil
            }
        }
        super.viewWillMove(toWindow: newWindow)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        removeFocusObservers()
        windowRef?.window = window
        guard let win = window else { return }
        let nc = NotificationCenter.default
        focusObservers.append(
            nc.addObserver(forName: NSWindow.didResignKeyNotification, object: win, queue: .main) { [weak self] _ in
                Task { @MainActor [weak self] in self?.releaseHeldButtons() }
            }
        )
        focusObservers.append(
            nc.addObserver(forName: NSApplication.didResignActiveNotification, object: nil, queue: .main) { [weak self] _ in
                Task { @MainActor [weak self] in self?.releaseHeldButtons() }
            }
        )
    }

    private func removeFocusObservers() {
        for obs in focusObservers {
            NotificationCenter.default.removeObserver(obs)
        }
        focusObservers.removeAll()
    }

    private func releaseHeldButtons() {
        if leftHeld { leftHeld = false; onButton?(0, false) }
        if rightHeld { rightHeld = false; onButton?(1, false) }
        if middleHeld { middleHeld = false; onButton?(2, false) }
        onFocusLost?()
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        for area in trackingAreas { removeTrackingArea(area) }
        addTrackingArea(
            NSTrackingArea(
                rect: bounds,
                options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect],
                owner: self,
                userInfo: nil
            )
        )
    }

    private func mapNormalizedPos(_ event: NSEvent, isDragging: Bool) -> (Double, Double)? {
        guard bounds.width > 1, bounds.height > 1 else { return nil }
        let pt = convert(event.locationInWindow, from: nil)
        let surfW = Double(bounds.width)
        let surfH = Double(bounds.height)
        let srcW = Double(videoWidth > 0 ? videoWidth : Int(surfW))
        let srcH = Double(videoHeight > 0 ? videoHeight : Int(surfH))
        let srcAspect = srcW / max(1.0, srcH)
        let dstAspect = surfW / surfH

        let vidW: Double
        let vidH: Double
        let vidLeft: Double
        let vidBottom: Double
        if dstAspect > srcAspect {
            vidH = surfH
            vidW = surfH * srcAspect
            vidLeft = (surfW - vidW) * 0.5
            vidBottom = 0
        } else {
            vidW = surfW
            vidH = surfW / srcAspect
            vidLeft = 0
            vidBottom = (surfH - vidH) * 0.5
        }

        let rawX = (Double(pt.x) - vidLeft) / max(1.0, vidW)
        let rawY = 1.0 - (Double(pt.y) - vidBottom) / max(1.0, vidH)
        if !isDragging && (rawX < 0 || rawX > 1 || rawY < 0 || rawY > 1) {
            return nil
        }
        let margin = isDragging ? 0.004 : 0.0
        return (
            max(margin, min(1.0 - margin, rawX)),
            max(margin, min(1.0 - margin, rawY))
        )
    }

    private func sendNormalizedPos(_ event: NSEvent, isDragging: Bool) {
        if let (nx, ny) = mapNormalizedPos(event, isDragging: isDragging) {
            onMove?(nx, ny)
        }
    }

    override func mouseMoved(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        sendNormalizedPos(event, isDragging: leftHeld || rightHeld || middleHeld)
    }

    override func mouseDragged(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        sendNormalizedPos(event, isDragging: true)
    }

    override func rightMouseDragged(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        sendNormalizedPos(event, isDragging: true)
    }

    override func mouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.mouseDown(with: event); return }
        sendNormalizedPos(event, isDragging: false)
        leftHeld = true
        onButton?(0, true)
    }

    override func mouseUp(with event: NSEvent) {
        if leftHeld {
            sendNormalizedPos(event, isDragging: true)
            leftHeld = false
            onButton?(0, false)
        }
    }

    override func rightMouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.rightMouseDown(with: event); return }
        sendNormalizedPos(event, isDragging: false)
        rightHeld = true
        onButton?(1, true)
    }

    override func rightMouseUp(with event: NSEvent) {
        if rightHeld {
            sendNormalizedPos(event, isDragging: true)
            rightHeld = false
            onButton?(1, false)
        }
    }

    override func otherMouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.otherMouseDown(with: event); return }
        sendNormalizedPos(event, isDragging: false)
        middleHeld = true
        onButton?(2, true)
    }

    override func otherMouseUp(with event: NSEvent) {
        if middleHeld {
            sendNormalizedPos(event, isDragging: true)
            middleHeld = false
            onButton?(2, false)
        }
    }

    override func scrollWheel(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.scrollWheel(with: event); return }
        onWheel?(Int32(event.scrollingDeltaX.rounded()), Int32(event.scrollingDeltaY.rounded()))
    }
}
