// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 串流顶部悬浮玻璃胶囊控制栏，严格引用 CcPalette.overlay* 与 KfrIcon。

import SwiftUI

enum StreamKeyChord: String, CaseIterable {
    case sas
    case winOrCmd
    case altTab
    case lockScreen
}


struct StreamFloatingCapsuleBar: View {
    let isFullScreen: Bool
    let deviceName: String
    let devicePlatform: DevicePlatform
    let isLocalMacLoopback: Bool
    let routeLabel: String
    let measuredRenderFps: Double
    let presentedFrames: Int
    let rustDeskRttMs: Double?
    let rustDeskBitrateKbps: Double?
    let rustDeskReady: Bool
    var capabilities: KfrRdSessionCapabilities = .rustdeskDefault
    let canSendRustDeskFiles: Bool
    let canOpenTerminal: Bool
    let remoteDisplays: [RemoteDisplayDescriptor]
    let activeDisplayIndex: UInt32

    @Binding var activeResolution: CaptureResolutionPreset
    @Binding var activeTargetFps: Int
    @Binding var activeStreamPreset: StreamPreset
    @Binding var filterMode: CaptureFilterMode
    @Binding var showQualityPanel: Bool
    let qualityPanel: StreamConnectionQualityPanel
    @Binding var remotePrivacyEnabled: Bool
    let audioMute: StreamAudioMuteState
    let canUpdateAudioMute: Bool
    let clipboardSyncEnabled: Bool
    let relativeMouseLocked: Bool
    let canLockRelativeMouse: Bool
    let input: StreamInputRouter
    @Binding var keyboardSettings: StreamKeyboardSettings
    @Binding var syncRemoteCursorShape: Bool

    let onSelectDisplay: (UInt32) -> Void
    let onSelectPreset: (Int) -> Void
    let onSelectStreamPreset: (StreamPreset) -> Void
    let onTogglePrivacy: () -> Void
    let onToggleRemoteAudio: () -> Void
    let onToggleLocalMute: () -> Void
    let onToggleClipboardSync: () -> Void
    let onToggleRelativeMouseLock: () -> Void
    let onToggleViewOnly: () -> Void
    let onSendKeyChord: (StreamKeyChord) -> Void
    let onOpenFileTransfer: () -> Void
    let onOpenTerminal: () -> Void
    let onToggleFullscreen: () -> Void
    let onDisconnect: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Namespace private var capsuleGlassNamespace
    @State private var isExpanded = false
    @State private var isHovering = false
    @State private var isDimmed = false
    @State private var isTucked = false
    @State private var dockOffset: CGFloat = 0
    @State private var dockWidth: CGFloat = 0
    @State private var barWidth: CGFloat = 0
    @GestureState private var dragOffset: CGFloat = 0
    @State private var hoverTask: Task<Void, Never>?
    @State private var collapseTask: Task<Void, Never>?

    private var healthColor: Color {
        if presentedFrames == 0 { return CcPalette.warning }
        if measuredRenderFps >= 25 { return CcPalette.overlayLiveDot }
        return CcPalette.warning
    }

    private var compactLatencyText: String {
        if let rustDeskRttMs, rustDeskRttMs > 0 { return String(format: "%.0f ms", rustDeskRttMs) }
        return isLocalMacLoopback ? "0 ms" : "— ms"
    }

    private var compactBitrateText: String {
        guard let rustDeskBitrateKbps, rustDeskBitrateKbps > 0 else { return "— Mbps" }
        return String(format: "%.1f Mbps", rustDeskBitrateKbps / 1000.0)
    }

    private var collapsedSummaryText: String {
        "\(compactLatencyText) · \(Int(measuredRenderFps.rounded())) Hz · \(compactBitrateText)"
    }


    var body: some View {
        if isFullScreen {
            floatingBar
        } else {
            StreamSessionTopBar(deviceName: deviceName, healthColor: healthColor,
                                qualityBadge: qualityBadge) {
                if isLocalMacLoopback {
                    localLoopbackControls
                } else {
                    remoteControls
                }
                disconnectButton
            }
        }
    }

