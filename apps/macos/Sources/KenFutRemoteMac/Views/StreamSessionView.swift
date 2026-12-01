// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live streaming window: runs real ScreenCaptureKit (NV12 BT.709) -> CVMetalTextureCache zero-copy loop
// for the local Mac host with live resolution/FPS reconfiguration and transparent idle/active telemetry.

import SwiftUI

struct StreamSessionView: View {
    let session: ActiveStreamSession
    let permissions: MacPermissionsManager
    let onDisconnect: () -> Void

    @State private var renderController = StreamRenderController()
    @State private var captureSource: LocalScreenCaptureSource?
    @State private var activeResolution: CaptureResolutionPreset
    @State private var activeTargetFps: Int

    @State private var measuredFps: Double = 0
    @State private var measuredEncodeMs: Double = 0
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
        onDisconnect: @escaping () -> Void
    ) {
        self.session = session
        self.permissions = permissions
        self.onDisconnect = onDisconnect
        _activeResolution = State(initialValue: session.settings.captureResolution)
        _activeTargetFps = State(initialValue: session.settings.targetFps)
    }

    private var isLocalMacLoopback: Bool {
        session.device.id == "local-this-mac"
    }

    var body: some View {
        ZStack(alignment: .top) {
            MetalStreamView(
                configuration: MetalRenderConfiguration(targetFps: activeTargetFps),
                controller: renderController,
                onStatsUpdate: { stats in
                    Task { @MainActor in
                        measuredFps = stats.fps
                        measuredEncodeMs = stats.encodeMs
                        pixelFormatLabel = stats.pixelFormatLabel
                        captureWidth = stats.width
                        captureHeight = stats.height
                        presentedFrames = stats.totalPresentedFrames
                        showNoFrameTimeoutHint = false
                    }
                },
                onError: { err in
                    Task { @MainActor in
                        captureError = err
                    }
                }
            )
            .ignoresSafeArea()

            // Actionable overlay instead of silent black screen on error, missing permission, or first-frame wait.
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

            // Floating HUD bar
            HStack(spacing: 10) {
                Text(session.device.displayName)
                    .font(.headline)
                Text(session.negotiatedRoute.shortLabel)
                    .font(.caption.weight(.medium))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(.quaternary, in: Capsule())

                if measuredFps > 0 {
                    Text(
                        String(
                            format: "%.0f FPS · %d×%d %@ · %.2fms",
                            measuredFps,
                            captureWidth,
                            captureHeight,
                            pixelFormatLabel,
                            measuredEncodeMs
                        )
                    )
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(measuredFps >= 55 ? .green : .mint)
                    .help("Metal 渲染耗时仅 \(String(format: "%.2f", measuredEncodeMs))ms。ScreenCaptureKit 仅在桌面内容变化时出帧，静态桌面时帧率下降属系统节能行为。")

                    if idleCallbacksPerSec > 2 && measuredFps < Double(activeTargetFps) * 0.5 {
                        Text("按需节能")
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
                    Picker("", selection: $activeResolution) {
                        ForEach(CaptureResolutionPreset.allCases) { preset in
                            Text(preset.displayName).tag(preset)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 210)
                    .controlSize(.small)

                    Picker("", selection: $activeTargetFps) {
                        ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                            Text("\(fps)").tag(fps)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 155)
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
            .background(.ultraThinMaterial, in: Capsule())
            .padding(14)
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
        .onDisappear {
            Task { await stopCapture() }
        }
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
        statusText = "正在启动 ScreenCaptureKit NV12 零拷贝采集…"
        defer { isStartingCapture = false }

        let controller = renderController
        let source = LocalScreenCaptureSource(
            onFrame: { pixelBuffer in
                controller.submitPixelBuffer(pixelBuffer)
            },
            onTelemetry: { telemetry in
                Task { @MainActor in
                    idleCallbacksPerSec = telemetry.idleCallbacksPerSec
                }
            },
            onError: { err in
                Task { @MainActor in
                    captureError = err
                }
            }
        )

        do {
            try await source.start(
                targetFps: activeTargetFps,
                resolutionPreset: activeResolution,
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
