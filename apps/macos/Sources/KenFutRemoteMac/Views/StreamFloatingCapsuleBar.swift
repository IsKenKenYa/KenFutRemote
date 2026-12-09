// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// UU-style two-state floating glass capsule HUD & stream overlays for `StreamSessionView`.

import AppKit
import SwiftUI

enum StreamKeyChord: String, CaseIterable {
    case sas
    case winOrCmd
    case altTab
    case lockScreen
}

struct StreamFpsPreset: Identifiable, Hashable {
    let id: Int
    let fps: Int
    let bitrateKbps: UInt32
    static let remotePresets: [StreamFpsPreset] = [
        StreamFpsPreset(id: 60, fps: 60, bitrateKbps: 14_000),
        StreamFpsPreset(id: 120, fps: 120, bitrateKbps: 30_000),
        StreamFpsPreset(id: 144, fps: 144, bitrateKbps: 45_000),
        StreamFpsPreset(id: 165, fps: 165, bitrateKbps: 60_000),
    ]
}

struct StreamFloatingCapsuleBar: View {
    let deviceName: String
    let usesRustDesk: Bool
    let isLocalMacLoopback: Bool
    let activeRoute: ConnectionRoute
    let liveRouteTag: String?
    let measuredRenderFps: Double
    let presentedFrames: Int
    let liveTiming: MediaTimingSnapshotDTO?
    let rustDeskRttMs: Double?
    let rustDeskReady: Bool
    let remoteGrantedPermissions: UInt16
    let hasSidecar: Bool
    let remoteDisplays: [RemoteDisplayDescriptor]
    let activeDisplayIndex: UInt32

    @Binding var activeResolution: CaptureResolutionPreset
    @Binding var activeTargetFps: Int
    @Binding var activeBitrateKbps: UInt32
    @Binding var filterMode: CaptureFilterMode
    @Binding var showTelemetryOsd: Bool
    @Binding var remotePrivacyEnabled: Bool
    @Binding var remoteVirtualDisplayEnabled: Bool
    @Binding var remoteAudioEnabled: Bool
    @Binding var localAudioMuted: Bool
    @Binding var clipboardSyncEnabled: Bool
    let input: StreamInputRouter
    @Binding var keyboardSettings: StreamKeyboardSettings
    @Binding var syncRemoteCursorShape: Bool

    let onSelectDisplay: (UInt32) -> Void
    let onSelectPreset: (Int, UInt32) -> Void
    let onTogglePrivacy: () -> Void
    let onToggleVirtualDisplay: () -> Void
    let onToggleRemoteAudio: () -> Void
    let onToggleLocalMute: () -> Void
    let onToggleClipboardSync: () -> Void
    let onSendKeyChord: (StreamKeyChord) -> Void
    let onRefreshKeyframe: () -> Void
    let onOpenFileTransfer: () -> Void
    let onOpenTerminal: () -> Void
    let onOpenPortForward: () -> Void
    let onToggleFullscreen: () -> Void
    let onDisconnect: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Namespace private var capsuleGlassNamespace
    @State private var isExpanded = false
    @State private var isHovering = false
    @State private var isDimmed = false
    @State private var isBreathing = false
    @State private var collapseTask: Task<Void, Never>?

    private var healthColor: Color {
        if presentedFrames == 0 { return .orange }
        if measuredRenderFps >= 55 { return .green }
        if measuredRenderFps >= 25 { return .mint }
        return .yellow
    }

    private var compactLatencyText: String {
        if let rustDeskRttMs { return String(format: "%.0f ms", rustDeskRttMs) }
        if let timing = liveTiming, timing.samples > 0 {
            let totalUs = timing.recv_to_assembly.p50 + timing.decode.p50 + timing.render.p50
            return "\(MediaTimingSnapshotDTO.formatUsAsMs(totalUs)) ms"
        }
        return "— ms"
    }