    private var floatingBar: some View {
        Group {
            if isTucked { edgeTab } else { capsuleContainer }
        }
            .onGeometryChange(for: CGFloat.self, of: { $0.size.width }) { dockWidth = $0 }
            .onHover { hovering in
                isHovering = hovering
                hoverTask?.cancel()
                hoverTask = nil
                guard !isTucked else { return }
                if hovering {
                    collapseTask?.cancel()
                    isDimmed = false
                    if !isExpanded {
                        hoverTask = Task { @MainActor in
                            try? await Task.sleep(for: .milliseconds(300))
                            guard !Task.isCancelled, isHovering, !isTucked, dragOffset == 0 else { return }
                            expand()
                        }
                    }
                } else {
                    scheduleAutoCollapse()
                }
            }
            .onAppear(perform: scheduleAutoCollapse)
            .onChange(of: showQualityPanel) { _, isOpen in
                if isOpen {
                    collapseTask?.cancel()
                } else if !isHovering {
                    scheduleAutoCollapse()
                }
            }
            .onDisappear {
                hoverTask?.cancel()
                hoverTask = nil
                collapseTask?.cancel()
                collapseTask = nil
                isHovering = false
            }
            .padding(.top, isTucked ? 0 : 14)
            .offset(x: clampedOffset(clampedOffset(dockOffset) + dragOffset))
            .frame(maxWidth: .infinity)
            .onGeometryChange(for: CGFloat.self, of: { $0.size.width }) { barWidth = $0 }
    }

    private func clampedOffset(_ offset: CGFloat) -> CGFloat {
        let limit = max(0, (barWidth - dockWidth) / 2 - CcSpace.s3)
        return min(limit, max(-limit, offset))
    }

    private func expand() {
        hoverTask?.cancel()
        collapseTask?.cancel()
        isDimmed = false
        withAnimation(reduceMotion ? nil : CcMotion.easeFast) {
            isTucked = false
            isExpanded = true
        }
        if !isHovering { scheduleAutoCollapse() }
    }

    private var dragHandle: some View {
        Image(systemName: "line.3.horizontal")
            .font(.system(size: 9, weight: .semibold))
            .foregroundStyle(CcPalette.overlayMuted)
            .frame(width: 20, height: 28)
            .contentShape(Rectangle())
            .gesture(DragGesture(coordinateSpace: .global)
                .updating($dragOffset) { value, offset, _ in offset = value.translation.width }
                .onChanged { _ in hoverTask?.cancel() }
                .onEnded { value in dockOffset = clampedOffset(clampedOffset(dockOffset) + value.translation.width) })
            .help("拖动控制栏")
    }

