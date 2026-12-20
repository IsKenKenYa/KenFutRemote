// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 主窗口双栏架构（232pt 侧栏 + 52pt 顶栏 + 主内容区），遵循 kfr-design-system.html 规范。

import AppKit
import SwiftUI

enum MainWindowGeometry {
    static let sidebarWidth: CGFloat = 232
    static let headerHeight: CGFloat = 52
    static let trafficLightSafeWidth: CGFloat = 82
}

struct MainSidebarView: View {
    @Bindable var store: AppStore
    let registerOpenWindow: (OpenWindowAction) -> Void
    @Environment(\.openWindow) private var openWindow
    @Environment(\.openSettings) private var openSettings
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @AppStorage("kfr.onboardingCompleted") private var onboardingCompleted = false
    @State private var showOnboarding = false
    @State private var ownedExpanded = true
    @State private var assistExpanded = true
    @State private var showAccountPopover = false
    @State private var showQuickParamsPopover = false
    @State private var editingRustDeskPeer: DeviceItem?
    @State private var peerToRemove: DeviceItem?
    @State private var rustDeskAlias = ""
    @State private var rustDeskMac = ""
    @State private var rustDeskMacError: String?

    var body: some View {
        HStack(spacing: 0) {
            sidebar
                .frame(width: MainWindowGeometry.sidebarWidth)
                .frame(maxHeight: .infinity)
                .background(CcPalette.bgSidebar.opacity(0.65))
                .background(.ultraThinMaterial)
                .overlay(alignment: .trailing) {
                    CcPalette.borderHairline
                        .frame(width: 1)
                        .allowsHitTesting(false)
                }

            mainStage
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(CcPalette.bgContent)
        // 52pt 顶栏覆盖系统标题栏区域，侧栏背景延伸至窗口顶边。
        .ignoresSafeArea(.container, edges: .top)
        .onAppear {
            registerOpenWindow(openWindow)
            store.showSettings = { [openSettings] in openSettings() }
        }
        .task {
            if !onboardingCompleted {
                showOnboarding = true
            }
        }
        .sheet(isPresented: $showOnboarding, onDismiss: { onboardingCompleted = true }) {
            PermissionOnboardingView(permissions: store.permissions) {
                onboardingCompleted = true
                showOnboarding = false
            }
        }
        .sheet(item: $editingRustDeskPeer) { device in
            rustDeskAliasSheet(device)
        }
        .confirmationDialog(
            "移除设备？",
            isPresented: Binding(
                get: { peerToRemove != nil },
                set: { if !$0 { peerToRemove = nil } }
            ),
            titleVisibility: .visible,
            presenting: peerToRemove
        ) { device in
            Button("移除", role: .destructive) {
                Task { await store.changeRustDeskPeer("remove_peer", id: device.id) }
            }
            Button("取消", role: .cancel) {}
        } message: { device in
            Text("将从设备列表中移除 \(device.displayName)。")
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
            WindowDragRegion()
                .frame(maxWidth: .infinity)
                .padding(.leading, MainWindowGeometry.trafficLightSafeWidth)
                .frame(height: MainWindowGeometry.headerHeight)
                .zIndex(1)
                .accessibilityHidden(true)

            if !store.incomingControllers.isEmpty {
                IncomingSecurityView(store: store)
                    .padding(.horizontal, CcSpace.s2)
                    .padding(.bottom, CcSpace.s2)
            }

            if let session = store.activeSession {
                activeSessionBanner(session)
                    .padding(.horizontal, CcSpace.s2)
                    .padding(.bottom, CcSpace.s2)
            }

            if store.permissions.missingHostPermissionsCount > 0 {
                sidebarPermissionNotice
                    .padding(.horizontal, CcSpace.s2)
                    .padding(.bottom, CcSpace.s2)
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 2) {
                    sidebarSection(title: "我的设备", isExpanded: $ownedExpanded) {
                        ForEach(store.rustDeskDevices) { device in
                            KfrSidebarDeviceRow(
                                device: device,
                                selected: store.selectedDestination == .device(device.id),
                                activeSessionCount: store.activeSession?.device.id == device.id ? 1 : 0
                            ) {
                                store.selectedDestination = .device(device.id)
                            }
                        }

                        KfrSidebarActionRow(
                            label: "添加直连设备",
                            icon: .add,
                            selected: store.selectedDestination == .directDevices
                        ) {
                            store.selectedDestination = .directDevices
                        }

                        KfrSidebarActionRow(
                            label: "全部设备",
                            icon: .allDevices,
                            selected: store.selectedDestination == .allDevices
                        ) {
                            store.selectedDestination = .allDevices
                        }
                    }

                    sidebarSection(title: "远程协助", isExpanded: $assistExpanded) {
                        KfrSidebarActionRow(
                            label: "开始协助",
                            icon: .assist,
                            selected: store.selectedDestination == .remoteAssist
                        ) {
                            store.selectedDestination = .remoteAssist
                        }
                    }
                }
                .padding(.horizontal, CcSpace.s2)
                .padding(.bottom, CcSpace.s4)
            }
            .disableTopScrollPocket()
        }
    }

