// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 1:1 port of CC-Remote's native macOS SwiftUI layout (`MdSwiftShell` + `MdSwiftDetailView`):
// `#F8F8F8` 240pt sidebar + pure `#FFFFFF` stage + centered 600pt Hero preview card & 43pt pinned tool strip.

import AppKit
import SwiftUI

struct MainSidebarView: View {
    @Bindable var store: AppStore
    @Environment(\.openWindow) private var openWindow

    @State private var ownedExpanded = true
    @State private var sharedExpanded = true
    @State private var assistExpanded = true
    @State private var showQuickParamsPopover = false
    @State private var activeFileTransferDevice: DeviceItem?
    @State private var activeTerminalDevice: DeviceItem?
    @State private var activePortForwardDevice: DeviceItem?
    @State private var heroHovering = false
    @State private var rustDeskConnection: DeviceItem?
    @State private var rustDeskViewOnly = false
    @State private var rustDeskPassword = ""
    @State private var editingRustDeskPeer: DeviceItem?
    @State private var rustDeskAlias = ""

    var body: some View {
        HStack(spacing: 0) {
            sidebar
                .frame(width: 240)
                .frame(maxHeight: .infinity)
                .background(CcPalette.sidebarBg)
                .contentShape(Rectangle())

            Rectangle()
                .fill(CcPalette.divider)
                .frame(width: 1)

            mainStage
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(CcPalette.contentBg)
                .contentShape(Rectangle())
        }
        .ignoresSafeArea(.container, edges: .top)
        .task {
            await store.bootstrap()
        }
        .onChange(of: store.settingsOpenRequestToken) { _, _ in
            openWindow(id: "settings")
        }
        .sheet(item: $rustDeskConnection) { device in
            VStack(alignment: .leading, spacing: 12) {
                Text(device.displayName).font(.headline)
                SecureField("设备密码", text: $rustDeskPassword)
                HStack {
                    Button("取消") { rustDeskConnection = nil }
                    Spacer()
                    Button("连接") {
                        let session = store.openRustDeskSession(peerId: device.id, password: rustDeskPassword,
                            platform: device.platform, viewOnly: rustDeskViewOnly)
                        rustDeskConnection = nil
                        rustDeskPassword = ""
                        openWindow(id: "stream-session", value: session.id)
                    }
                    .keyboardShortcut(.defaultAction)
                }
            }
            .padding(20).frame(width: 320)
        }
        .sheet(item: $editingRustDeskPeer) { device in
            VStack(alignment: .leading, spacing: 12) {
                TextField("设备别名", text: $rustDeskAlias)
                HStack {
                    Button("取消") { editingRustDeskPeer = nil }
                    Spacer()
                    Button("保存") {
                        let alias = rustDeskAlias.trimmingCharacters(in: .whitespacesAndNewlines)
                        editingRustDeskPeer = nil
                        Task { await store.changeRustDeskPeer("set_peer_alias", id: device.id, alias: alias) }
                    }
                    .keyboardShortcut(.defaultAction)
                }
            }
            .padding(20).frame(width: 320)
        }
        .sheet(item: $activeFileTransferDevice) { device in
            let trustedLocal = device.id == "local-this-mac"
                && device.ownerUsername == nil
                && device.observedAddress == nil
            FileTransferSplitView(
                device: device,
                isLocalDevice: trustedLocal,
                unifiedCore: store.unifiedCore,
                sidecar: SidecarClientBridge(rustCore: store.rustCore)
            ) {
                activeFileTransferDevice = nil
            }
        }
        .sheet(item: $activeTerminalDevice) { device in
            let trustedLocal = device.id == "local-this-mac"
                && device.ownerUsername == nil
                && device.observedAddress == nil
            TerminalSessionView(
                device: device,
                isLocalDevice: trustedLocal,
                unifiedCore: store.unifiedCore,
                sidecar: SidecarClientBridge(rustCore: store.rustCore)
            ) {
                activeTerminalDevice = nil
            }
        }
        .sheet(item: $activePortForwardDevice) { device in
            PortForwardPanelView(
                device: device,
                rustCore: store.rustCore,
                unifiedCore: store.unifiedCore,
                sidecar: SidecarClientBridge(rustCore: store.rustCore)
            ) {
                activePortForwardDevice = nil
            }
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

    // MARK: - Left Sidebar (CC-Remote `MdSwiftShellSidebar`)

    private var sidebar: some View {
        VStack(spacing: 0) {
            Spacer().frame(height: 44)

            if let session = store.activeSession {
                activeIncomingBanner(session)
                    .padding(.horizontal, 10)
                    .padding(.bottom, 8)
            }

            if store.permissions.missingHostPermissionsCount > 0 {
                sidebarPermissionNotice
                    .padding(.horizontal, 10)
                    .padding(.bottom, 8)
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    // Section 1: 我的设备
                    sidebarSection(title: "我的设备", icon: "macbook.and.iphone", isExpanded: $ownedExpanded) {
                        ForEach(store.ownedDevices) { device in
                            CcSidebarRow(
                                label: device.displayName,
                                symbol: platformSymbol(device.platform),
                                isDevice: true,
                                online: device.isOnline,
                                selected: store.selectedDestination == .device(device.id),
                                badgeCount: store.activeSession?.device.id == device.id ? 1 : 0
                            ) {
                                store.selectedDestination = .device(device.id)
                            }
                        }

                        CcSidebarRow(
                            label: "添加直连设备",
                            symbol: "plus",
                            isDevice: false,
                            online: true,
                            selected: store.selectedDestination == .directDevices
                        ) {
                            store.selectedDestination = .directDevices
                        }

                        CcSidebarRow(
                            label: "全部设备",
                            symbol: "square.grid.2x2.fill",
                            isDevice: false,
                            isGridIcon: true,
                            online: true,
                            selected: store.selectedDestination == .allDevices
                        ) {
                            store.selectedDestination = .allDevices
                        }
                    }

                    if !store.rustDeskDevices.isEmpty {
                        sidebarSection(title: "RustDesk 设备", icon: "desktopcomputer", isExpanded: $sharedExpanded) {
                            ForEach(store.rustDeskDevices) { device in
                                CcSidebarRow(
                                    label: device.displayName,
                                    symbol: platformSymbol(device.platform),
                                    isDevice: true,
                                    online: device.isOnline,
                                    selected: store.selectedDestination == .device(device.id),
                                    badgeCount: store.activeSession?.device.id == device.id ? 1 : 0
                                ) {
                                    store.selectedDestination = .device(device.id)
                                }
                            }
                        }
                    }

                    // Section 3: 远程协助
                    sidebarSection(title: "远程协助", icon: "person.2.wave.2", isExpanded: $assistExpanded) {
                        CcSidebarRow(
                            label: "开始协助",
                            symbol: "arrow.left.arrow.right",
                            isDevice: false,
                            online: true,
                            selected: store.selectedDestination == .remoteAssist
                        ) {
                            store.selectedDestination = .remoteAssist
                        }
                    }
                }
                .padding(.horizontal, 8)
                .padding(.top, 4)
                .padding(.bottom, 16)
            }
        }
    }

    private func activeIncomingBanner(_ session: ActiveStreamSession) -> some View {
        Button {
            openWindow(id: "stream-session", value: session.id)
        } label: {
            VStack(alignment: .leading, spacing: 5) {
                HStack {
                    Text("远程控制中")
                        .font(.system(size: 14, weight: .bold))
                        .foregroundStyle(.white)
                    Spacer()
                    Image(systemName: "arrow.up.left.and.arrow.down.right")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.white.opacity(0.85))
                }
                Text("正在连接 \(session.device.displayName)")
                    .font(.system(size: 11.5))
                    .foregroundStyle(.white.opacity(0.88))
                    .lineLimit(1)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                LinearGradient(
                    colors: [CcPalette.bannerStart, CcPalette.bannerEnd],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                ),
                in: RoundedRectangle(cornerRadius: 8, style: .continuous)
            )
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
    }

    private var sidebarPermissionNotice: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "exclamationmark.circle")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Color.orange)
                Text("需要授予系统权限")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(CcPalette.textPrimary)
            }
            Text("缺少 \(store.permissions.missingHostPermissionsCount) 项被控权限，请完成授权后再接收连接。")
                .font(.system(size: 11))
                .foregroundStyle(CcPalette.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            Button("前往设置") {
                store.openSettings(tab: .permissions)
            }
            .font(.system(size: 11.5, weight: .semibold))
            .foregroundStyle(.white)
            .padding(.horizontal, 12)
            .padding(.vertical, 4.5)
            .background(Color.orange, in: Capsule())
            .buttonStyle(.plain)
        }
        .padding(11)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.11), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(Color.orange.opacity(0.24), lineWidth: 0.8)
        )
    }

    private func sidebarSection<Content: View>(
        title: String,
        icon: String,
        isExpanded: Binding<Bool>,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Button {
                withAnimation(.snappy(duration: 0.16)) {
                    isExpanded.wrappedValue.toggle()
                }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: icon)
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(CcPalette.textPrimary)
                        .frame(width: 20)
                    Text(title)
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(CcPalette.textPrimary)
                    Spacer()
                    Image(systemName: isExpanded.wrappedValue ? "chevron.up" : "chevron.down")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(CcPalette.textSecondary)
                }
                .padding(.horizontal, 8)
                .frame(height: 34)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .focusEffectDisabled()

            if isExpanded.wrappedValue {
                VStack(alignment: .leading, spacing: 1) {
                    content()
                }
            }
        }
    }

    // MARK: - Right Stage & Top Bar (CC-Remote `MdSwiftShellBar`)

    @ViewBuilder
    private var mainStage: some View {
        VStack(spacing: 0) {
            topHeaderBar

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
                let savedEps = Set(store.savedHosts.map(\.endpoint))
                DeviceGridView(
                    devices: store.allKnownDevices,
                    savedEndpoints: savedEps,
                    pairedEndpoints: Set(store.savedHosts.filter(\.paired).map(\.endpoint)),
                    rustDeskPeerIDs: Set(store.rustDeskPeers.map(\.id)),
                    onRefresh: { refreshDevices() },
                    onSelect: { device in store.selectedDestination = .device(device.id) },
                    onConnect: { device in Task { await launchSession(device: device, viewOnly: false) } },
                    onWatch: { device in Task { await launchSession(device: device, viewOnly: true) } },
                    onFileTransfer: { device in activeFileTransferDevice = device },
                    onTerminal: { device in activeTerminalDevice = device },
                    onToggleFavorite: { device in toggleFavorite(device) },
                    onEditAddressBook: { device in beginEditAddressBook(device) },
                    onRevokeOrRemove: { device in revokeOrRemove(device, savedEndpoints: savedEps) }
                )
            case .remoteAssist:
                RemoteAssistView(store: store)
            case nil:
                emptyStage
            }
        }
    }

    private var topHeaderBar: some View {
        HStack(spacing: 10) {
            if let device = store.selectedDevice {
                CcStatusPill(
                    online: device.isOnline,
                    rttMs: device.isOnline ? store.rttMs(for: device).map(Int.init) : nil
                )

                Text(device.displayName)
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(device.isOnline ? CcPalette.textPrimary : CcPalette.textSecondary)
                    .lineLimit(1)

                peerMoreMenu(device)
            } else {
                Text(headerTitle)
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(CcPalette.textPrimary)
            }

            Spacer()

            // Floating monochrome utility pill (macOS 26+ Liquid Glass / macOS 14-15 hairline capsule)
            HStack(spacing: 2) {
                headerPillButton(icon: "rectangle.on.rectangle", help: "全部设备") {
                    store.selectedDestination = .allDevices
                }
                headerPillButton(
                    icon: store.isProbingPresence ? "arrow.triangle.2.circlepath" : "arrow.clockwise",
                    help: "刷新设备状态"
                ) {
                    refreshDevices()
                }
                headerPillButton(icon: "person.circle", help: "账户与网络设置") {
                    store.openSettings(tab: .network)
                }
                headerPillButton(icon: "line.3.horizontal", help: "设置 (⌘,)") {
                    store.openSettings(tab: .general)
                }
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .modifier(CcToolbarPillModifier())
        }
        .padding(.leading, 32)
        .padding(.trailing, 16)
        .frame(height: 52)
    }

    private func peerMoreMenu(_ device: DeviceItem) -> some View {
        let savedEps = Set(store.savedHosts.map(\.endpoint))
        let isSaved = device.observedAddress.map { savedEps.contains($0) } ?? false
        return Menu {
            Button("刷新在线状态") {
                if let addr = device.observedAddress {
                    Task { await store.probeSingleHost(endpoint: addr) }
                } else {
                    refreshDevices()
                }
            }
            if let addr = device.observedAddress {
                Button("复制设备地址 (\(addr))") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(addr, forType: .string)
                }
            }
            if store.rustDeskPeers.contains(where: { $0.id == device.id }) {
                Divider()
                Button(device.displayName.hasPrefix("★ ") ? "取消收藏" : "收藏设备") { toggleFavorite(device) }
                Button("修改设备别名…") { beginEditAddressBook(device) }
                Button("移除设备", role: .destructive) { revokeOrRemove(device, savedEndpoints: savedEps) }
            } else if isSaved {
                Divider()
                Button("移除设备", role: .destructive) {
                    if let address = device.observedAddress {
                        store.removeSavedHost(address)
                        if let first = store.ownedDevices.first {
                            store.selectedDestination = .device(first.id)
                        }
                    }
                }
            }
        } label: {
            Image(systemName: "ellipsis")
                .rotationEffect(.degrees(90))
                .font(.system(size: 13, weight: .bold))
                .foregroundStyle(CcPalette.textSecondary)
                .frame(width: 24, height: 24)
                .contentShape(Rectangle())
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

    private func headerPillButton(icon: String, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: 13.5, weight: .regular))
                .foregroundStyle(CcPalette.textPrimary.opacity(0.82))
                .frame(width: 30, height: 26)
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .help(help)
        .accessibilityLabel(help)
    }

    // MARK: - Single Device Hero Card (1:1 `MdSwiftDetailView`: 600×284 = 240 Hero + 1 Divider + 43 Tools)

    private func deviceDetailStage(_ device: DeviceItem) -> some View {
        let activeForThisDevice = store.activeSession?.device.id == device.id ? store.activeSession : nil
        let isLocalSelf = device.id == "local-this-mac"
        let isRustDesk = store.rustDeskPeers.contains { $0.id == device.id }
        let canLaunch = (device.isOnline || isRustDesk) && activeForThisDevice == nil

        return GeometryReader { viewport in
            let cardWidth = max(320, min(600, viewport.size.width - 80))
            let heroHeight = round(cardWidth / 2.5)

            ScrollView {
                VStack(spacing: 0) {
                    // Top Hero Preview Area (`aspectRatio 2.5`)
                    ZStack {
                        heroGradient(for: device.platform)

                        if !device.isOnline {
                            Color.white.opacity(0.22)
                        }

                        Image(systemName: platformSymbol(device.platform))
                            .font(.system(size: 52, weight: .light))
                            .foregroundStyle(.white.opacity(0.45))

                        if let session = activeForThisDevice {
                            Color.black.opacity(0.42)
                            VStack(spacing: 12) {
                                Image(systemName: "wifi")
                                    .font(.system(size: 26, weight: .semibold))
                                    .foregroundStyle(.white.opacity(0.85))
                                Text("已建立远程连接")
                                    .font(.system(size: 13))
                                    .foregroundStyle(.white.opacity(0.82))
                                Button("显示远控窗口") {
                                    openWindow(id: "stream-session", value: session.id)
                                }
                                .font(.system(size: 13, weight: .semibold))
                                .foregroundStyle(.white)
                                .padding(.horizontal, 18)
                                .frame(height: 30)
                                .background(CcPalette.accent, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                                .buttonStyle(.plain)
                            }
                        } else if canLaunch {
                            Button {
                                Task { await launchSession(device: device, viewOnly: false) }
                            } label: {
                                ZStack {
                                    Color.black.opacity(heroHovering ? 0.14 : 0)
                                    HStack(spacing: 8) {
                                        Text(isLocalSelf ? "本机画面自测" : "进入桌面")
                                            .font(.system(size: 16, weight: .semibold))
                                            .foregroundStyle(.white)
                                        Image(systemName: "arrow.right")
                                            .font(.system(size: 15, weight: .semibold))
                                            .foregroundStyle(.white)
                                    }
                                    .shadow(color: .black.opacity(0.28), radius: 6)
                                    .offset(x: heroHovering ? 4 : 0)
                                    .opacity(heroHovering ? 1 : 0.85)
                                    .frame(maxHeight: .infinity, alignment: .bottom)
                                    .padding(.bottom, 22)
                                }
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .onHover { hot in
                                withAnimation(.easeInOut(duration: 0.15)) {
                                    heroHovering = hot
                                }
                            }
                        } else if !device.isOnline {
                            VStack(spacing: 10) {
                                Button {
                                    if let addr = device.observedAddress {
                                        Task { await store.probeSingleHost(endpoint: addr) }
                                    }
                                } label: {
                                    Image(systemName: store.isProbingPresence ? "arrow.triangle.2.circlepath" : "power")
                                        .font(.system(size: 22, weight: .medium))
                                        .foregroundStyle(CcPalette.textPrimary)
                                        .frame(width: 56, height: 56)
                                        .background(.white.opacity(0.88), in: Circle())
                                        .shadow(color: .black.opacity(0.10), radius: 8, y: 2)
                                }
                                .buttonStyle(.plain)
                                .disabled(store.isProbingPresence || device.observedAddress == nil)

                                Text(store.isProbingPresence ? "正在检测设备在线状态…" : "设备离线 · 点击重新检测")
                                    .font(.system(size: 12))
                                    .foregroundStyle(.white.opacity(0.92))
                                    .shadow(color: .black.opacity(0.35), radius: 4)
                            }
                        }
                    }
                    .frame(width: cardWidth, height: heroHeight)
                    .clipped()

                    // 1pt Hairline Divider
                    Rectangle()
                        .fill(CcPalette.cardBorder)
                        .frame(height: 1)

                    // 43pt Crisp Horizontal Pinned Tool Strip (1:1 CC-Remote `tools`)
                    HStack(spacing: 0) {
                        if !isRustDesk {
                            toolStripItem(icon: "folder", label: "文件传输", enabled: device.isOnline) {
                                activeFileTransferDevice = device
                            }
                            toolVerticalDivider
                        }
                        toolStripItem(icon: "eye", label: "观看模式", enabled: canLaunch) {
                            Task { await launchSession(device: device, viewOnly: true) }
                        }
                        if !isRustDesk {
                            toolVerticalDivider
                            toolStripItem(icon: "terminal", label: "终端", enabled: device.isOnline) {
                                activeTerminalDevice = device
                            }
                            toolVerticalDivider
                            toolStripItem(icon: "arrow.left.arrow.right.square", label: "端口映射", enabled: device.isOnline) {
                                activePortForwardDevice = device
                            }
                        }
                        toolVerticalDivider
                        Button {
                            showQuickParamsPopover.toggle()
                        } label: {
                            Image(systemName: "square.grid.2x2")
                                .font(.system(size: 14, weight: .regular))
                                .foregroundStyle(CcPalette.textSecondary)
                                .frame(width: 52, height: 43)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .help("串流参数设置")
                        .accessibilityLabel("串流参数设置")
                        .popover(isPresented: $showQuickParamsPopover, arrowEdge: .bottom) {
                            quickStreamParamsPopover
                        }
                    }
                    .frame(height: 43)
                }
                .frame(width: cardWidth)
                .clipShape(RoundedRectangle(cornerRadius: CcRadius.outer))
                .modifier(CcCardModifier(pureBackground: true, radius: CcRadius.outer))
                .padding(.top, 30)
                .padding(.bottom, 28)
                .frame(maxWidth: .infinity)
            }
        }
    }

    private func toolStripItem(
        icon: String,
        label: String,
        enabled: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: icon)
                    .font(.system(size: 13.5, weight: .regular))
                Text(label)
                    .font(.system(size: 13, weight: .regular))
            }
            .foregroundStyle(enabled ? CcPalette.textPrimary : CcPalette.textMuted.opacity(0.55))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
    }

    private var toolVerticalDivider: some View {
        Rectangle()
            .fill(CcPalette.divider)
            .frame(width: 1, height: 18)
    }

    private func heroGradient(for platform: DevicePlatform) -> LinearGradient {
        switch platform {
        case .macos:
            LinearGradient(
                colors: [
                    Color(red: 0.94, green: 0.68, blue: 0.44),
                    Color(red: 0.48, green: 0.62, blue: 0.84),
                    Color(red: 0.22, green: 0.34, blue: 0.56),
                ],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
        case .windows:
            LinearGradient(
                colors: [
                    Color(red: 0.14, green: 0.42, blue: 0.88),
                    Color(red: 0.11, green: 0.56, blue: 0.72),
                    Color(red: 0.13, green: 0.21, blue: 0.36),
                ],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
        default:
            LinearGradient(
                colors: [
                    Color(red: 0.26, green: 0.35, blue: 0.52),
                    Color(red: 0.15, green: 0.20, blue: 0.30),
                ],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
        }
    }

    private var quickStreamParamsPopover: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("串流画质与帧率")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(CcPalette.textPrimary)

            Picker("目标帧率", selection: $store.settings.targetFps) {
                ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                    Text("\(fps) FPS").monospacedDigit().tag(fps)
                }
            }
            .pickerStyle(.segmented)
            .controlSize(.small)

            HStack {
                Text("目标码率")
                    .font(.caption)
                    .foregroundStyle(CcPalette.textSecondary)
                Spacer()
                Text("\(Int(store.settings.bitrateMbps)) Mbps")
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(CcPalette.textPrimary)
            }
            Slider(
                value: Binding(
                    get: { Double(store.settings.bitrateKbps) / 1000.0 },
                    set: { store.settings.bitrateKbps = Int(($0 * 1000.0).rounded()) }
                ),
                in: 4...200,
                step: 2
            )

            Picker("视频编码", selection: $store.settings.codec) {
                ForEach(VideoCodec.allCases) { codec in
                    Text(codec.displayName).tag(codec)
                }
            }
            .controlSize(.small)
        }
        .padding(16)
        .frame(width: 280)
    }

    private var emptyStage: some View {
        VStack(spacing: 10) {
            Image(systemName: "desktopcomputer")
                .font(.system(size: 36, weight: .light))
                .foregroundStyle(CcPalette.textMuted)
            Text("请从左侧选择一台设备")
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(CcPalette.textSecondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func refreshDevices() {
        Task {
            await store.probeAllSavedHosts()
            do { try await store.refreshRustDeskPeers() }
            catch { store.alertMessage = error.localizedDescription }
        }
    }

    private func launchSession(device: DeviceItem, viewOnly: Bool) async {
        if store.rustDeskPeers.contains(where: { $0.id == device.id }) {
            rustDeskPassword = ""
            rustDeskViewOnly = viewOnly
            rustDeskConnection = device
            return
        }
        if let session = await store.connect(device: device, viewOnly: viewOnly) {
            openWindow(id: "stream-session", value: session.id)
        }
    }

    private func toggleFavorite(_ device: DeviceItem) {
        guard let peer = store.rustDeskPeers.first(where: { $0.id == device.id }) else { return }
        Task { await store.changeRustDeskPeer("set_peer_favorite", id: peer.id, favorite: peer.favorite != true) }
    }

    private func beginEditAddressBook(_ device: DeviceItem) {
        guard let peer = store.rustDeskPeers.first(where: { $0.id == device.id }) else { return }
        rustDeskAlias = peer.alias ?? ""
        editingRustDeskPeer = device
    }

    private func revokeOrRemove(_ device: DeviceItem, savedEndpoints: Set<String>) {
        if let endpoint = device.observedAddress, savedEndpoints.contains(endpoint) {
            store.removeSavedHost(endpoint)
            store.selectedDestination = .allDevices
        } else if store.rustDeskPeers.contains(where: { $0.id == device.id }) {
            Task { await store.changeRustDeskPeer("remove_peer", id: device.id) }
        }
    }

    private func platformSymbol(_ platform: DevicePlatform) -> String {
        switch platform {
        case .macos: "apple.logo"
        case .windows: "square.grid.2x2.fill"
        case .linux: "terminal.fill"
        case .ios: "iphone"
        case .android: "smartphone"
        }
    }
}

// MARK: - CC-Remote Sidebar Row (`MdSwiftSidebarRow`)

private struct CcSidebarRow: View {
    let label: String
    let symbol: String
    let isDevice: Bool
    var isGridIcon: Bool = false
    let online: Bool
    let selected: Bool
    var badgeCount: Int = 0
    let action: () -> Void

    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                if isDevice {
                    Circle()
                        .fill(online ? CcPalette.online : Color.clear)
                        .frame(width: 6, height: 6)
                        .padding(.leading, 8)
                } else {
                    Spacer().frame(width: 14)
                }

                if isGridIcon {
                    Image(systemName: symbol)
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(CcPalette.accent)
                        .frame(width: 20, height: 20)
                } else {
                    Image(systemName: symbol)
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.white)
                        .frame(width: 20, height: 20)
                        .background(
                            RoundedRectangle(cornerRadius: 5, style: .continuous)
                                .fill(isDevice && !online ? CcPalette.offlineTile : CcPalette.accent)
                        )
                }

                Text(label)
                    .font(.system(size: 14, weight: (isDevice && !online) ? .regular : .medium))
                    .foregroundStyle((isDevice && !online) ? CcPalette.textMuted : CcPalette.textPrimary)
                    .lineLimit(1)

                Spacer(minLength: 4)

                if badgeCount > 0 {
                    HStack(spacing: 3) {
                        Image(systemName: "rectangle.on.rectangle")
                            .font(.system(size: 9, weight: .semibold))
                        Text("\(badgeCount)")
                            .font(.system(size: 11, weight: .semibold).monospacedDigit())
                    }
                    .foregroundStyle(CcPalette.accent)
                    .padding(.horizontal, 6)
                    .frame(height: 18)
                    .background(CcPalette.accentSoft, in: Capsule())
                }
            }
            .padding(.trailing, 8)
            .frame(height: 34)
            .background(
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .fill(selected ? CcPalette.sidebarSelected : (hovering ? CcPalette.sidebarHover : Color.clear))
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .onHover { hovering = $0 }
    }
}

private struct CcToolbarPillModifier: ViewModifier {
    func body(content: Content) -> some View {
        content.modifier(CcGlassSurface(shape: RoundedRectangle(cornerRadius: CcRadius.inner),
                                        material: .ultraThinMaterial, interactive: true, shadowOpacity: 0.06))
    }
}