    private var collapsedSummaryText: String {
        "\(Int(measuredRenderFps.rounded())) FPS · \(compactLatencyText) · \(routeLabel)"
    }

    private var routeLabel: String {
        if isLocalMacLoopback { return "本机" }
        switch liveRouteTag {
        case "DERP-Relay-PQ", "DERP-Relay", "QUIC-Relay-PQ", "QUIC-Relay", "Relay":
            return "Relay 中继"
        case "WG-P2P-IPv6-PQ", "WG-P2P-IPv6", "IPv6": return "P2P 直连 (IPv6)"
        case "WG-P2P-Cone-PQ", "WG-P2P-Cone", "WG-P2P-NAT4-PQ", "WG-P2P-NAT4", "WG":
            return "P2P 直连 (WG)"
        case "P2P", "Direct", "LAN": return "P2P 直连"
        case let tag?: return tag
        case nil:
            if usesRustDesk { return "等待连接" }
            return activeRoute == .l1DirectUdp ? "P2P 直连" : "Relay 中继"
        }
    }

    var body: some View {
        capsuleContainer
            .padding(.top, 10)
            .padding(.horizontal, 12)
            .onHover { hovering in
                isHovering = hovering
                if hovering {
                    collapseTask?.cancel()
                    collapseTask = nil
                    isDimmed = false
                    if !isExpanded {
                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.12)) {
                            isExpanded = true
                        }
                    }
                } else {
                    scheduleAutoCollapse()
                }
            }
            .onAppear(perform: scheduleAutoCollapse)
            .onDisappear {
                collapseTask?.cancel()
                collapseTask = nil
            }
    }

    private var capsuleContainer: some View {
        Group {
            #if compiler(>=6.2)
            if #available(macOS 26.0, *) {
                GlassEffectContainer(spacing: 12) {
                    if isExpanded {
                        expandedDock.glassEffectID("stream-capsule", in: capsuleGlassNamespace)
                    } else {
                        collapsedPill.glassEffectID("stream-capsule", in: capsuleGlassNamespace)
                    }
                }
            } else {
                capsuleContent
            }
            #else
            capsuleContent
            #endif
        }
    }

    @ViewBuilder private var capsuleContent: some View {
        if isExpanded { expandedDock } else { collapsedPill }
    }

    private func scheduleAutoCollapse() {
        collapseTask?.cancel()
        collapseTask = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(2200))
            guard !Task.isCancelled, !isHovering else { return }
            withAnimation(reduceMotion ? nil : .snappy(duration: 0.16)) {
                isExpanded = false
                isDimmed = true
            }
        }
    }

    private var collapsedPill: some View {
        Button {
            collapseTask?.cancel()
            isDimmed = false
            withAnimation(reduceMotion ? nil : .snappy(duration: 0.16)) {
                isExpanded = true
            }
            if !isHovering { scheduleAutoCollapse() }
        } label: {
            HStack(spacing: 7) {
                CcStatusDot(color: healthColor)
                    .opacity(isBreathing && !reduceMotion ? 0.5 : 1)
                    .onAppear {
                        guard !reduceMotion else { return }
                        isBreathing = false
                        withAnimation(.easeInOut(duration: 1.15).repeatForever(autoreverses: true)) {
                            isBreathing = true
                        }
                    }
                Text(collapsedSummaryText)
                    .font(.system(size: 11.5, weight: .medium).monospacedDigit())
                    .foregroundStyle(.white.opacity(0.95))
                    .lineLimit(1)
                Image(systemName: "chevron.down")
                    .font(.system(size: 9.5, weight: .semibold))
                    .foregroundStyle(.white.opacity(0.72))
            }
            .padding(.horizontal, 13)
            .frame(height: 30)
            .modifier(CcGlassSurface(shape: Capsule(), material: .ultraThinMaterial,
                                     tint: .black.opacity(0.73), interactive: true, dark: true))
        }
        .buttonStyle(.plain)
        .opacity(isDimmed ? 0.58 : 1)
        .accessibilityLabel("展开远控悬浮控制栏，\(collapsedSummaryText)")
    }

    private var expandedDock: some View {
        VStack(spacing: 7) {
            dockHeader
            HStack(spacing: 7) {
                if isLocalMacLoopback { localLoopbackControlsRow } else { remoteControlsRow }
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .modifier(CcGlassSurface(shape: RoundedRectangle(cornerRadius: CcRadius.outer),
                                 tint: .black.opacity(0.78), dark: true))
    }

    private var dockHeader: some View {
        HStack(spacing: 8) {
            Button {
                collapseTask?.cancel()
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.12)) {
                    isExpanded = false
                }
            } label: {
                HStack(spacing: 6) {
                    CcStatusDot(color: healthColor)
                    Text(deviceName)
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(.white)
                        .lineLimit(1)
                        .frame(maxWidth: 150)
                    Text(collapsedSummaryText)
                        .font(.system(size: 11, weight: .medium).monospacedDigit())
                        .foregroundStyle(.white.opacity(0.85))
                    Image(systemName: "chevron.up").font(.caption2).foregroundStyle(.white)
                }
            }
            .buttonStyle(.plain)

            if !isLocalMacLoopback {
                let viewing = input.isViewOnly || !input.canControl
                capsuleIconPill(title: viewing ? "观看模式" : "控制模式",
                                systemImage: viewing ? "eye" : "cursorarrow",
                                active: viewing) {
                    input.setViewOnly(!input.isViewOnly)
                }
                .disabled(!input.canControl)
                .help(input.canControl ? "切换观看或控制模式" : "远端未授予控制权限")
                Menu {
                    StreamKeyboardControls(settings: $keyboardSettings)
                } label: {
                    Label("键盘映射", systemImage: "keyboard")
                        .foregroundStyle(.white)
                }
                .menuStyle(.borderlessButton)
                .fixedSize()
            }

            capsuleDivider

            Button(action: onToggleFullscreen) {
                Image(systemName: "arrow.up.left.and.arrow.down.right")
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(.white.opacity(0.92))
                    .frame(width: 26, height: 24)
                    .background(.white.opacity(0.12), in: RoundedRectangle(cornerRadius: CcRadius.inner))
            }
            .buttonStyle(.plain)
            .help("进入 / 退出全屏")
            .accessibilityLabel("进入或退出全屏")

            Button(action: onDisconnect) {
                Text("断开")
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 11)
                    .padding(.vertical, 4.5)
                    .background(Color(red: 0.86, green: 0.16, blue: 0.18), in: RoundedRectangle(cornerRadius: CcRadius.inner))
            }
            .buttonStyle(.plain)
        }
    }

    @ViewBuilder
    private var remoteControlsRow: some View {
        // 1. 多屏切换胶囊 + 虚拟屏开关
        HStack(spacing: 4) {
            if remoteDisplays.isEmpty {
                Text("屏 1").font(.caption.monospacedDigit()).foregroundStyle(.white)
            } else {
                ForEach(Array(remoteDisplays.prefix(4).enumerated()), id: \.element.id) { idx, disp in
                    capsulePillButton(title: "屏 \(idx + 1)", active: disp.index == activeDisplayIndex) {
                        onSelectDisplay(disp.index)
                    }
                }
            }
            if remoteDisplays.count > 4 {
                Menu("更多屏幕") {
                    ForEach(Array(remoteDisplays.dropFirst(4).enumerated()), id: \.element.id) { idx, display in
                        Button { onSelectDisplay(display.index) } label: {
                            Text("屏 \(idx + 5)").monospacedDigit()
                        }
                    }
                }
                .menuStyle(.borderlessButton)
                .fixedSize()
            }
            if !usesRustDesk {
                capsulePillButton(
                    title: remoteVirtualDisplayEnabled ? "关闭虚拟屏" : "+ 虚拟屏",
                    active: remoteVirtualDisplayEnabled,
                    activeColor: Color(red: 0.15, green: 0.56, blue: 0.98)
                ) {
                    onToggleVirtualDisplay()
                }
            }
        }

        capsuleDivider

        HStack(spacing: 3) {
            ForEach(StreamFpsPreset.remotePresets) { preset in
                capsulePillButton(title: "\(preset.fps)", active: activeTargetFps == preset.fps) {
                    onSelectPreset(preset.fps, preset.bitrateKbps)
                }
                .accessibilityLabel("\(preset.fps) Hz")
            }
            Text(usesRustDesk ? "FPS" : "Hz").font(.caption2).foregroundStyle(.white.opacity(0.8))
        }
        .disabled(usesRustDesk && !rustDeskReady)
        if !usesRustDesk {
            Menu {
                ForEach([
                    ("极致 60M", UInt32(60_000)),
                    ("原画 30M", UInt32(30_000)),
                    ("超清 14M", UInt32(14_000)),
                    ("高清 8M", UInt32(8_000)),
                ], id: \.0) { label, kbps in
                    Button {
                        onSelectPreset(activeTargetFps, kbps)
                    } label: {
                        if activeBitrateKbps == kbps {
                            Label(label, systemImage: "checkmark").monospacedDigit()
                        } else {
                            Text(label).monospacedDigit()
                        }
                    }
                }
            } label: {
                Text("\(activeBitrateKbps / 1000) Mbps")
                    .font(.system(size: 11.5, weight: .medium).monospacedDigit())
                    .foregroundStyle(.white.opacity(0.95))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(.white.opacity(0.14), in: RoundedRectangle(cornerRadius: CcRadius.inner))
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
        }

        // 3. 隐私屏与静音快捷开关
        capsuleIconPill(
            title: "隐私屏",
            systemImage: "eye.slash",
            active: remotePrivacyEnabled,
            activeColor: Color(red: 0.92, green: 0.52, blue: 0.14),
            action: onTogglePrivacy
        )
        .disabled(usesRustDesk ? !(rustDeskReady && input.acceptsInput) : remoteGrantedPermissions & HostPermission.privacyMode.rawValue == 0)
        capsuleIconPill(
            title: remoteAudioEnabled ? "远端声音" : "远端已静音",
            systemImage: remoteAudioEnabled ? "speaker.wave.2.fill" : "speaker.slash.fill",
            active: !remoteAudioEnabled,
            activeColor: Color(red: 0.92, green: 0.52, blue: 0.14),
            action: onToggleRemoteAudio
        )
        .disabled(usesRustDesk ? !rustDeskReady : remoteGrantedPermissions & HostPermission.audio.rawValue == 0)

        // 4. 系统组合键菜单
        Menu {
            Button("发送 Ctrl+Alt+Del (SAS)") { onSendKeyChord(.sas) }
            Button("发送 Win / Command") { onSendKeyChord(.winOrCmd) }
            Button("发送 Alt+Tab") { onSendKeyChord(.altTab) }
            Button("远端锁屏") { onSendKeyChord(.lockScreen) }
        } label: {
            Label("快捷键", systemImage: "command")
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(.white.opacity(0.94))
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(.white.opacity(0.14), in: RoundedRectangle(cornerRadius: CcRadius.inner))
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .disabled(!input.acceptsInput)

        capsuleDivider

        // 5. 协同工具
        if !usesRustDesk {
            capsuleIconPill(title: "文件", systemImage: "folder", active: false, action: onOpenFileTransfer)
                .disabled(!hasSidecar || remoteGrantedPermissions & HostPermission.fileTransfer.rawValue == 0)
            capsuleIconPill(title: "终端", systemImage: "terminal", active: false, action: onOpenTerminal)
                .disabled(!hasSidecar || !input.acceptsInput)
            capsuleIconPill(title: "端口", systemImage: "network", active: false, action: onOpenPortForward)
                .disabled(!hasSidecar || remoteGrantedPermissions & HostPermission.portForward.rawValue == 0)
        }

        // 6. 更多选项（OSD、关键帧、外设开关）
        Menu {
            if remoteGrantedPermissions != 0 {
                Text("对方授予：\(HostPermission.titles(for: remoteGrantedPermissions))")
                Divider()
            }
            Button {
                showTelemetryOsd.toggle()
            } label: {
                Label(showTelemetryOsd ? "隐藏性能 OSD" : "显示性能 OSD", systemImage: "waveform.path.ecg")
            }
            if !usesRustDesk {
                Button {
                    onRefreshKeyframe()
                } label: {
                    Label("刷新画面 (PLI 关键帧)", systemImage: "arrow.clockwise")
                }
            }
            Divider()
            Button(action: onToggleLocalMute) {
                Label("本机播放静音", systemImage: localAudioMuted ? "checkmark" : "speaker.slash")
            }
            Button(action: onToggleClipboardSync) {
                Label(usesRustDesk ? "接收远端剪贴板" : "双向剪贴板同步",
                      systemImage: clipboardSyncEnabled ? "checkmark" : "doc.on.clipboard")
            }
            Button {
                syncRemoteCursorShape.toggle()
            } label: {
                Label("同步远端光标形态", systemImage: syncRemoteCursorShape ? "checkmark" : "cursorarrow")
            }
        } label: {
            Image(systemName: "ellipsis")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(.white.opacity(0.92))
                .frame(width: 26, height: 24)
                .background(.white.opacity(0.12), in: RoundedRectangle(cornerRadius: CcRadius.inner))
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .accessibilityLabel("更多远控选项")
    }

    @ViewBuilder
    private var localLoopbackControlsRow: some View {
        capsulePillButton(title: showTelemetryOsd ? "隐藏 OSD" : "性能 OSD", active: showTelemetryOsd) {
            showTelemetryOsd.toggle()
        }
        capsulePillButton(title: filterMode.shortLabel, active: false) {
            filterMode = (filterMode == .fastDisplayDirect) ? .sckWindowFilter : .fastDisplayDirect
        }
        Picker("", selection: $activeResolution) {
            ForEach(CaptureResolutionPreset.allCases) { preset in
                Text(preset.displayName).tag(preset)
            }
        }
        .labelsHidden()
        .pickerStyle(.segmented)
        .frame(width: 180)
        .controlSize(.small)

        Picker("", selection: $activeTargetFps) {
            ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                Text("\(fps)").monospacedDigit().tag(fps)
            }
        }
        .labelsHidden()
        .pickerStyle(.segmented)
        .frame(width: 140)
        .controlSize(.small)
    }

    private var capsuleDivider: some View {
        Rectangle()
            .fill(.white.opacity(0.18))
            .frame(width: 1, height: 15)
    }

    private func capsulePillButton(
        title: String,
        active: Bool,
        activeColor: Color = Color(red: 0.14, green: 0.52, blue: 0.98),
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 11.5, weight: active ? .semibold : .medium).monospacedDigit())
                .foregroundStyle(.white)
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(
                    active ? activeColor : Color.white.opacity(0.13),
                    in: RoundedRectangle(cornerRadius: CcRadius.inner)
                )
        }
        .buttonStyle(.plain)
    }

    private func capsuleIconPill(
        title: String,
        systemImage: String,
        active: Bool,
        activeColor: Color = Color(red: 0.14, green: 0.52, blue: 0.98),
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 4) {
                Image(systemName: systemImage)
                    .font(.system(size: 10.5, weight: .semibold))
                Text(title)
                    .font(.system(size: 11.5, weight: active ? .semibold : .medium))
            }
            .foregroundStyle(.white)
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(
                active ? activeColor : Color.white.opacity(0.13),
                    in: RoundedRectangle(cornerRadius: CcRadius.inner)
            )
        }
        .buttonStyle(.plain)
    }
}