    private func activeSessionBanner(_ session: ActiveStreamSession) -> some View {
        let title = switch session.rdTarget?.mode {
        case .fileTransfer?: "文件传输"
        case .terminal?: "远程终端"
        case .viewOnly?: "仅观看"
        case nil: "本机预览"
        default: "远程控制中"
        }
        return Button {
            openWindow(id: "stream-session", value: session.id)
        } label: {
            HStack(spacing: CcSpace.s2) {
                CcStatusDot(color: CcPalette.overlayLiveDot)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(CcType.bodySemibold)
                        .foregroundStyle(CcPalette.onAccent)
                    Text(session.device.displayName)
                        .font(CcType.caption)
                        .foregroundStyle(CcPalette.onAccent.opacity(0.85))
                        .lineLimit(1)
                }
                Spacer()
                Image(systemName: KfrIcon.fullscreen.rawValue)
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(CcPalette.onAccent.opacity(0.9))
            }
            .padding(.horizontal, CcSpace.s3)
            .padding(.vertical, 9)
            .background(CcPalette.accent, in: .rect(cornerRadius: CcRadius.row))
        }
        .buttonStyle(.plain)
        .accessibilityLabel("返回\(title)会话，\(session.device.displayName)")
    }

    private var sidebarPermissionNotice: some View {
        HStack(alignment: .top, spacing: CcSpace.s2) {
            Image(systemName: KfrIcon.shieldAlert.rawValue)
                .font(.system(size: 15))
                .foregroundStyle(CcPalette.warning)
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 4) {
                Text("缺少 \(store.permissions.missingHostPermissionsCount) 项被控权限")
                    .font(CcType.footnoteMedium)
                    .foregroundStyle(CcPalette.textPrimary)
                Text("授予「屏幕录制」与「辅助功能」后才能接收连接。")
                    .font(CcType.caption)
                    .foregroundStyle(CcPalette.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                Button("前往设置") {
                    store.openSettings(tab: .security)
                }
                .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                .padding(.top, 2)
            }
        }
        .padding(CcSpace.s3)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(CcPalette.warningBg, in: .rect(cornerRadius: CcRadius.row))
    }

    private func sidebarSection<Content: View>(
        title: String,
        isExpanded: Binding<Bool>,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Button {
                if reduceMotion {
                    isExpanded.wrappedValue.toggle()
                } else {
                    withAnimation(CcMotion.easeBase) {
                        isExpanded.wrappedValue.toggle()
                    }
                }
            } label: {
                HStack(spacing: 6) {
                    Text(title)
                        .font(CcType.caption)
                        .foregroundStyle(CcPalette.textTertiary)
                    Spacer()
                    Image(systemName: isExpanded.wrappedValue ? KfrIcon.chevronDown.rawValue : KfrIcon.chevronRight.rawValue)
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(CcPalette.textTertiary)
                }
                .padding(.horizontal, 10)
                .frame(height: 28)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .focusEffectDisabled()
            .padding(.top, CcSpace.s3)

            if isExpanded.wrappedValue {
                content()
            }
        }
    }

    // MARK: - Right Stage & Top Header Bar

    private var mainStage: some View {
        VStack(spacing: 0) {
            topHeaderBar
                // 列表的滚动视图会延伸至顶栏下方，顶栏优先接收鼠标事件。
                .zIndex(1)

            switch store.selectedDestination {
            case .device:
                if let device = store.selectedDevice {
                    DeviceDetailView(
                        store: store,
                        device: device,
                        onLaunchSession: launchSession,
                        onOpenStreamWindow: { sessionId in
                            openWindow(id: "stream-session", value: sessionId)
                        },
                        onWakeOnLan: triggerWakeOnLan,
                        peerActions: peerMenuActions(device)
                    )
                } else {
                    emptyStage
                }
            case .directDevices:
                DirectDevicesView(
                    store: store,
                    onConnect: { launchSession(device: $0, mode: .control) },
                    onEditDevice: { beginEditAddressBook($0) },
                    onWakeOnLan: triggerWakeOnLan,
                    onRemove: { peerToRemove = $0 }
                )
            case .allDevices:
                DeviceGridView(
                    devices: store.rustDeskDevices,
                    onSelect: { device in store.selectedDestination = .device(device.id) },
                    onConnect: { launchSession(device: $0, mode: .control) },
                    onWatch: { launchSession(device: $0, mode: .viewOnly) },
                    onToggleFavorite: { device in toggleFavorite(device) },
                    onEditAddressBook: { device in beginEditAddressBook(device) },
                    onWakeOnLan: triggerWakeOnLan,
                    onRevokeOrRemove: { peerToRemove = $0 },
                    onAddDevice: { store.selectedDestination = .directDevices },
                    onConnectByID: { store.selectedDestination = .remoteAssist },
                    onSignIn: store.rustDeskAccount == nil ? { showAccountPopover = true } : nil
                )
            case .remoteAssist:
                RemoteAssistView(store: store)
            case nil:
                emptyStage
            }
        }
    }

    private var topHeaderBar: some View {
        HStack(spacing: CcSpace.s3) {
            if let device = store.selectedDevice {
                CcStatusPill(
                    online: device.isOnline,
                    rttMs: nil
                )

                Text(device.cleanDisplayTitle)
                    .font(CcType.title3)
                    .foregroundStyle(device.isOnline ? CcPalette.textPrimary : CcPalette.textSecondary)
                    .lineLimit(1)

                peerMoreMenu(device)
            } else {
                Text(headerTitle)
                    .font(CcType.title3)
                    .foregroundStyle(CcPalette.textPrimary)

                if store.selectedDestination == .allDevices {
                    let count = store.rustDeskDevices.count
                    let onlineCount = store.rustDeskDevices.count(where: \.isOnline)
                    KfrTagBadge(text: "\(count) 台 · \(onlineCount) 台在线")
                }
            }

            WindowDragRegion()
                .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
                .accessibilityHidden(true)

            if store.selectedDevice != nil {
                KfrIconButton(icon: .monitor, label: "串流参数设置") {
                    showQuickParamsPopover.toggle()
                }
                .popover(isPresented: $showQuickParamsPopover, arrowEdge: .bottom) {
                    quickStreamParamsPopover
                }
            }

            toolbarGlassPill
        }
        .padding(.leading, CcSpace.s6)
        .padding(.trailing, CcSpace.s4)
        .frame(height: MainWindowGeometry.headerHeight)
    }

    /// 右上角浮动玻璃工具栏胶囊（全部设备 / 刷新 / 账户 / 设置），对应 kfr-design-pages.html .gpill。
    private var toolbarGlassPill: some View {
        HStack(spacing: 2) {
            KfrGlassPillButton(
                icon: .allDevices,
                label: "全部设备",
                active: store.selectedDestination == .allDevices
            ) {
                store.selectedDestination = .allDevices
            }

            KfrGlassPillButton(icon: .refresh, label: "刷新设备状态") {
                refreshDevices()
            }

            KfrGlassPillButton(
                icon: .account,
                label: store.rustDeskAccount.map { "账户 (\($0))" } ?? "登录账户",
                active: showAccountPopover
            ) {
                showAccountPopover.toggle()
            }
            .popover(isPresented: $showAccountPopover, arrowEdge: .bottom) {
                AccountPopoverView(store: store)
            }

            KfrGlassPillButton(icon: .settings, label: "设置 (⌘,)") {
                store.openSettings(tab: .general)
            }
        }
        .padding(3)
        .modifier(CcGlassSurface(shape: Capsule(), interactive: true, shadowRadius: 8, shadowY: 2))
    }

    private func peerMoreMenu(_ device: DeviceItem) -> some View {
        return Menu {
            Button("刷新在线状态", systemImage: KfrIcon.refresh.rawValue) {
                refreshDevices()
            }
            if let addr = device.observedAddress {
                Button("复制设备地址 (\(addr))", systemImage: KfrIcon.copy.rawValue) {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(addr, forType: .string)
                }
            }
            if store.rustDeskPeers.contains(where: { $0.id == device.id }) {
                Divider()
                peerMenuActions(device)
            }
        } label: {
            Image(systemName: KfrIcon.more.rawValue)
                .font(.system(size: 14))
                .foregroundStyle(CcPalette.textSecondary)
                .frame(width: 28, height: 28)
                .contentShape(.rect(cornerRadius: CcRadius.control))
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .accessibilityLabel("设备更多操作")
    }

    private var headerTitle: String {
        switch store.selectedDestination {
        case .directDevices: "添加直连设备"
        case .allDevices: "全部设备"
        case .remoteAssist: "远程协助"
        default: "KenFutRemote"
        }
    }

    private var quickStreamParamsPopover: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            Text("串流帧率")
                .font(CcType.bodySemibold)
                .foregroundStyle(CcPalette.textPrimary)

            Picker("目标帧率", selection: Binding(
                get: { store.settings.targetFps },
                set: { fps in
                    store.settings.targetFps = fps
                    store.settings.streamPreset = StreamPreset.from(targetFps: fps)
                }
            )) {
                ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                    Text("\(fps) FPS").monospacedDigit().tag(fps)
                }
            }
            .pickerStyle(.segmented)
            .controlSize(.small)
        }
        .padding(CcSpace.s4)
        .frame(width: 280)
    }

    private var emptyStage: some View {
        ContentUnavailableView(
            "未选择设备",
            systemImage: KfrIcon.device.rawValue,
            description: Text("请从左侧选择一台设备，或打开「全部设备」查看在线状态。")
        )
    }

    // MARK: - Sheets

    private func rustDeskAliasSheet(_ device: DeviceItem) -> some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            Text("编辑设备信息")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)

            VStack(alignment: .leading, spacing: 4) {
                Text("设备别名")
                    .font(CcType.footnoteMedium)
                    .foregroundStyle(CcPalette.textSecondary)
                TextField("设备别名", text: $rustDeskAlias)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("MAC 地址（可选，用于远程唤醒 WOL）")
                    .font(CcType.footnoteMedium)
                    .foregroundStyle(CcPalette.textSecondary)
                TextField("例如 AA:BB:CC:DD:EE:FF", text: $rustDeskMac)
                    .textFieldStyle(.roundedBorder)
                    .onChange(of: rustDeskMac) { _, _ in rustDeskMacError = nil }
                if let rustDeskMacError {
                    Text(rustDeskMacError)
                        .font(CcType.caption)
                        .foregroundStyle(CcPalette.danger)
                }
            }

            HStack {
                Button("取消") { editingRustDeskPeer = nil }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                Spacer()
                Button("保存") {
                    guard store.setWakeOnLanMac(rustDeskMac, for: device.id) else {
                        rustDeskMacError = "MAC 地址格式无效，请输入 6 组十六进制字节（如 AA:BB:CC:DD:EE:FF）"
                        return
                    }
                    let alias = rustDeskAlias.trimmingCharacters(in: .whitespacesAndNewlines)
                    editingRustDeskPeer = nil
                    Task { await store.changeRustDeskPeer("set_peer_alias", id: device.id, alias: alias) }
                }
                .buttonStyle(KfrActionButtonStyle(variant: .primary))
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(CcSpace.s5)
        .frame(width: 380)
    }

    // MARK: - Actions

    private func refreshDevices() {
        _ = Task {
            do { try await store.refreshRustDeskPeers() }
            catch { store.alertMessage = error.localizedDescription }
        }
    }

    private func peerMenuActions(_ device: DeviceItem) -> DevicePeerMenuActions {
        DevicePeerMenuActions(
            device: device,
            toggleFavorite: toggleFavorite,
            editAlias: beginEditAddressBook,
            wakeOnLan: triggerWakeOnLan,
            remove: { peerToRemove = $0 }
        )
    }

    private func triggerWakeOnLan(_ device: DeviceItem) {
        if store.wakeOnLanMac(for: device.id) == nil {
            beginEditAddressBook(device)
            return
        }
        Task { await store.sendWakeOnLan(for: device) }
    }

    private func launchSession(device: DeviceItem, mode: KfrRdSessionMode) {
        let session = device.id == "local-this-mac"
            ? store.openLocalPreview()
            : store.openRustDeskSession(peerId: device.id, password: "", platform: device.platform, mode: mode)
        openWindow(id: "stream-session", value: session.id)
    }

    private func toggleFavorite(_ device: DeviceItem) {
        guard let peer = store.rustDeskPeers.first(where: { $0.id == device.id }) else { return }
        Task { await store.changeRustDeskPeer("set_peer_favorite", id: peer.id, favorite: peer.favorite != true) }
    }

    private func beginEditAddressBook(_ device: DeviceItem) {
        let peer = store.rustDeskPeers.first(where: { $0.id == device.id })
        rustDeskAlias = peer?.alias ?? ""
        rustDeskMac = store.wakeOnLanMac(for: device.id) ?? ""
        rustDeskMacError = nil
        editingRustDeskPeer = device
    }
}

