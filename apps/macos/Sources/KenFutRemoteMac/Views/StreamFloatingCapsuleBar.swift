// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 串流顶部悬浮玻璃胶囊控制栏，严格引用 CcPalette.overlay* 与 KfrIcon。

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
    let rustDeskBitrateKbps: Double?
    let rustDeskReady: Bool
    let remoteGrantedPermissions: UInt16
    let hasSidecar: Bool
    let canSendRustDeskFiles: Bool
    let remoteDisplays: [RemoteDisplayDescriptor]
    let activeDisplayIndex: UInt32

    @Binding var activeResolution: CaptureResolutionPreset
    @Binding var activeTargetFps: Int
    @Binding var activeBitrateKbps: UInt32
    @Binding var filterMode: CaptureFilterMode
    @Binding var showQualityPanel: Bool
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
    @State private var collapseTask: Task<Void, Never>?

    private var healthColor: Color {
        if presentedFrames == 0 { return CcPalette.warning }
        if measuredRenderFps >= 25 { return CcPalette.overlayLiveDot }
        return CcPalette.warning
    }

    private var compactLatencyText: String {
        if let rustDeskRttMs, rustDeskRttMs > 0 { return String(format: "%.0f ms", rustDeskRttMs) }
        if let timing = liveTiming, timing.samples > 0 {
            let totalUs = timing.recv_to_assembly.p50 + timing.decode.p50 + timing.render.p50
            return "\(MediaTimingSnapshotDTO.formatUsAsMs(totalUs)) ms"
        }
        return isLocalMacLoopback ? "0 ms" : "— ms"
    }

    private var compactBitrateText: String {
        let kbps = (rustDeskBitrateKbps ?? 0) > 0 ? rustDeskBitrateKbps! : Double(activeBitrateKbps)
        return String(format: "%.0f Mbps", max(1, kbps / 1000.0))
    }

    private var collapsedSummaryText: String {
        "\(compactLatencyText) · \(Int(measuredRenderFps.rounded())) Hz · \(compactBitrateText)"
    }

    private var routeLabel: String {
        if isLocalMacLoopback { return "本机" }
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
            if usesRustDesk { return "等待连接" }
            return activeRoute == .l1DirectUdp ? "直连 · 加密" : "中转 · 加密"
        }
    }

    var body: some View {
        capsuleContainer
            .padding(.top, 14)
            .padding(.horizontal, CcSpace.s3)
            .onHover { hovering in
                isHovering = hovering
                if hovering {
                    collapseTask?.cancel()
                    collapseTask = nil
                    isDimmed = false
                    if !isExpanded {
                        withAnimation(reduceMotion ? nil : CcMotion.easeFast) {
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

    @ViewBuilder
    private var capsuleContent: some View {
        if isExpanded { expandedDock } else { collapsedPill }
    }

    private func scheduleAutoCollapse() {
        collapseTask?.cancel()
        collapseTask = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(2200))
            guard !Task.isCancelled, !isHovering else { return }
            withAnimation(reduceMotion ? nil : CcMotion.easeBase) {
                isExpanded = false
                isDimmed = true
            }
        }
    }

    private var collapsedPill: some View {
        Button {
            collapseTask?.cancel()
            isDimmed = false
            withAnimation(reduceMotion ? nil : CcMotion.easeBase) {
                isExpanded = true
            }
            if !isHovering { scheduleAutoCollapse() }
        } label: {
            HStack(spacing: CcSpace.s2) {
                CcStatusDot(color: healthColor)
                Text(deviceName)
                    .font(CcType.footnoteMedium)
                    .foregroundStyle(CcPalette.overlayText)
                    .lineLimit(1)
                Text(collapsedSummaryText)
                    .font(CcType.footnote.monospacedDigit())
                    .foregroundStyle(CcPalette.overlayMuted)
                    .lineLimit(1)
                Image(systemName: KfrIcon.chevronDown.rawValue)
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(CcPalette.overlayMuted)
            }
            .padding(.horizontal, CcSpace.s3)
            .frame(height: 30)
            .modifier(CcGlassSurface(
                shape: Capsule(),
                tint: CcPalette.overlayBg,
                interactive: true,
                dark: true
            ))
        }
        .buttonStyle(.plain)
        .opacity(isDimmed ? 0.65 : 1.0)
        .accessibilityLabel("展开远控控制栏，\(deviceName) \(collapsedSummaryText)")
    }

    private var expandedDock: some View {
        HStack(spacing: CcSpace.s1) {
            Button {
                collapseTask?.cancel()
                withAnimation(reduceMotion ? nil : CcMotion.easeFast) {
                    isExpanded = false
                }
            } label: {
                HStack(spacing: 6) {
                    CcStatusDot(color: healthColor)
                    Text(deviceName)
                        .font(CcType.footnoteMedium)
                        .foregroundStyle(CcPalette.overlayText)
                        .lineLimit(1)
                        .frame(maxWidth: 140)
                    Text("\(collapsedSummaryText) · \(routeLabel)")
                        .font(CcType.footnote.monospacedDigit())
                        .foregroundStyle(CcPalette.overlayMuted)
                        .lineLimit(1)
                }
                .padding(.horizontal, 9)
                .frame(height: 28)
            }
            .buttonStyle(.plain)
            .help("点击收起控制栏")

            capsuleDivider

            if isLocalMacLoopback {
                localLoopbackControls
            } else {
                remoteControls
            }

            capsuleDivider

            Button(action: onDisconnect) {
                HStack(spacing: 5) {
                    Image(systemName: KfrIcon.disconnect.rawValue)
                        .font(.system(size: 13))
                    Text("断开")
                        .font(CcType.footnoteMedium)
                }
                .foregroundStyle(.white)
                .padding(.horizontal, 12)
                .frame(height: 28)
                .background(CcPalette.overlayDanger, in: Capsule())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("断开远控连接")
        }
        .padding(5)
        .modifier(CcGlassSurface(
            shape: Capsule(),
            tint: CcPalette.overlayBg,
            dark: true
        ))
    }

    @ViewBuilder
    private var remoteControls: some View {
        // 显示器切换
        if remoteDisplays.count <= 1 {
            capsuleButton(
                title: "屏 1",
                icon: .monitor,
                active: false,
                help: "当前显示器"
            ) {
                onSelectDisplay(remoteDisplays.first?.index ?? 0)
            }
            .disabled(remoteDisplays.isEmpty)
        } else {
            Menu {
                ForEach(Array(remoteDisplays.enumerated()), id: \.element.id) { idx, disp in
                    Button {
                        onSelectDisplay(disp.index)
                    } label: {
                        if disp.index == activeDisplayIndex {
                            Label("屏 \(idx + 1) (\(disp.width)×\(disp.height))", systemImage: KfrIcon.check.rawValue)
                        } else {
                            Text("屏 \(idx + 1) (\(disp.width)×\(disp.height))")
                        }
                    }
                }
            } label: {
                capsuleMenuLabel(title: "屏 \(activeDisplayIndex + 1)", icon: .monitor)
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
            .help("切换远端显示器")
        }

        // 目标帧率与画质
        Menu {
            ForEach(StreamFpsPreset.remotePresets) { preset in
                Button {
                    onSelectPreset(preset.fps, preset.bitrateKbps)
                } label: {
                    if activeTargetFps == preset.fps {
                        Label("\(preset.fps) FPS", systemImage: KfrIcon.check.rawValue)
                    } else {
                        Text("\(preset.fps) FPS")
                    }
                }
            }
            if !usesRustDesk {
                Divider()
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
                            Label(label, systemImage: KfrIcon.check.rawValue)
                        } else {
                            Text(label)
                        }
                    }
                }
            }
        } label: {
            capsuleMenuLabel(title: "\(activeTargetFps) Hz", icon: nil)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .disabled(usesRustDesk && !rustDeskReady)
        .help("调整帧率与码率")

        // 控制 / 仅观看模式
        let viewing = input.isViewOnly || !input.canControl
        capsuleIconButton(
            icon: viewing ? .viewOnly : .cursor,
            label: viewing ? "仅观看模式（点击切换控制）" : "控制模式（点击切换仅观看）",
            active: viewing
        ) {
            input.setViewOnly(!input.isViewOnly)
        }
        .disabled(!input.canControl)

        // 键盘映射
        Menu {
            StreamKeyboardControls(settings: $keyboardSettings)
        } label: {
            capsuleIconMenuLabel(icon: .keyboard, active: keyboardSettings.systemShortcutPassthrough)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .help("键盘映射")
        .accessibilityLabel("键盘映射")

        // 剪贴板同步
        capsuleIconButton(
            icon: .clipboard,
            label: clipboardSyncEnabled ? "剪贴板同步已开启" : "剪贴板同步已关闭",
            active: clipboardSyncEnabled,
            action: onToggleClipboardSync
        )

        // 文件传输
        capsuleIconButton(
            icon: .fileTransfer,
            label: "发送或管理文件",
            active: false,
            action: onOpenFileTransfer
        )
        .disabled(usesRustDesk ? !canSendRustDeskFiles : (!hasSidecar || remoteGrantedPermissions & HostPermission.fileTransfer.rawValue == 0))

        // 全屏
        capsuleIconButton(
            icon: .fullscreen,
            label: "进入 / 退出全屏",
            active: false,
            action: onToggleFullscreen
        )

        // 更多
        Menu {
            Button {
                showQualityPanel.toggle()
            } label: {
                Label(showQualityPanel ? "隐藏连接质量面板" : "显示连接质量面板", systemImage: KfrIcon.activity.rawValue)
            }

            Divider()

            Button(action: onTogglePrivacy) {
                Label(remotePrivacyEnabled ? "关闭远端隐私屏" : "开启远端隐私屏", systemImage: KfrIcon.viewHidden.rawValue)
            }
            .disabled(usesRustDesk ? !(rustDeskReady && input.acceptsInput) : remoteGrantedPermissions & HostPermission.privacyMode.rawValue == 0)

            Button(action: onToggleRemoteAudio) {
                Label(remoteAudioEnabled ? "静音远端声音" : "开启远端声音", systemImage: remoteAudioEnabled ? KfrIcon.speaker.rawValue : KfrIcon.speakerSlash.rawValue)
            }
            .disabled(usesRustDesk ? !rustDeskReady : remoteGrantedPermissions & HostPermission.audio.rawValue == 0)

            Button(action: onToggleLocalMute) {
                Label("本机播放静音", systemImage: localAudioMuted ? KfrIcon.check.rawValue : KfrIcon.speakerSlash.rawValue)
            }

            Divider()

            Menu("系统快捷键") {
                Button("发送 Ctrl+Alt+Del (SAS)") { onSendKeyChord(.sas) }
                Button("发送 Win / Command") { onSendKeyChord(.winOrCmd) }
                Button("发送 Alt+Tab") { onSendKeyChord(.altTab) }
                Button("远端锁屏") { onSendKeyChord(.lockScreen) }
            }
            .disabled(!input.acceptsInput)

            if !usesRustDesk {
                Button(action: onToggleVirtualDisplay) {
                    Label(remoteVirtualDisplayEnabled ? "关闭虚拟显示器" : "开启虚拟显示器", systemImage: KfrIcon.monitor.rawValue)
                }
                Button("刷新关键帧", systemImage: KfrIcon.refresh.rawValue, action: onRefreshKeyframe)
                Button("远程终端", systemImage: KfrIcon.terminal.rawValue, action: onOpenTerminal)
                    .disabled(!hasSidecar || !input.acceptsInput)
                Button("端口映射", systemImage: KfrIcon.portForward.rawValue, action: onOpenPortForward)
                    .disabled(!hasSidecar || remoteGrantedPermissions & HostPermission.portForward.rawValue == 0)
            }

            Divider()

            Button {
                syncRemoteCursorShape.toggle()
            } label: {
                Label("同步远端光标形态", systemImage: syncRemoteCursorShape ? KfrIcon.check.rawValue : KfrIcon.cursor.rawValue)
            }
        } label: {
            capsuleIconMenuLabel(icon: .more, active: showQualityPanel || remotePrivacyEnabled)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .help("更多远控选项")
        .accessibilityLabel("更多远控选项")
    }

    @ViewBuilder
    private var localLoopbackControls: some View {
        capsuleButton(
            title: "连接质量",
            icon: .activity,
            active: showQualityPanel
        ) {
            showQualityPanel.toggle()
        }

        capsuleButton(
            title: filterMode.shortLabel,
            icon: .monitor,
            active: false
        ) {
            filterMode = (filterMode == .fastDisplayDirect) ? .sckWindowFilter : .fastDisplayDirect
        }

        Menu {
            ForEach(CaptureResolutionPreset.allCases) { preset in
                Button {
                    activeResolution = preset
                } label: {
                    if activeResolution == preset {
                        Label(preset.displayName, systemImage: KfrIcon.check.rawValue)
                    } else {
                        Text(preset.displayName)
                    }
                }
            }
        } label: {
            capsuleMenuLabel(title: activeResolution.displayName, icon: nil)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()

        Menu {
            ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                Button {
                    activeTargetFps = fps
                } label: {
                    if activeTargetFps == fps {
                        Label("\(fps) FPS", systemImage: KfrIcon.check.rawValue)
                    } else {
                        Text("\(fps) FPS")
                    }
                }
            }
        } label: {
            capsuleMenuLabel(title: "\(activeTargetFps) Hz", icon: nil)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()

        capsuleIconButton(
            icon: .fullscreen,
            label: "进入 / 退出全屏",
            active: false,
            action: onToggleFullscreen
        )
    }

    private var capsuleDivider: some View {
        Rectangle()
            .fill(Color.white.opacity(0.18))
            .frame(width: 1, height: 16)
            .padding(.horizontal, 2)
    }

    private func capsuleButton(
        title: String,
        icon: KfrIcon,
        active: Bool,
        help: String? = nil,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 5) {
                Image(systemName: icon.rawValue)
                    .font(.system(size: 13))
                Text(title)
                    .font(CcType.footnoteMedium.monospacedDigit())
            }
            .foregroundStyle(CcPalette.overlayText)
            .padding(.horizontal, 9)
            .frame(height: 28)
            .background(active ? CcPalette.accent : CcPalette.overlayBtn, in: Capsule())
        }
        .buttonStyle(.plain)
        .help(help ?? title)
    }

    private func capsuleIconButton(
        icon: KfrIcon,
        label: String,
        active: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: icon.rawValue)
                .font(.system(size: 13.5))
                .foregroundStyle(CcPalette.overlayText)
                .frame(width: 28, height: 28)
                .background(active ? CcPalette.accent : Color.clear, in: Capsule())
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .help(label)
        .accessibilityLabel(label)
    }

    private func capsuleMenuLabel(title: String, icon: KfrIcon?) -> some View {
        HStack(spacing: 5) {
            if let icon {
                Image(systemName: icon.rawValue)
                    .font(.system(size: 13))
            }
            Text(title)
                .font(CcType.footnoteMedium.monospacedDigit())
        }
        .foregroundStyle(CcPalette.overlayText)
        .padding(.horizontal, 9)
        .frame(height: 28)
        .background(CcPalette.overlayBtn, in: Capsule())
    }

    private func capsuleIconMenuLabel(icon: KfrIcon, active: Bool) -> some View {
        Image(systemName: icon.rawValue)
            .font(.system(size: 13.5))
            .foregroundStyle(CcPalette.overlayText)
            .frame(width: 28, height: 28)
            .background(active ? CcPalette.accent : Color.clear, in: Capsule())
            .contentShape(Capsule())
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
        VStack(spacing: CcSpace.s3) {
            ProgressView()
                .controlSize(.regular)
            Text(statusText)
                .font(CcType.callout)
                .foregroundStyle(CcPalette.textPrimary)
            if showNoFrameTimeoutHint {
                Text(
                    isLocalMacLoopback
                        ? "已收到采集帧：\(submittedFrameCount) · 已渲染帧：\(presentedFrames)。若桌面完全静止可移动鼠标触发刷新。"
                        : "正在等待远端 (\(deviceName)) 推送画面首帧，请确认对方设备处于唤醒与在线状态。"
                )
                .font(CcType.footnote.monospacedDigit())
                .foregroundStyle(CcPalette.textSecondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 420)
                Button("重新连接画面", action: onRetry)
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
            }
        }
        .padding(CcSpace.s6)
        .modifier(CcCardModifier(radius: CcRadius.panel, elevatedShadow: true))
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
        VStack(spacing: CcSpace.s4) {
            Image(systemName: icon)
                .font(.system(size: 36, weight: .light))
                .foregroundStyle(accent)
            Text(title)
                .font(CcType.title2)
                .foregroundStyle(CcPalette.textPrimary)
            Text(message)
                .font(CcType.body)
                .foregroundStyle(CcPalette.textSecondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 440)

            HStack(spacing: CcSpace.s2) {
                if isLocalMacLoopback {
                    Button("前往系统设置授权", action: onRequestPermission)
                        .buttonStyle(KfrActionButtonStyle(variant: .primary))
                }
                Button("重试连接", action: onRetry)
                    .buttonStyle(KfrActionButtonStyle(variant: isLocalMacLoopback ? .secondary : .primary))
            }
        }
        .padding(CcSpace.s6)
        .modifier(CcCardModifier(radius: CcRadius.panel, elevatedShadow: true))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
