// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Single-device Hero stage + sleek collapsible sidebar inspired by modern native desktop ergonomics.

import AppKit
import SwiftUI

private extension NSColor {
    /// Solid opaque adaptive sidebar surface (crisp `#F3F4F6` in Light Mode, `#212121` in Dark Mode),
    /// replacing `.underPageBackgroundColor` which renders as muddy `#999999` gray in Light Mode.
    static let kfrSidebarSurface = NSColor(name: nil) { appearance in
        if appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua {
            return NSColor(srgbRed: 0x21 / 255.0, green: 0x21 / 255.0, blue: 0x21 / 255.0, alpha: 1.0)
        }
        return NSColor(srgbRed: 0xF3 / 255.0, green: 0xF4 / 255.0, blue: 0xF6 / 255.0, alpha: 1.0)
    }
}

struct MainSidebarView: View {
    @Bindable var store: AppStore
    @Environment(\.openWindow) private var openWindow

    @State private var ownedExpanded = true
    @State private var sharedExpanded = true
    @State private var assistExpanded = true
    @State private var showQuickParamsPopover = false

    var body: some View {
        HStack(spacing: 0) {
            sidebar
                .frame(width: 244)
                .frame(maxHeight: .infinity)
                .background(Color(nsColor: .kfrSidebarSurface))
                .contentShape(Rectangle())

            Divider()
                .opacity(0.55)

            mainStage
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color(nsColor: .windowBackgroundColor))
                .contentShape(Rectangle())
        }
        .ignoresSafeArea(.container, edges: .top)
        .task {
            await store.bootstrap()
        }
        .onChange(of: store.settingsOpenRequestToken) { _, _ in
            openWindow(id: "settings")
        }
        .alert(
            "提示",
            isPresented: Binding(
                get: { store.alertMessage != nil },
                set: { if !$0 { store.alertMessage = nil } }
            )
        ) {
            Button("好", role: .cancel) { store.alertMessage = nil }
        } message: {
            Text(store.alertMessage ?? "")
        }
    }

    // MARK: - Left Sidebar

    private var sidebar: some View {
        VStack(spacing: 0) {
            // Breathing space for macOS traffic lights integrated into sidebar top.
            Spacer()
                .frame(height: 44)

            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    // Section 1: 我的设备
                    sidebarSection(title: "我的设备", icon: "macbook.and.iphone", isExpanded: $ownedExpanded) {
                        ForEach(store.ownedDevices) { device in
                            deviceSidebarRow(device)
                        }

                        sidebarActionRow(
                            title: "添加直连设备",
                            icon: "plus",
                            tint: Color.secondary,
                            isSelected: store.selectedDestination == .directDevices
                        ) {
                            store.selectedDestination = .directDevices
                        }

                        sidebarActionRow(
                            title: "全部设备",
                            icon: "square.grid.2x2.fill",
                            tint: Color.accentColor,
                            isSelected: store.selectedDestination == .allDevices
                        ) {
                            store.selectedDestination = .allDevices
                        }
                    }

                    // Section 2: 好友共享 (多租户 / 异号共享)
                    sidebarSection(title: "好友共享", icon: "person.2", isExpanded: $sharedExpanded) {
                        if store.sharedDevices.isEmpty {
                            Text("暂无好友共享设备")
                                .font(.caption)
                                .foregroundStyle(.tertiary)
                                .padding(.leading, 30)
                                .padding(.vertical, 4)
                        } else {
                            ForEach(store.sharedDevices) { device in
                                deviceSidebarRow(device)
                            }
                        }
                    }

                    // Section 3: 远程协助
                    sidebarSection(title: "远程协助", icon: "bolt.horizontal.circle", isExpanded: $assistExpanded) {
                        sidebarActionRow(
                            title: "发起或接受协助",
                            icon: "plus.app.fill",
                            tint: Color.blue,
                            isSelected: store.selectedDestination == .remoteAssist
                        ) {
                            store.selectedDestination = .remoteAssist
                        }

                        sidebarActionRow(
                            title: "权限与系统设置",
                            icon: "gearshape.fill",
                            tint: store.permissions.missingHostPermissionsCount > 0 ? Color.orange : Color.secondary,
                            isSelected: false
                        ) {
                            store.openSettings(
                                tab: store.permissions.missingHostPermissionsCount > 0 ? .permissions : .general
                            )
                        }
                    }
                }
                .padding(.horizontal, 12)
                .padding(.bottom, 20)
            }
        }
    }

    private func sidebarSection<Content: View>(
        title: String,
        icon: String,
        isExpanded: Binding<Bool>,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Button {
                withAnimation(.snappy(duration: 0.18)) {
                    isExpanded.wrappedValue.toggle()
                }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: icon)
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(.secondary)
                        .frame(width: 18)
                    Text(title)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.primary.opacity(0.88))
                    Spacer()
                    Image(systemName: isExpanded.wrappedValue ? "chevron.up" : "chevron.down")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(.tertiary)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .focusEffectDisabled()

            if isExpanded.wrappedValue {
                VStack(alignment: .leading, spacing: 2) {
                    content()
                }
            }
        }
    }

    private func deviceSidebarRow(_ device: DeviceItem) -> some View {
        let isSelected = store.selectedDestination == .device(device.id)
        let isActiveSession = store.activeSession?.device.id == device.id

        return Button {
            store.selectedDestination = .device(device.id)
        } label: {
            HStack(spacing: 9) {
                Circle()
                    .fill(device.isOnline ? Color.green : Color.clear)
                    .frame(width: 6, height: 6)

                PlatformBadgeIcon(platform: device.platform, isOnline: device.isOnline)

                Text(device.displayName)
                    .font(.system(size: 13.5, weight: isSelected ? .semibold : .regular))
                    .foregroundStyle(device.isOnline ? .primary : .secondary)
                    .lineLimit(1)

                Spacer(minLength: 4)

                if isActiveSession {
                    HStack(spacing: 3) {
                        Image(systemName: "dot.radiowaves.left.and.right")
                            .font(.system(size: 9, weight: .semibold))
                        Text("1")
                            .font(.system(size: 10, weight: .semibold).monospacedDigit())
                    }
                    .foregroundStyle(Color.accentColor)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color.accentColor.opacity(0.12), in: Capsule())
                    .overlay(Capsule().stroke(Color.accentColor.opacity(0.35), lineWidth: 0.7))
                } else if let perm = device.sharePermission {
                    Text(perm == .viewOnly ? "仅看" : "可控")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(.quaternary, in: Capsule())
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 7)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(isSelected ? Color.primary.opacity(0.08) : Color.clear)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
    }

    private func sidebarActionRow(
        title: String,
        icon: String,
        tint: Color,
        isSelected: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 9) {
                Spacer().frame(width: 6)
                Image(systemName: icon)
                    .font(.system(size: 14, weight: .medium))
                    .foregroundStyle(tint)
                    .frame(width: 22, height: 22)
                Text(title)
                    .font(.system(size: 13, weight: isSelected ? .semibold : .regular))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                Spacer()
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 7)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(isSelected ? Color.primary.opacity(0.08) : Color.clear)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
    }

    // MARK: - Right Main Stage

    @ViewBuilder
    private var mainStage: some View {
        VStack(spacing: 0) {
            topHeaderBar
            Divider().opacity(0.35)

            switch store.selectedDestination {
            case .device:
                if let device = store.selectedDevice {
                    deviceDetailStage(device)
                } else {
                    emptyStage
                }
            case .directDevices:
                DirectDevicesView(store: store)
            case .allDevices:
                DeviceGridView(
                    devices: store.allKnownDevices,
                    onRefresh: { Task { await store.syncFromServer() } },
                    onConnect: { device in
                        Task { await launchSession(device: device, viewOnly: false) }
                    }
                )
            case .remoteAssist:
                RemoteAssistView(store: store)
            case nil:
                emptyStage
            }
        }
    }

    private var topHeaderBar: some View {
        HStack(spacing: 12) {
            if let device = store.selectedDevice {
                HStack(spacing: 6) {
                    Circle()
                        .fill(device.isOnline ? Color.green : Color.secondary)
                        .frame(width: 7, height: 7)
                    Text(device.isOnline ? "在线" : "离线")
                        .font(.system(size: 12, weight: .semibold))
                }
                .foregroundStyle(device.isOnline ? Color.white : Color.secondary)
                .padding(.horizontal, 10)
                .padding(.vertical, 4)
                .background(
                    Capsule().fill(device.isOnline ? Color.primary.opacity(0.86) : Color.secondary.opacity(0.15))
                )

                Text(device.displayName)
                    .font(.system(size: 16, weight: .bold))
                    .lineLimit(1)

                Menu {
                    Button("进入控制") {
                        Task { await launchSession(device: device, viewOnly: false) }
                    }
                    Button("仅观看模式") {
                        Task { await launchSession(device: device, viewOnly: true) }
                    }
                    Divider()
                    Button("复制设备 ID") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(device.id, forType: .string)
                    }
                    if device.id != "local-this-mac", let addr = device.observedAddress {
                        Divider()
                        Button("移除设备", role: .destructive) {
                            store.removeSavedHost(addr)
                            if let first = store.ownedDevices.first {
                                store.selectedDestination = .device(first.id)
                            }
                        }
                    }
                } label: {
                    Image(systemName: "ellipsis")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 26, height: 26)
                        .contentShape(Circle())
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
            } else {
                Text(headerTitle)
                    .font(.system(size: 16, weight: .bold))
            }

            Spacer()

            // Floating pill utility group (matching clean native desktop top-right pill)
            HStack(spacing: 2) {
                headerPillButton(icon: "rectangle.stack", help: "全部设备") {
                    store.selectedDestination = .allDevices
                }
                headerPillButton(
                    icon: store.isSyncing ? "arrow.triangle.2.circlepath" : "arrow.clockwise",
                    help: "同步 kfr-server 设备"
                ) {
                    Task { await store.syncFromServer() }
                }
                headerPillButton(icon: "lock.shield", help: "系统权限检查") {
                    store.openSettings(tab: .permissions)
                }
                headerPillButton(icon: "line.3.horizontal", help: "打开设置面板 (⌘,)") {
                    store.openSettings(tab: .general)
                }
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .background(
                Capsule()
                    .fill(Color(nsColor: .controlBackgroundColor))
                    .shadow(color: .black.opacity(0.05), radius: 6, y: 2)
            )
            .overlay(
                Capsule()
                    .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
            )
        }
        .padding(.horizontal, 24)
        .padding(.top, 14)
        .padding(.bottom, 12)
    }

    private var headerTitle: String {
        switch store.selectedDestination {
        case .directDevices: "添加直连设备"
        case .allDevices: "全部设备"
        case .remoteAssist: "远程协助"
        default: "KenFutRemote"
        }
    }

    private func headerPillButton(icon: String, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: 13.5, weight: .medium))
                .foregroundStyle(.primary.opacity(0.78))
                .frame(width: 30, height: 26)
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .help(help)
    }

    // MARK: - Single Device Hero Stage

    private func deviceDetailStage(_ device: DeviceItem) -> some View {
        let activeForThisDevice = store.activeSession?.device.id == device.id ? store.activeSession : nil

        return ScrollView {
            VStack(spacing: 18) {
                // Permission readiness banner when macOS host permissions are missing
                if store.permissions.missingHostPermissionsCount > 0 {
                    permissionMissingBanner
                }

                // Active Connection Banner (matches the crisp ice-blue status bar)
                if let session = activeForThisDevice {
                    activeSessionBanner(session)
                }

                // Hero 16:9 Desktop Preview Card + Integrated Bottom Action Bar
                VStack(spacing: 0) {
                    heroPreviewCanvas(device: device, activeSession: activeForThisDevice)
                        .aspectRatio(16.0 / 9.2, contentMode: .fit)
                        .clipped()

                    Divider().opacity(0.35)

                    integratedActionBar(device: device, activeSession: activeForThisDevice)
                }
                .background(Color(nsColor: .controlBackgroundColor))
                .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 16, style: .continuous)
                        .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
                )
                .shadow(color: .black.opacity(0.06), radius: 16, y: 6)

                // Lightweight Secondary Card: Quick LAN Direct / Assist
                HStack(spacing: 12) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("连接信息")
                            .font(.system(size: 13, weight: .semibold))
                        Text("\(device.route.shortLabel) · \(device.resolutionHint) · \(store.settings.codec.displayName) \(store.settings.targetFps) FPS")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                    Text(store.serverSyncStatus)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .padding(.horizontal, 18)
                .padding(.vertical, 14)
                .background(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(Color(nsColor: .controlBackgroundColor).opacity(0.7))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .stroke(Color.primary.opacity(0.06), lineWidth: 0.8)
                )
            }
            .padding(.horizontal, 28)
            .padding(.vertical, 22)
            .frame(maxWidth: 820)
            .frame(maxWidth: .infinity)
        }
    }

    private var permissionMissingBanner: some View {
        HStack(spacing: 12) {
            Image(systemName: "lock.shield.fill")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(.orange)

            VStack(alignment: .leading, spacing: 2) {
                Text("尚有 \(store.permissions.missingHostPermissionsCount) 项 macOS 核心远控权限未授权")
                    .font(.system(size: 13, weight: .semibold))
                Text("未开启「录屏与系统录音」前，将无法采集本机画面且「允许本设备被控」保持关闭。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Spacer()

            Button("检查并申请权限") {
                store.openSettings(tab: .permissions)
            }
            .font(.system(size: 12, weight: .semibold))
            .buttonStyle(.borderedProminent)
            .tint(.orange)
            .controlSize(.small)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 11)
        .background(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .fill(Color.orange.opacity(0.10))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .stroke(Color.orange.opacity(0.28), lineWidth: 0.8)
        )
    }

    private func activeSessionBanner(_ session: ActiveStreamSession) -> some View {
        HStack(spacing: 12) {
            HStack(spacing: 6) {
                Image(systemName: "display")
                    .font(.system(size: 14, weight: .semibold))
                Text(session.effectivePermission == .viewOnly ? "观看中" : "已连接")
                    .font(.system(size: 14, weight: .bold))
            }
            .foregroundStyle(Color.blue)

            Divider()
                .frame(height: 14)
                .opacity(0.4)

            Text("本机正在通过 \(session.negotiatedRoute.shortLabel) 串流此设备")
                .font(.system(size: 13))
                .foregroundStyle(Color.blue.opacity(0.88))

            Spacer()

            Button("断开连接") {
                Task { await store.disconnect(sessionId: session.id) }
            }
            .font(.system(size: 12, weight: .medium))
            .buttonStyle(.plain)
            .padding(.horizontal, 12)
            .padding(.vertical, 5)
            .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .shadow(color: .black.opacity(0.04), radius: 2, y: 1)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 11)
        .background(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .fill(Color.blue.opacity(0.11))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .stroke(Color.blue.opacity(0.22), lineWidth: 0.8)
        )
    }

    private func heroPreviewCanvas(
        device: DeviceItem,
        activeSession: ActiveStreamSession?
    ) -> some View {
        ZStack {
            // Soft luminous desktop wallpaper backdrop (pure vector gradient, zero bundled images)
            LuminousWallpaperBackdrop(isConnected: activeSession != nil, isOnline: device.isOnline)

            if let session = activeSession {
                Color.black.opacity(0.28)
                VStack(spacing: 12) {
                    Image(systemName: "display.and.arrow.down")
                        .font(.system(size: 40, weight: .light))
                        .foregroundStyle(.white.opacity(0.92))
                    Text("已建立远程连接")
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(.white.opacity(0.92))
                    Button {
                        openWindow(id: "stream-session", value: session.id)
                    } label: {
                        Text("显示远控窗口")
                            .font(.system(size: 13.5, weight: .semibold))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 20)
                            .padding(.vertical, 9)
                            .background(Color.blue, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                    }
                    .buttonStyle(.plain)
                    .shadow(color: .blue.opacity(0.35), radius: 10, y: 4)
                }
            } else {
                VStack(spacing: 14) {
                    Spacer()
                    HStack {
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 8) {
                                Text(device.displayName)
                                    .font(.system(size: 18, weight: .bold))
                                    .foregroundStyle(.white)
                                if store.isDevicePaired(device) {
                                    Text("已配对 · 免码直连")
                                        .font(.system(size: 11, weight: .semibold))
                                        .foregroundStyle(Color(red: 0.53, green: 0.94, blue: 0.67))
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 3)
                                        .background(Color(red: 0.08, green: 0.33, blue: 0.18).opacity(0.85), in: Capsule())
                                }
                            }
                            Text("\(device.platform.displayName) · \(device.resolutionHint)")
                                .font(.system(size: 12.5, weight: .medium))
                                .foregroundStyle(.white.opacity(0.84))
                        }
                        Spacer()
                        Button {
                            Task { await launchSession(device: device, viewOnly: false) }
                        } label: {
                            Label("进入远控", systemImage: "play.fill")
                                .font(.system(size: 13.5, weight: .semibold))
                                .foregroundStyle(.white)
                                .padding(.horizontal, 18)
                                .padding(.vertical, 9)
                                .background(
                                    device.isOnline ? Color.blue : Color.gray,
                                    in: RoundedRectangle(cornerRadius: 9, style: .continuous)
                                )
                        }
                        .buttonStyle(.plain)
                        .disabled(!device.isOnline)
                        .shadow(color: .black.opacity(0.2), radius: 8, y: 3)
                    }
                    .padding(20)
                    .background(
                        LinearGradient(
                            colors: [.clear, .black.opacity(0.45)],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                    )
                }
            }
        }
    }

    private func integratedActionBar(
        device: DeviceItem,
        activeSession: ActiveStreamSession?
    ) -> some View {
        HStack(spacing: 0) {
            actionBarItem(icon: "folder.badge.gearshape", title: "文件传输") {
                store.alertMessage = "QUIC Sidecar（kfr-sidecar-v1）延迟物化剪贴板与 CRC32 断点续传核心已在 kfr-daemon 就绪，当前可通过局域网直连或 kfrd 通道启用。"
            }
            barSeparator
            actionBarItem(icon: "play.rectangle", title: "观看模式") {
                Task { await launchSession(device: device, viewOnly: true) }
            }
            barSeparator
            actionBarItem(icon: "terminal", title: "终端") {
                store.alertMessage = "远程终端会话与 KFR_IN_MUX=1 防嵌套护栏已在 kfr-core / kfr-cli 就绪，可在终端运行 `kfr-cli term --json` 联调。"
            }
            barSeparator
            actionBarItem(icon: "point.3.connected.trianglepath.dotted", title: "端口映射") {
                let blocked = store.rustCore?.validatePortForward(remotePort: 47_990) == -2
                store.alertMessage = "QUIC 可靠流 TCP 端口映射（kfr-portfwd-v1）已在 kfr-daemon 就绪\(blocked ? "（共享 Rust 核心已启用 :47990 管理口禁转护栏）" : "")。"
            }
            barSeparator
            Button {
                showQuickParamsPopover.toggle()
            } label: {
                Image(systemName: "square.grid.2x2")
                    .font(.system(size: 14, weight: .medium))
                    .foregroundStyle(.primary.opacity(0.75))
                    .frame(width: 52, height: 48)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .popover(isPresented: $showQuickParamsPopover, arrowEdge: .bottom) {
                quickParamsPopover
            }
        }
        .frame(height: 48)
    }

    private func actionBarItem(icon: String, title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 7) {
                Image(systemName: icon)
                    .font(.system(size: 13.5, weight: .medium))
                Text(title)
                    .font(.system(size: 13, weight: .medium))
            }
            .foregroundStyle(.primary.opacity(0.84))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private var barSeparator: some View {
        Divider()
            .frame(height: 16)
            .opacity(0.45)
    }

    private var quickParamsPopover: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("快捷采集参数")
                .font(.headline)
            Picker("编码", selection: $store.settings.codec) {
                ForEach(VideoCodec.allCases) { codec in
                    Text(codec.displayName).tag(codec)
                }
            }
            .pickerStyle(.segmented)

            Picker("分辨率", selection: $store.settings.captureResolution) {
                ForEach(CaptureResolutionPreset.allCases) { preset in
                    Text(preset.displayName).tag(preset)
                }
            }
            .pickerStyle(.segmented)

            Picker("帧率", selection: $store.settings.targetFps) {
                ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                    Text("\(fps)").tag(fps)
                }
            }
            .pickerStyle(.segmented)

            HStack {
                Text("码率")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Slider(
                    value: Binding(
                        get: { Double(store.settings.bitrateKbps) / 1000.0 },
                        set: { store.settings.bitrateKbps = Int($0.rounded()) * 1000 }
                    ),
                    in: Double(StreamSettings.minBitrateMbps)...Double(StreamSettings.maxBitrateMbps),
                    step: 4
                )
                Text("\(Int(store.settings.bitrateMbps))M")
                    .font(.caption.monospacedDigit())
                    .frame(width: 42, alignment: .trailing)
            }
        }
        .padding(16)
        .frame(width: 300)
    }

    private var emptyStage: some View {
        ContentUnavailableView(
            "选择左侧设备开始远控",
            systemImage: "desktopcomputer",
            description: Text("点击左侧设备进入单设备控制面板，或在设置中连接 kfr-server 同步多台与好友共享设备。")
        )
    }

    private func launchSession(device: DeviceItem, viewOnly: Bool) async {
        if let session = await store.connect(device: device, viewOnly: viewOnly) {
            openWindow(id: "stream-session", value: session.id)
        }
    }
}