// MARK: - Sidebar Rows

private struct KfrSidebarDeviceRow: View {
    let device: DeviceItem
    let selected: Bool
    let activeSessionCount: Int
    let action: () -> Void

    @State private var hovering = false

    private var cleanName: String { device.cleanDisplayTitle }

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                KfrBrandLogo(platform: device.platform, size: 15)
                    .foregroundStyle(selected ? CcPalette.accentText : CcPalette.textSecondary)

                Text(cleanName)
                    .font(CcType.body)
                    .foregroundStyle(device.isOnline ? CcPalette.textPrimary : CcPalette.textSecondary)
                    .lineLimit(1)

                Spacer(minLength: CcSpace.s1)

                if activeSessionCount > 0 {
                    KfrTagBadge(text: "\(activeSessionCount)")
                }

                if device.isOnline {
                    CcStatusDot(color: CcPalette.success)
                } else {
                    Circle()
                        .strokeBorder(CcPalette.textTertiary, lineWidth: 1.5)
                        .frame(width: 6, height: 6)
                        .accessibilityHidden(true)
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 32)
            .background(
                selected ? CcPalette.bgSelected : (hovering ? CcPalette.bgHover : Color.clear),
                in: .rect(cornerRadius: CcRadius.row)
            )
            .contentShape(.rect(cornerRadius: CcRadius.row))
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .onHover { hovering = $0 }
        .accessibilityLabel("\(cleanName)，\(device.isOnline ? "在线" : "离线")")
    }
}

