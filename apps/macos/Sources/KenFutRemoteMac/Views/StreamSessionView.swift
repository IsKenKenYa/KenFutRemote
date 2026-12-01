// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live streaming window: runs real ScreenCaptureKit -> CVMetalTextureCache zero-copy loop
// for the local Mac host (with permission guidance instead of a silent black screen).

import SwiftUI

struct StreamSessionView: View {
    let session: ActiveStreamSession
    let permissions: MacPermissionsManager
    let onDisconnect: () -> Void

    @State private var renderer: MetalStreamRenderer?
    @State private var captureSource: LocalScreenCaptureSource?
    @State private var measuredFps: Double = 0
    @State private var captureWidth: Int = 0
    @State private var captureHeight: Int = 0
    @State private var captureError: String?
    @State private var isStartingCapture = false

    var body: some View {
        ZStack(alignment: .top) {
            MetalStreamView(
                configuration: MetalRenderConfiguration(targetFps: session.settings.targetFps),
                onRendererReady: { r in
                    renderer = r
                },
                onFpsUpdate: { fps, w, h in
                    Task { @MainActor in
                        measuredFps = fps
                        captureWidth = w
                        captureHeight = h
                    }
                }
            )
            .ignoresSafeArea()

            // When permission is missing or capture failed, show actionable overlay instead of black screen.
            if let captureError {
                permissionOrErrorOverlay(message: captureError)
            } else if !permissions.isScreenCaptureGranted && session.device.id == "local-this-mac" {
                permissionOrErrorOverlay(
                    message: "当前未开启「录屏与系统录音」权限，无法采集本机桌面画面。授权后请重新打开应用或点击重试。"
                )
            }

            // Floating HUD bar
            HStack(spacing: 12) {
                Text(session.device.displayName)
                    .font(.headline)
                Text(session.negotiatedRoute.shortLabel)
                    .font(.caption.weight(.medium))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(.quaternary, in: Capsule())

                if measuredFps > 0 {
                    Text(String(format: "%.0f FPS · %d×%d · Zero-Copy Metal", measuredFps, captureWidth, captureHeight))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.green)
                } else {
                    Text("\(session.settings.codec.displayName) · 目标 \(session.settings.targetFps) FPS")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                Spacer()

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
        .task(id: renderer != nil) {
            await startLocalLoopbackIfApplicable()
        }
        .onDisappear {
            Task { await stopCapture() }
        }
    }

    private func permissionOrErrorOverlay(message: String) -> some View {
        VStack(spacing: 14) {
            Image(systemName: "lock.shield")
                .font(.system(size: 38, weight: .light))
                .foregroundStyle(.orange)
            Text("需要系统录屏权限以显示画面")
                .font(.title3.weight(.semibold))
            Text(message)
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 440)

            HStack(spacing: 10) {
                Button("申请权限并打开系统设置") {
                    permissions.requestOrOpenSettings(for: .screenCapture)
                }
                .buttonStyle(.borderedProminent)

                Button("重新检测并启动画面") {
                    permissions.refreshAllNoPrompt()
                    captureError = nil
                    Task { await startLocalLoopbackIfApplicable() }
                }
                .buttonStyle(.bordered)
            }
        }
        .padding(28)
        .background(.ultraThickMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func startLocalLoopbackIfApplicable() async {
        guard session.device.id == "local-this-mac",
              let renderer,
              captureSource == nil,
              !isStartingCapture
        else {
            return
        }

        permissions.refreshAllNoPrompt()
        guard permissions.isScreenCaptureGranted else {
            return
        }

        isStartingCapture = true
        defer { isStartingCapture = false }

        let source = LocalScreenCaptureSource(
            onFrame: { pixelBuffer in
                renderer.submitPixelBuffer(pixelBuffer)
            },
            onError: { err in
                Task { @MainActor in
                    captureError = err
                }
            }
        )

        do {
            try await source.start(targetFps: session.settings.targetFps)
            captureSource = source
            captureError = nil
        } catch {
            captureError = error.localizedDescription
        }
    }

    private func stopCapture() async {
        if let source = captureSource {
            captureSource = nil
            await source.stop()
        }
    }
}