struct StreamTelemetryOsdPanel: View {
    let rustCore: RustCoreDynamicClient?
    let liveTiming: MediaTimingSnapshotDTO?
    let measuredRenderFps: Double
    let measuredCaptureFps: Double
    let displayRefreshHz: Double
    let activeTargetFps: Int
    let measuredGpuMs: Double
    let measuredEncodeMs: Double
    let coalescedDrops: Int
    let idleCallbacksPerSec: Double
    let captureWidth: Int
    let captureHeight: Int
    let rdStats: KfrRdSessionStats?
    let pixelFormatLabel: String

    var body: some View {
        let jank = liveTiming?.last_jank ?? StreamSessionView.inferLoopbackJankCause(
            rustCore: rustCore,
            captureFps: measuredCaptureFps,
            renderFps: measuredRenderFps,
            gpuMs: measuredGpuMs,
            encodeMs: measuredEncodeMs,
            coalescedDrops: coalescedDrops
        )
        let verdict = rustCore?.evaluateLocalGpuPolicy(role: "client")
        VStack(alignment: .leading, spacing: 5) {
            Text("KenFutRemote 性能归因 OSD")
                .font(.caption.weight(.bold))
                .foregroundStyle(.white)
            Text(String(format: "Render %.1f FPS | Capture %.1f FPS | Display %.0f Hz", measuredRenderFps, measuredCaptureFps, displayRefreshHz > 0 ? displayRefreshHz : Double(activeTargetFps)))
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.green)
            if let stats = rdStats {
                Text(String(format: "%@ · %u×%u · %.0f kbps · RTT %.0f ms",
                            stats.codec, stats.width, stats.height, stats.bitrateKbps, stats.rttMs))
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.cyan)
            } else if let timing = liveTiming, timing.samples > 0 {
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
        .monospacedDigit()
        .modifier(CcGlassSurface(shape: RoundedRectangle(cornerRadius: CcRadius.outer),
                                 tint: .black.opacity(0.76), dark: true))
    }
}

