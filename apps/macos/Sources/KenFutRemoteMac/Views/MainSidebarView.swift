// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 主窗口双栏架构（232pt 侧栏 + 52pt 顶栏 + 主内容区），遵循 kfr-design-system.html 规范。

import AppKit
import SwiftUI

enum MainSheetModal: Identifiable {
    case fileTransfer(DeviceItem)
    case terminal(DeviceItem)
    case portForward(DeviceItem)

    var id: String {
        switch self {
        case .fileTransfer(let dev): "file-\(dev.id)"
        case .terminal(let dev): "term-\(dev.id)"
        case .portForward(let dev): "port-\(dev.id)"
        }
    }
}

struct MainSidebarView: View {
    @Bindable var store: AppStore
    @Environment(\.openWindow) private var openWindow
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @State private var ownedExpanded = true
    @State private var sharedExpanded = true
    @State private var assistExpanded = true
    @State private var showQuickParamsPopover = false
    @State private var activeModal: MainSheetModal?
    @State private var rustDeskConnection: DeviceItem?
    @State private var rustDeskViewOnly = false
    @State private var rustDeskPassword = ""
    @State private var editingRustDeskPeer: DeviceItem?
    @State private var rustDeskAlias = ""

    var body: some View {
        HStack(spacing: 0) {
            sidebar
                .frame(width: 232)
                .frame(maxHeight: .infinity)
                .background(CcPalette.bgSidebar)

            Rectangle()
                .fill(CcPalette.borderHairline)
                .frame(width: 1)

            mainStage
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(CcPalette.bgContent)
        }
        .ignoresSafeArea(.container, edges: .top)
        .task {
            await store.bootstrap()
        }
        .onChange(of: store.settingsOpenRequestToken) { _, _ in
            openWindow(id: "settings")
        }
        .sheet(item: $rustDeskConnection) { device in
            rustDeskConnectSheet(device)
        }
        .sheet(item: $editingRustDeskPeer) { device in
            rustDeskAliasSheet(device)
        }
        .sheet(item: $activeModal) { modal in
            modalSheetContent(modal)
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
            Spacer().frame(height: 44)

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
                        ForEach(store.ownedDevices) { device in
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

                    if !store.rustDeskDevices.isEmpty {
                        sidebarSection(title: "RustDesk 设备", isExpanded: $sharedExpanded) {
                            ForEach(store.rustDeskDevices) { device in
                                KfrSidebarDeviceRow(
                                    device: device,
                                    selected: store.selectedDestination == .device(device.id),
                                    activeSessionCount: store.activeSession?.device.id == device.id ? 1 : 0
                                ) {
                                    store.selectedDestination = .device(device.id)
                                }
                            }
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

            sidebarFooter
        }
    }

    private func activeSessionBanner(_ session: ActiveStreamSession) -> some View {
        Button {
            openWindow(id: "stream-session", value: session.id)
        } label: {
            HStack(spacing: CcSpace.s2) {
                CcStatusDot(color: CcPalette.overlayLiveDot)
                VStack(alignment: .leading, spacing: 2) {
                    Text("远程控制中")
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
        .accessibilityLabel("返回正在进行的远控会话：\(session.device.displayName)")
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
                    store.openSettings(tab: .permissions)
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
            .padding(.top, CcSpace.s3)

            if isExpanded.wrappedValue {
                content()
            }
        }
    }

    private var sidebarFooter: some View {
        HStack(spacing: CcSpace.s2) {
            Button {
                store.openSettings(tab: .network)
            } label: {
                HStack(spacing: CcSpace.s2) {
                    Circle()
                        .fill(CcPalette.bgSelected)
                        .frame(width: 24, height: 24)
                        .overlay {
                            Image(systemName: KfrIcon.account.rawValue)
                                .font(.system(size: 13))
                                .foregroundStyle(CcPalette.accentText)
                        }
                    Text(store.rustDeskAccount ?? "未登录账号")
                        .font(CcType.footnote)
                        .foregroundStyle(store.rustDeskAccount == nil ? CcPalette.textSecondary : CcPalette.textPrimary)
                        .lineLimit(1)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("账户与网络设置")

            Spacer()

            KfrIconButton(icon: .settings, label: "设置 (⌘,)") {
                store.openSettings(tab: .general)
            }
        }
        .padding(.horizontal, CcSpace.s3)
        .padding(.vertical, 10)
        .overlay(alignment: .top) {
            Rectangle()
                .fill(CcPalette.borderHairline)
                .frame(height: 1)
        }
    }

    // MARK: - Right Stage & Top Header Bar

    private var mainStage: some View {
        VStack(spacing: 0) {
            topHeaderBar

            switch store.selectedDestination {
            case .device:
                if let device = store.selectedDevice {
                    DeviceDetailView(
                        store: store,
                        device: device,
                        onLaunchSession: { dev, viewOnly in
                            Task { await launchSession(device: dev, viewOnly: viewOnly) }
                        },
                        onOpenStreamWindow: { sessionId in
                            openWindow(id: "stream-session", value: sessionId)
                        },
                        onOpenFileTransfer: { dev in activeModal = .fileTransfer(dev) },
                        onOpenTerminal: { dev in activeModal = .terminal(dev) },
                        onOpenPortForward: { dev in activeModal = .portForward(dev) }
                    )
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
                    rttProvider: { store.rttMs(for: $0) },
                    onRefresh: { refreshDevices() },
                    onSelect: { device in store.selectedDestination = .device(device.id) },
                    onConnect: { device in Task { await launchSession(device: device, viewOnly: false) } },
                    onWatch: { device in Task { await launchSession(device: device, viewOnly: true) } },
                    onFileTransfer: { device in activeModal = .fileTransfer(device) },
                    onTerminal: { device in activeModal = .terminal(device) },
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
        HStack(spacing: CcSpace.s3) {
            if let device = store.selectedDevice {
                CcStatusPill(
                    online: device.isOnline,
                    rttMs: device.isOnline ? store.rttMs(for: device).map(Int.init) : nil
                )

                Text(device.displayName)
                    .font(CcType.title3)
                    .foregroundStyle(device.isOnline ? CcPalette.textPrimary : CcPalette.textSecondary)
                    .lineLimit(1)

                peerMoreMenu(device)
            } else {
                Text(headerTitle)
                    .font(CcType.title3)
                    .foregroundStyle(CcPalette.textPrimary)

                if store.selectedDestination == .allDevices {
                    let count = store.allKnownDevices.count
                    let onlineCount = store.allKnownDevices.count(where: \.isOnline)
                    KfrTagBadge(text: "\(count) 台 · \(onlineCount) 台在线")
                }
            }

            Spacer()

            HStack(spacing: 2) {
                if store.selectedDevice != nil {
                    KfrIconButton(icon: .monitor, label: "串流参数设置") {
                        showQuickParamsPopover.toggle()
                    }
                    .popover(isPresented: $showQuickParamsPopover, arrowEdge: .bottom) {
                        quickStreamParamsPopover
                    }
                }

                KfrIconButton(icon: .refresh, label: "刷新设备状态") {
                    refreshDevices()
                }

                KfrIconButton(icon: .diagnostics, label: "诊断与日志") {
                    store.openSettings(tab: .diagnostics)
                }

                KfrIconButton(icon: .allDevices, label: "全部设备") {
                    store.selectedDestination = .allDevices
                }
            }
        }
        .padding(.leading, CcSpace.s6)
        .padding(.trailing, CcSpace.s3)
        .frame(height: 52)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(CcPalette.borderHairline)
                .frame(height: 1)
        }
    }

    private func peerMoreMenu(_ device: DeviceItem) -> some View {
        let savedEps = Set(store.savedHosts.map(\.endpoint))
        let isSaved = device.observedAddress.map { savedEps.contains($0) } ?? false
        return Menu {
            Button("刷新在线状态", systemImage: KfrIcon.refresh.rawValue) {
                if let addr = device.observedAddress {
                    Task { await store.probeSingleHost(endpoint: addr) }
                } else {
                    refreshDevices()
                }
            }
            if let addr = device.observedAddress {
                Button("复制设备地址 (\(addr))", systemImage: KfrIcon.copy.rawValue) {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(addr, forType: .string)
                }
            }
            if store.rustDeskPeers.contains(where: { $0.id == device.id }) {
                Divider()
                Button(
                    device.displayName.hasPrefix("★ ") ? "取消收藏" : "收藏设备",
                    systemImage: KfrIcon.favorite.rawValue
                ) { toggleFavorite(device) }
                Button("编辑别名…", systemImage: KfrIcon.edit.rawValue) { beginEditAddressBook(device) }
                Divider()
                Button("移除设备", systemImage: KfrIcon.delete.rawValue, role: .destructive) {
                    revokeOrRemove(device, savedEndpoints: savedEps)
                }
            } else if isSaved {
                Divider()
                Button("移除设备", systemImage: KfrIcon.delete.rawValue, role: .destructive) {
                    if let address = device.observedAddress {
                        store.removeSavedHost(address)
                        if let first = store.ownedDevices.first {
                            store.selectedDestination = .device(first.id)
                        }
                    }
                }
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
            Text("串流画质与帧率")
                .font(CcType.bodySemibold)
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
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)
                Spacer()
                Text("\(Int(store.settings.bitrateMbps)) Mbps")
                    .font(CcType.footnoteMedium.monospacedDigit())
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

    private func rustDeskConnectSheet(_ device: DeviceItem) -> some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            Text("连接 \(device.displayName)")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)
            SecureField("设备密码（已保存信任可留空）", text: $rustDeskPassword)
                .textFieldStyle(.roundedBorder)
            HStack {
                Button("取消") { rustDeskConnection = nil }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                Spacer()
                Button("连接") {
                    let session = store.openRustDeskSession(
                        peerId: device.id,
                        password: rustDeskPassword,
                        platform: device.platform,
                        viewOnly: rustDeskViewOnly
                    )
                    rustDeskConnection = nil
                    rustDeskPassword = ""
                    openWindow(id: "stream-session", value: session.id)
                }
                .buttonStyle(KfrActionButtonStyle(variant: .primary))
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(CcSpace.s5)
        .frame(width: 340)
    }

    private func rustDeskAliasSheet(_ device: DeviceItem) -> some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            Text("编辑设备别名")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)
            TextField("设备别名", text: $rustDeskAlias)
                .textFieldStyle(.roundedBorder)
            HStack {
                Button("取消") { editingRustDeskPeer = nil }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                Spacer()
                Button("保存") {
                    let alias = rustDeskAlias.trimmingCharacters(in: .whitespacesAndNewlines)
                    editingRustDeskPeer = nil
                    Task { await store.changeRustDeskPeer("set_peer_alias", id: device.id, alias: alias) }
                }
                .buttonStyle(KfrActionButtonStyle(variant: .primary))
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(CcSpace.s5)
        .frame(width: 340)
    }

    @ViewBuilder
    private func modalSheetContent(_ modal: MainSheetModal) -> some View {
        switch modal {
        case .fileTransfer(let device):
            let trustedLocal = device.id == "local-this-mac"
                && device.ownerUsername == nil
                && device.observedAddress == nil
            FileTransferSplitView(
                device: device,
                isLocalDevice: trustedLocal,
                unifiedCore: store.unifiedCore,
                sidecar: SidecarClientBridge(rustCore: store.rustCore)
            ) {
                activeModal = nil
            }
        case .terminal(let device):
            let trustedLocal = device.id == "local-this-mac"
                && device.ownerUsername == nil
                && device.observedAddress == nil
            TerminalSessionView(
                device: device,
                isLocalDevice: trustedLocal,
                unifiedCore: store.unifiedCore,
                sidecar: SidecarClientBridge(rustCore: store.rustCore)
            ) {
                activeModal = nil
            }
        case .portForward(let device):
            PortForwardPanelView(
                device: device,
                rustCore: store.rustCore,
                unifiedCore: store.unifiedCore,
                sidecar: SidecarClientBridge(rustCore: store.rustCore)
            ) {
                activeModal = nil
            }
        }
    }

    // MARK: - Actions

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
}

// MARK: - Sidebar Rows

private struct KfrSidebarDeviceRow: View {
    let device: DeviceItem
    let selected: Bool
    let activeSessionCount: Int
    let action: () -> Void

    @State private var hovering = false

    private var cleanName: String {
        device.displayName.hasPrefix("★ ")
            ? String(device.displayName.dropFirst(2))
            : device.displayName
    }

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
        .onHover { hovering = $0 }
        .accessibilityLabel("\(cleanName)，\(device.isOnline ? "在线" : "离线")")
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
        .onHover { hovering = $0 }
    }
}