// MARK: - Platform Icon & Luminous Backdrop

private struct PlatformBadgeIcon: View {
    let platform: DevicePlatform
    let isOnline: Bool

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .fill(
                    isOnline
                        ? LinearGradient(
                            colors: [Color(red: 0.17, green: 0.50, blue: 0.98), Color(red: 0.11, green: 0.39, blue: 0.91)],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                        : LinearGradient(
                            colors: [Color.secondary.opacity(0.45), Color.secondary.opacity(0.35)],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                )
                .frame(width: 22, height: 22)

            Image(systemName: badgeSymbol)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(.white)
        }
    }

    private var badgeSymbol: String {
        switch platform {
        case .macos: "apple.logo"
        case .windows: "square.grid.2x2.fill"
        case .linux: "terminal.fill"
        case .ios: "iphone"
        case .android: "smartphone"
        }
    }
}

private struct LuminousWallpaperBackdrop: View {
    let isConnected: Bool
    let isOnline: Bool

    var body: some View {
        ZStack {
            LinearGradient(
                colors: isOnline
                    ? [
                        Color(red: 0.78, green: 0.87, blue: 0.99),
                        Color(red: 0.44, green: 0.67, blue: 0.97),
                        Color(red: 0.58, green: 0.90, blue: 0.87),
                    ]
                    : [
                        Color(white: 0.88),
                        Color(white: 0.80),
                    ],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )

            // Soft layered silk-ribbon glow inspired by Fluent / macOS Sonoma wallpapers
            Ellipse()
                .fill(
                    RadialGradient(
                        colors: [Color.white.opacity(0.65), Color.clear],
                        center: .center,
                        startRadius: 10,
                        endRadius: 240
                    )
                )
                .frame(width: 460, height: 220)
                .rotationEffect(.degrees(-18))
                .offset(x: -90, y: -40)

            Ellipse()
                .fill(
                    RadialGradient(
                        colors: [
                            (isConnected ? Color.orange : Color.cyan).opacity(0.42),
                            Color.clear,
                        ],
                        center: .center,
                        startRadius: 10,
                        endRadius: 260
                    )
                )
                .frame(width: 520, height: 260)
                .rotationEffect(.degrees(14))
                .offset(x: 110, y: 50)
        }
    }
}