    private var edgeTab: some View {
        Button(action: expand) {
            Image(systemName: KfrIcon.chevronDown.rawValue)
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(CcPalette.overlayText)
                .frame(width: 32, height: 14)
                .background(CcPalette.overlayBg, in: Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("显示远控控制栏")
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
            guard !Task.isCancelled, !isHovering, !showQualityPanel else { return }
            withAnimation(reduceMotion ? nil : CcMotion.easeBase) {
                isExpanded = false
                isDimmed = true
            }
        }
    }

    private var collapsedPill: some View {
        HStack(spacing: 0) {
            dragHandle
            Button(action: expand) {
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
                .padding(.trailing, CcSpace.s3)
                .frame(height: 30)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("展开远控控制栏，\(deviceName) \(collapsedSummaryText)")
        }
        .modifier(CcGlassSurface(shape: Capsule(), tint: CcPalette.overlayBg, interactive: true, dark: true))
        .opacity(isDimmed ? 0.65 : 1.0)
    }

    private var expandedDock: some View {
        HStack(spacing: CcSpace.s1) {
            dragHandle
            Button {
                hoverTask?.cancel()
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
                    Text(collapsedSummaryText)
                        .font(CcType.footnote.monospacedDigit())
                        .foregroundStyle(CcPalette.overlayMuted)
                        .lineLimit(1)
                }
                .padding(.horizontal, 9)
                .frame(height: 28)
            }
            .buttonStyle(.plain)
            .help("点击收起控制栏")

            qualityBadge
            capsuleDivider

            if isLocalMacLoopback {
                localLoopbackControls
            } else {
                remoteControls
            }

            capsuleDivider

            Button {
                hoverTask?.cancel()
                collapseTask?.cancel()
                dockOffset = clampedOffset(dockOffset)
                withAnimation(reduceMotion ? nil : CcMotion.easeFast) {
                    isExpanded = false
                    isTucked = true
                }
            } label: {
                Image(systemName: "chevron.up")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(CcPalette.overlayText)
                    .frame(width: 28, height: 28)
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .help("隐藏控制栏")
            .accessibilityLabel("隐藏控制栏")

            disconnectButton
        }
        .padding(5)
        .modifier(CcGlassSurface(
            shape: Capsule(),
            tint: CcPalette.overlayBg,
            dark: true
        ))
    }

    private var disconnectButton: some View {
        Button(action: onDisconnect) {
            Label("断开", systemImage: KfrIcon.disconnect.rawValue)
                .font(CcType.footnoteMedium)
                .foregroundStyle(.white)
                .padding(.horizontal, 12)
                .frame(height: 28)
                .background(CcPalette.overlayDanger, in: Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("断开远控连接")
    }

    private var qualityBadge: StreamQualityBadge {
        StreamQualityBadge(label: routeLabel, showQualityPanel: $showQualityPanel, qualityPanel: qualityPanel)
    }

    @ViewBuilder
    private var remoteControls: some View {
        if isFullScreen {
            floatingDisplaySelector
        } else if remoteDisplays.count > 1 {
            displayTabs
        }

        streamPresetMenu
        remoteSessionControls
    }

    @ViewBuilder
    private var floatingDisplaySelector: some View {
        if remoteDisplays.count > 1 {
            Menu {
                ForEach(Array(remoteDisplays.enumerated()), id: \.element.id) { idx, disp in
                    let hz = disp.refreshRateHz > 0 ? disp.refreshRateHz : Int(disp.refresh_hz)
                    let virtualTag = disp.isVirtual ? " · 虚拟屏" : ""
                    let title = "屏 \(idx + 1) (\(disp.width)×\(disp.height) · \(hz)Hz\(virtualTag))"
                    Button {
                        onSelectDisplay(disp.index)
                    } label: {
                        if disp.index == activeDisplayIndex {
                            Label(title, systemImage: KfrIcon.check.rawValue)
                        } else {
                            Text(title)
                        }
                    }
                    .disabled(disp.index == activeDisplayIndex || !capabilities.liveDisplaySwitch)
                }
            } label: {
                capsuleMenuLabel(title: "屏 \(activeDisplayIndex + 1)", icon: .monitor)
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
            .disabled(!rustDeskReady || !capabilities.liveDisplaySwitch)
            .help(capabilities.liveDisplaySwitch ? "切换远端显示器" : "当前串流引擎不支持实时切换显示器")
        }

    }

    private var displayTabs: some View {
        ScrollView(.horizontal) {
            HStack(spacing: 2) {
                ForEach(remoteDisplays) { display in
                    let selected = display.index == activeDisplayIndex
                    Button {
                        onSelectDisplay(display.index)
                    } label: {
                        Text("屏 \(Int(display.index) + 1)")
                            .font(CcType.footnoteMedium)
                            .foregroundStyle(CcPalette.overlayText)
                            .frame(width: 42, height: 24)
                            .background(selected ? CcPalette.accent : CcPalette.overlayBtn, in: Capsule())
                    }
                    .buttonStyle(.plain)
                    .disabled(selected || !capabilities.liveDisplaySwitch)
                    .help(capabilities.liveDisplaySwitch ? display.label : "当前串流引擎不支持实时切换显示器")
                    .accessibilityAddTraits(selected ? .isSelected : [])
                }
            }
        }
        .scrollIndicators(.hidden)
        .disabled(!rustDeskReady || !capabilities.liveDisplaySwitch)
        .frame(width: min(174, CGFloat(remoteDisplays.count) * 44 - 2), height: 24)
        .accessibilityLabel(capabilities.liveDisplaySwitch ? "切换远端显示器" : "切换远端显示器（当前引擎不支持）")
    }

    private var streamPresetMenu: some View {
        let suffix = capabilities.liveFpsSwitch ? "" : "（重连生效）"
        return Menu {
            ForEach(StreamPreset.allCases) { preset in
                let label = "\(preset.displayName)\(suffix)"
                Button {
                    onSelectStreamPreset(preset)
                } label: {
                    if activeStreamPreset == preset {
                        Label(label, systemImage: KfrIcon.check.rawValue)
                    } else {
                        Text(label)
                    }
                }
            }
        } label: {
            capsuleMenuLabel(title: activeStreamPreset.shortLabel, icon: nil)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .disabled(!rustDeskReady)
        .help(capabilities.liveFpsSwitch ? "切换帧率与画质档位" : "切换帧率与画质档位（当前引擎需重连生效）")
    }

    @ViewBuilder
    private var remoteSessionControls: some View {
        // 控制 / 仅观看模式
        let viewing = input.isViewOnly || !input.canControl
        capsuleIconButton(
            icon: viewing ? .viewOnly : .cursor,
            label: viewing ? "仅观看模式（点击切换控制）" : "控制模式（点击切换仅观看）",
            active: viewing,
            action: onToggleViewOnly
        )
        .disabled(!input.canControl)

        // 键盘映射
        Menu {
            StreamKeyboardControls(settings: $keyboardSettings)
            Toggle("反转滚动方向", isOn: $keyboardSettings.naturalScroll)
        } label: {
            capsuleIconMenuLabel(icon: .keyboard, active: keyboardSettings.systemShortcutPassthrough)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .help("键盘映射")
        .accessibilityLabel("键盘映射")

        // 剪贴板同步
        let clipboardLabel = if !capabilities.clipboard {
            "剪贴板同步（当前引擎不支持）"
        } else if clipboardSyncEnabled {
            "剪贴板同步已开启"
        } else {
            "剪贴板同步已关闭"
        }
        capsuleIconButton(
            icon: .clipboard,
            label: clipboardLabel,
            active: capabilities.clipboard && clipboardSyncEnabled,
            action: onToggleClipboardSync
        )
        .disabled(!rustDeskReady || !input.acceptsInput || !capabilities.clipboard)

        // 文件传输
        capsuleIconButton(
            icon: .fileTransfer,
            label: "发送或管理文件",
            active: false,
            action: onOpenFileTransfer
        )
        .disabled(!canSendRustDeskFiles)
        .help("连接后可使用双栏文件传输")

        // 全屏
        capsuleIconButton(
            icon: .fullscreen,
            label: "进入 / 退出全屏",
            active: false,
            action: onToggleFullscreen
        )

        // 更多
        Menu {
            if devicePlatform == .windows || devicePlatform == .macos {
                let privacyTitle = if !capabilities.livePrivacyMode {
                    "远端隐私屏（当前引擎不支持）"
                } else {
                    remotePrivacyEnabled ? "关闭远端隐私屏" : "开启远端隐私屏"
                }
                Button(action: onTogglePrivacy) {
                    Label(privacyTitle, systemImage: KfrIcon.viewHidden.rawValue)
                }
                .disabled(!(rustDeskReady && input.acceptsInput && capabilities.livePrivacyMode))
                .help(capabilities.livePrivacyMode ? "遮挡远端物理屏幕并静音" : "当前串流引擎不支持实时切换远端隐私屏")
            }

            Button(action: onToggleRemoteAudio) {
                Label(audioMute.remoteAudioEnabled ? "关闭远端音频" : "开启远端音频",
                      systemImage: audioMute.remoteAudioEnabled ? KfrIcon.speaker.rawValue : KfrIcon.speakerSlash.rawValue)
            }
            .disabled(!canUpdateAudioMute)

            Button(action: onToggleLocalMute) {
                Label(audioMute.localAudioMuted ? "取消本机播放静音" : "静音本机播放",
                      systemImage: audioMute.localAudioMuted ? KfrIcon.check.rawValue : KfrIcon.speakerSlash.rawValue)
            }
            .disabled(!canUpdateAudioMute)

            Divider()

            Menu("系统快捷键") {
                if devicePlatform == .windows {
                    Button(capabilities.sas ? "发送 Ctrl+Alt+Del (SAS)" : "发送 Ctrl+Alt+Del（当前引擎不支持）") {
                        onSendKeyChord(.sas)
                    }
                    .disabled(!capabilities.sas)
                    .help(capabilities.sas ? "向远端 Windows 发送 Ctrl+Alt+Del" : "当前串流引擎不支持发送 Ctrl+Alt+Del")
                }
                Button("发送 Win / Command") { onSendKeyChord(.winOrCmd) }
                Button("发送 Alt+Tab") { onSendKeyChord(.altTab) }
                if devicePlatform == .windows || devicePlatform == .macos {
                    Button("远端锁屏") { onSendKeyChord(.lockScreen) }
                }
            }
            .disabled(!input.acceptsInput)

            Button("远程终端", systemImage: KfrIcon.terminal.rawValue, action: onOpenTerminal)
                .disabled(!canOpenTerminal)

            Divider()

            Button(action: onToggleRelativeMouseLock) {
                Label(relativeMouseLocked ? "释放相对鼠标" : "锁定相对鼠标", systemImage: KfrIcon.cursor.rawValue)
            }
            .keyboardShortcut("l", modifiers: [.control, .option])
            .disabled(!relativeMouseLocked && !canLockRelativeMouse)

            Button {
                syncRemoteCursorShape.toggle()
            } label: {
                Label("同步远端光标形态", systemImage: syncRemoteCursorShape ? KfrIcon.check.rawValue : KfrIcon.cursor.rawValue)
            }
        } label: {
            capsuleIconMenuLabel(icon: .more, active: remotePrivacyEnabled || relativeMouseLocked)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .help("更多远控选项")
        .accessibilityLabel("更多远控选项")
    }

    @ViewBuilder
    private var localLoopbackControls: some View {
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

struct StreamSessionTopBar<Controls: View>: View {
    let deviceName: String
    let healthColor: Color
    let qualityBadge: StreamQualityBadge
    @ViewBuilder let controls: Controls

    var body: some View {
        HStack(spacing: 8) {
            CcStatusDot(color: healthColor)
                .accessibilityHidden(true)
            Text(deviceName)
                .font(CcType.footnoteMedium)
                .foregroundStyle(CcPalette.overlayText)
                .lineLimit(1)
                .help(deviceName)
            qualityBadge
            if #available(macOS 15.0, *) {
                Rectangle()
                    .fill(.clear)
                    .contentShape(Rectangle())
                    .gesture(WindowDragGesture())
                    .accessibilityHidden(true)
            } else {
                Spacer(minLength: 0)
            }
            HStack(spacing: CcSpace.s1) { controls }
                .fixedSize(horizontal: true, vertical: false)
        }
        .padding(.leading, 76)
        .padding(.trailing, 8)
        .frame(height: 34)
        .background(Color(srgbHex: 0x141418))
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
    var errorCode: String? = nil
    var errorDetail: String? = nil
    var diagnosticReport: String? = nil
    var verboseMode: Bool = false
    let icon: String
    let accent: Color
    let onRequestPermission: () -> Void
    let onRetry: () -> Void

    @State private var copiedFeedback = false

    private var copyablePayload: String? {
        if let diagnosticReport, !diagnosticReport.isEmpty {
            return diagnosticReport
        }
        if let errorDetail, !errorDetail.isEmpty {
            let code = errorCode ?? "KFR-CONN-1000"
            return "Error Code: \(code)\nSummary: \(message)\nDetail: \(errorDetail)"
        }
        return nil
    }

    var body: some View {
        VStack(spacing: CcSpace.s4) {
            Image(systemName: icon)
                .font(.system(size: 36, weight: .light))
                .foregroundStyle(accent)
            Text(title)
                .font(CcType.title2)
                .foregroundStyle(CcPalette.textPrimary)
            if let errorCode, !errorCode.isEmpty {
                Text("错误码：\(errorCode)")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(CcPalette.textTertiary)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 3)
                    .background(CcPalette.bgSubtle, in: Capsule())
            }
            Text(message)
                .font(CcType.body)
                .foregroundStyle(CcPalette.textSecondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 460)

            if verboseMode, let detailText = (diagnosticReport?.isEmpty == false ? diagnosticReport : errorDetail) {
                ScrollView {
                    Text(detailText)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(CcPalette.textSecondary)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxWidth: 540, maxHeight: 170)
                .padding(10)
                .background(CcPalette.bgSubtle, in: RoundedRectangle(cornerRadius: CcRadius.control, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: CcRadius.control, style: .continuous)
                        .strokeBorder(CcPalette.borderHairline, lineWidth: 0.5)
                )
            }

            HStack(spacing: CcSpace.s2) {
                if isLocalMacLoopback {
                    Button("前往系统设置授权", action: onRequestPermission)
                        .buttonStyle(KfrActionButtonStyle(variant: .primary))
                }
                if let payload = copyablePayload {
                    Button(copiedFeedback ? "已复制诊断信息" : "复制诊断信息") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(payload, forType: .string)
                        copiedFeedback = true
                        Task { @MainActor in
                            try? await Task.sleep(for: .seconds(2))
                            copiedFeedback = false
                        }
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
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
