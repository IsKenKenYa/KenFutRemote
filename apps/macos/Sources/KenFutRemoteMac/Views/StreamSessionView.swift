// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live streaming window: runs real ScreenCaptureKit (NV12 BT.709) -> CAMetalDisplayLink zero-copy loop
// with Windows-aligned Capture/Render/GPU telemetry and unfiltered display scanout fast path.

import SwiftUI

struct StreamSessionView: View {
    let session: ActiveStreamSession
    let permissions: MacPermissionsManager
    let diagnostics: MacDiagnosticsManager
    let rustCore: RustCoreDynamicClient?
    let onDisconnect: () -> Void

    @State private var renderController = StreamRenderController()
    @State private var captureSource: LocalScreenCaptureSource?
    @State private var activeResolution: CaptureResolutionPreset
    @State private var activeTargetFps: Int
    @State private var filterMode: CaptureFilterMode = .sckWindowFilter
    @State private var showTelemetryOsd: Bool = false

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
    @State private var statusText: String = "正在初始化本地采集管线…"
    @State private var showNoFrameTimeoutHint = false
    @State private var isStartingCapture = false

    init(
        session: ActiveStreamSession,
        permissions: MacPermissionsManager,
        diagnostics: MacDiagnosticsManager,
        rustCore: RustCoreDynamicClient? = nil,
        onDisconnect: @escaping () -> Void
    ) {
        self.session = session
        self.permissions = permissions
        self.diagnostics = diagnostics
        self.rustCore = rustCore
        self.onDisconnect = onDisconnect
        _activeResolution = State(initialValue: session.settings.captureResolution)
        _activeTargetFps = State(initialValue: session.settings.targetFps)
    }

    private var isLocalMacLoopback: Bool {
        session.device.id == "local-this-mac"
    }

    var body: some View {
        // Keep the control bar cleanly separated from the `CAMetalLayer` surface (no translucent
        // `.ultraThinMaterial` blur overlapping the video frame) so macOS CoreAnimation can
        // promote the Metal layer directly to a hardware Direct-to-Display overlay plane.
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

                if showTelemetryOsd {
                    telemetryOsdPanel
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        .padding(14)
                        .allowsHitTesting(false)
                }

                if let captureError {
                    diagnosticOverlay(
                        title: "画面采集或渲染失败",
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
                } else if isLocalMacLoopback && presentedFrames == 0 {
                    waitingForFirstFrameOverlay
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .task(id: session.id) {
            await startLocalLoopbackIfApplicable(bypassPreflight: false)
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
            Task { await stopCapture() }
        }
    }

    private var streamTopBar: some View {
        HStack(spacing: 10) {
            Text(session.device.displayName)
                .font(.headline)
            Text(session.negotiatedRoute.shortLabel)
                .font(.caption.weight(.medium))
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(.quaternary, in: Capsule())

            if measuredRenderFps > 0 || measuredCaptureFps > 0 {
                Text(
                    String(
                        format: "%.0f FPS (采集 %.0f / 屏 %.0fHz) · %d×%d %@ · GPU %.2fms",
                        measuredRenderFps,
                        measuredCaptureFps,
                        displayRefreshHz > 0 ? displayRefreshHz : Double(activeTargetFps),
                        captureWidth,
                        captureHeight,
                        pixelFormatLabel,
                        measuredGpuMs > 0 ? measuredGpuMs : measuredEncodeMs
                    )
                )
                .font(.caption.monospacedDigit())
                .foregroundStyle(measuredRenderFps >= 55 ? .green : .mint)
                .help("CAMetalDisplayLink 独立无遮挡直出（CPU 编码 \(String(format: "%.2f", measuredEncodeMs))ms，合并丢弃 \(coalescedDrops) 帧，空闲回调 \(String(format: "%.0f", idleCallbacksPerSec))/s）。")

                if idleCallbacksPerSec > 2 && measuredCaptureFps < Double(activeTargetFps) * 0.5 {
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

            Spacer()

            if isLocalMacLoopback {
                Button(showTelemetryOsd ? "隐藏 OSD" : "性能 OSD") {
                    showTelemetryOsd.toggle()
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .help("展开/收起详细性能与瓶颈归因面板（默认收起以保持无遮挡硬件直出）。")

                Button(filterMode.shortLabel) {
                    filterMode = (filterMode == .fastDisplayDirect) ? .sckWindowFilter : .fastDisplayDirect
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .help("窗口过滤：在 ScreenCaptureKit 中排除本应用窗口防套娃；直通高刷：无过滤全屏采集（适合双屏或压测）。")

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
            }

            Button("断开", role: .destructive) {
                Task {
                    await stopCapture()
                    onDisconnect()
                }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(Color(nsColor: .windowBackgroundColor))
    }

    private var telemetryOsdPanel: some View {
        let jank = Self.inferLoopbackJankCause(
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
            Text(String(format: "GPU %.2f ms | CPU Submit %.2f ms | Coalesced Drops %d | Idle %.0f/s", measuredGpuMs, measuredEncodeMs, coalescedDrops, idleCallbacksPerSec))
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.white.opacity(0.88))
            Text("Surface: \(captureWidth)×\(captureHeight) \(pixelFormatLabel) | Primary Bottleneck: \(jank)")
                .font(.caption2.monospaced())
                .foregroundStyle(.cyan)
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
                Text("已收到采集帧：\(renderController.submittedFrameCount) · 已渲染帧：\(presentedFrames)。若桌面完全静止可移动鼠标触发刷新；若持续无画面，请尝试强制重试或检查录屏授权。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 440)
                HStack(spacing: 10) {
                    Button("强制重试采集") {
                        Task {
                            await stopCapture()
                            await startLocalLoopbackIfApplicable(bypassPreflight: true)
                        }
                    }
                    .buttonStyle(.borderedProminent)

                    Button("打开录屏设置") {
                        permissions.openSystemSettings(for: .screenCapture)
                    }
                    .buttonStyle(.bordered)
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
                .frame(maxWidth: 460)

            HStack(spacing: 10) {
                Button("申请权限并打开系统设置") {
                    permissions.requestOrOpenSettings(for: .screenCapture)
                }
                .buttonStyle(.borderedProminent)

                Button("强制重试采集") {
                    permissions.refreshAllNoPrompt()
                    captureError = nil
                    Task {
                        await stopCapture()
                        await startLocalLoopbackIfApplicable(bypassPreflight: true)
                    }
                }
                .buttonStyle(.bordered)
            }
        }
        .padding(28)
        .background(.ultraThickMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func startLocalLoopbackIfApplicable(bypassPreflight: Bool) async {
        guard isLocalMacLoopback,
              captureSource == nil,
              !isStartingCapture
        else {
            return
        }

        permissions.refreshAllNoPrompt()
        if !bypassPreflight && !permissions.isScreenCaptureGranted {
            return
        }

        isStartingCapture = true
        showNoFrameTimeoutHint = false
        statusText = "正在启动 ScreenCaptureKit 直通 NV12 零拷贝采集…"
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

    private func stopCapture() async {
        renderController.clearPendingFrame()
        if let source = captureSource {
            captureSource = nil
            await source.stop()
        }
    }
}