struct StreamWaitingOverlay: View {
    let isLocalMacLoopback: Bool
    let deviceName: String
    let statusText: String
    let showNoFrameTimeoutHint: Bool
    let submittedFrameCount: Int
    let presentedFrames: Int
    let onRetry: () -> Void

    var body: some View {
        VStack(spacing: 12) {
            ProgressView()
                .controlSize(.regular)
            Text(statusText)
                .font(.callout.weight(.medium))
            if showNoFrameTimeoutHint {
                Text(
                    isLocalMacLoopback
                        ? "已收到采集帧：\(submittedFrameCount) · 已渲染帧：\(presentedFrames)。若桌面完全静止可移动鼠标触发刷新。"
                        : "已建立信令/控制连接，正在等待远端 (\(deviceName)) 推送单端口 :52888 kfr-media-v1 视频首帧。请确认对方已放行 UDP 52888 并启用画面推流。"
                )
                .font(.caption)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 460)
                Button("重新连接画面", action: onRetry)
                    .buttonStyle(.borderedProminent)
            }
        }
        .padding(24)
        .modifier(CcCardModifier(pureBackground: true, radius: CcRadius.outer))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

struct StreamDiagnosticOverlay: View {
    let isLocalMacLoopback: Bool
    let title: String
    let message: String
    let icon: String
    let accent: Color
    let onRequestPermission: () -> Void
    let onRetry: () -> Void

    var body: some View {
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
                    Button("申请权限并打开系统设置", action: onRequestPermission)
                        .buttonStyle(.borderedProminent)
                }
                Button("重试连接", action: onRetry)
                    .buttonStyle(.bordered)
            }
        }
        .padding(28)
        .modifier(CcCardModifier(pureBackground: true, radius: CcRadius.outer))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// 统一封装 macOS 26+ 原生 Liquid Glass 与 macOS 14/15 `.ultraThinMaterial` 表面。