private struct KfrGlassPillButton: View {
    let icon: KfrIcon
    let label: String
    var active: Bool = false
    let action: () -> Void

    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            Image(systemName: icon.rawValue)
                .font(.system(size: 14, weight: .regular))
                .foregroundStyle(active ? CcPalette.accentText : CcPalette.textPrimary.opacity(hovering ? 1.0 : 0.85))
                .frame(width: 32, height: 28)
                .background(
                    (active || hovering) ? CcPalette.bgHover : Color.clear,
                    in: Capsule()
                )
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .onHover { hovering = $0 }
        .help(label)
        .accessibilityLabel(label)
    }
}

private struct KfrSidebarActionRow: View {
    let label: String
    let icon: KfrIcon
    let selected: Bool
    let action: () -> Void

    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: icon.rawValue)
                    .font(.system(size: 14, weight: .regular))
                    .foregroundStyle(selected ? CcPalette.accentText : CcPalette.textSecondary)
                    .frame(width: 16)
                    .accessibilityHidden(true)

                Text(label)
                    .font(CcType.body)
                    .foregroundStyle(CcPalette.textPrimary)
                    .lineLimit(1)

                Spacer()
            }
            .padding(.horizontal, 10)
            .frame(height: 32)
            .background(
                selected ? CcPalette.bgSelected : (hovering ? CcPalette.bgHover : Color.clear),
                in: .rect(cornerRadius: CcRadius.row)
            )
            .contentShape(.rect(cornerRadius: CcRadius.row))
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .onHover { hovering = $0 }
    }
}

private extension View {
    @ViewBuilder
    func disableTopScrollPocket() -> some View {
        if #available(macOS 26.0, *) {
            scrollEdgeEffectHidden(true, for: .top)
        } else {
            self
        }
    }
}
