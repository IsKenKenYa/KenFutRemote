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
    @State private var activeFileTransferDevice: DeviceItem?
    @State private var activeTerminalDevice: DeviceItem?
    @State private var activePortForwardDevice: DeviceItem?
    @State private var addressBookEditDevice: DeviceItem?
    @State private var addressBookAliasDraft = ""
    @State private var addressBookGroupDraft = ""
    @State private var addressBookTagsDraft: [String] = []
    @State private var addressBookNotesDraft = ""
    @State private var addressBookFavDraft = false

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
        .sheet(item: $addressBookEditDevice) { device in
            VStack(alignment: .leading, spacing: 14) {
                Text("编辑地址簿备注与分组")
                    .font(.headline)
                TextField("设备别名", text: $addressBookAliasDraft)
                    .textFieldStyle(.roundedBorder)
                TextField("所属分组", text: $addressBookGroupDraft)
                    .textFieldStyle(.roundedBorder)
                HStack {
                    Spacer()
                    Button("取消") { addressBookEditDevice = nil }
                    Button("保存") {
                        let target = device
                        let alias = addressBookAliasDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                        let group = addressBookGroupDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                        let tags = addressBookTagsDraft
                        let notes = addressBookNotesDraft
                        let fav = addressBookFavDraft
                        addressBookEditDevice = nil
                        Task {
                            do {
                                _ = try await store.accountAuth.upsertAddressBookEntry(
                                    deviceId: target.id,
                                    alias: alias,
                                    groupName: group,
                                    tags: tags,
                                    notes: notes,
                                    favorite: fav
                                )
                                let finalAlias = alias.isEmpty ? target.displayName.replacingOccurrences(of: "★ ", with: "") : alias
                                applyDeviceDisplayName(device: target, displayName: fav ? "★ \(finalAlias)" : finalAlias)
                            } catch {
                                store.alertMessage = "更新地址簿失败：\(error.localizedDescription)"
                            }
                        }
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
            .padding(20)
            .frame(width: 340)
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
                .frame(height: 40)

            sidebarHostStatusCard
                .padding(.horizontal, 12)
                .padding(.bottom, 12)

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

    private var sidebarHostStatusCard: some View {
        let isHostingActive = store.allowRemoteAssist || store.allowUnattendedPaired
        let activeSession = store.activeSession
        let title = activeSession != nil
            ? "远控会话进行中"
            : (isHostingActive ? "本机服务已就绪" : "本机远控已暂停")
        let subtitle = activeSession != nil
            ? "正在控制 \(activeSession!.device.displayName)"
            : (isHostingActive ? "单端口 :52888 · 免码/协助待命" : "点击前往开启远程协助")

        return Button {
            if let session = activeSession {
                openWindow(id: "stream-session", value: session.id)
            } else {
                store.selectedDestination = .remoteAssist
            }
        } label: {
            HStack(alignment: .top, spacing: 8) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        Circle()
                            .fill(activeSession != nil || isHostingActive ? Color.white : Color.secondary)
                            .frame(width: 6.5, height: 6.5)
                        Text(title)
                            .font(.system(size: 13.5, weight: .bold))
                            .foregroundStyle(activeSession != nil || isHostingActive ? .white : .primary)
                    }
                    Text(subtitle)
                        .font(.system(size: 11))
                        .foregroundStyle(activeSession != nil || isHostingActive ? .white.opacity(0.86) : .secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                Image(systemName: activeSession != nil ? "arrow.up.forward.square" : "chevron.right")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(activeSession != nil || isHostingActive ? Color.white.opacity(0.85) : Color.secondary)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                (activeSession != nil || isHostingActive)
                    ? AnyShapeStyle(
                        LinearGradient(
                            colors: [
                                Color(red: 0.14, green: 0.50, blue: 0.99),
                                Color(red: 0.24, green: 0.62, blue: 1.0),
                            ],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
                    : AnyShapeStyle(Color.primary.opacity(0.06)),
                in: RoundedRectangle(cornerRadius: 11, style: .continuous)
            )
            .shadow(
                color: (activeSession != nil || isHostingActive) ? Color.blue.opacity(0.18) : .clear,
                radius: 8,
                y: 3
            )
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .accessibilityLabel("\(title)，\(subtitle)")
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
                } else if !device.isOnline {
                    Text("离线")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(.quaternary, in: Capsule())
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
                let savedEps = Set(store.savedHosts.map(\.endpoint))
                DeviceGridView(
                    devices: store.allKnownDevices,
                    savedEndpoints: savedEps,
                    pairedEndpoints: Set(store.savedHosts.filter(\.paired).map(\.endpoint)),
                    hasAccount: store.signedInUser != nil,
                    onRefresh: {
                        Task {
                            await store.probeAllSavedHosts()
                            if !store.serverUserId.isEmpty { await store.syncFromServer() }
                        }
                    },
                    onConnect: { device in
                        Task { await launchSession(device: device, viewOnly: false) }
                    },
                    onFileTransfer: { device in
                        activeFileTransferDevice = device
                    },
                    onTerminal: { device in
                        activeTerminalDevice = device
                    },
                    onToggleFavorite: { device in
                        let isFav = device.displayName.hasPrefix("★ ")
                        let cleanAlias = isFav ? String(device.displayName.dropFirst(2)) : device.displayName
                        Task {
                            do {
                                let existing = try await store.accountAuth.listAddressBook().first { $0.device_id == device.id }
                                let keptAlias = (existing?.alias.isEmpty == false) ? existing!.alias : cleanAlias
                                _ = try await store.accountAuth.upsertAddressBookEntry(
                                    deviceId: device.id,
                                    alias: keptAlias,
                                    groupName: existing?.group_name ?? "",
                                    tags: existing?.tags ?? [],
                                    notes: existing?.notes ?? "",
                                    favorite: !isFav
                                )
                                applyDeviceDisplayName(device: device, displayName: isFav ? keptAlias : "★ \(keptAlias)")
                            } catch {
                                store.alertMessage = "更新地址簿收藏失败：\(error.localizedDescription)"
                            }
                        }
                    },
                    onEditAddressBook: { device in
                        let isFav = device.displayName.hasPrefix("★ ")
                        let cleanAlias = isFav ? String(device.displayName.dropFirst(2)) : device.displayName
                        Task {
                            do {
                                let existing = try await store.accountAuth.listAddressBook().first { $0.device_id == device.id }
                                addressBookAliasDraft = (existing?.alias.isEmpty == false) ? existing!.alias : cleanAlias
                                addressBookGroupDraft = existing?.group_name ?? ""
                                addressBookTagsDraft = existing?.tags ?? []
                                addressBookNotesDraft = existing?.notes ?? ""
                                addressBookFavDraft = existing?.favorite ?? isFav
                                addressBookEditDevice = device
                            } catch {
                                store.alertMessage = "读取地址簿失败：\(error.localizedDescription)"
                            }
                        }
                    },
                    onRevokeOrRemove: { device in
                        if let addr = device.observedAddress, savedEps.contains(addr) {
                            store.removeSavedHost(addr)
                        } else if store.signedInUser != nil && device.ownerUsername == nil {
                            Task { _ = await store.revokeAccountDevice(deviceId: device.id) }
                        }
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
                    if device.isOnline {
                        Circle()
                            .fill(Color.green)
                            .frame(width: 7, height: 7)
                    } else {
                        Image(systemName: "wifi.slash")
                            .font(.system(size: 10, weight: .semibold))
                    }
                    if device.isOnline, let rtt = store.rttMs(for: device) {
                        Text("在线 · \(rtt) ms")
                            .font(.system(size: 12, weight: .semibold).monospacedDigit())
                    } else {
                        Text(device.isOnline ? "在线" : "离线")
                            .font(.system(size: 12, weight: .semibold))
                    }
                }
                .foregroundStyle(device.isOnline ? Color.green : Color.secondary)
                .padding(.horizontal, 10)
                .padding(.vertical, 4)
                .background(
                    Capsule().fill(device.isOnline ? Color.green.opacity(0.14) : Color.secondary.opacity(0.14))
                )

                Text(device.displayName)
                    .font(.system(size: 16, weight: .bold))
                    .lineLimit(1)

                Menu {
                    Button("进入控制") {
                        Task { await launchSession(device: device, viewOnly: false) }
                    }
                    .disabled(!device.isOnline)
                    Button("仅观看模式") {
                        Task { await launchSession(device: device, viewOnly: true) }
                    }
                    .disabled(!device.isOnline)
                    if device.id != "local-this-mac", let addr = device.observedAddress {
                        Button("立即重新检测在线状态") {
                            Task { await store.probeSingleHost(endpoint: addr) }
                        }
                    }
                    Divider()
                    Button("复制设备 ID") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(device.id, forType: .string)
                    }
                    if store.signedInUser != nil, device.id != "local-this-mac" {
                        let isFav = device.displayName.hasPrefix("★ ")
                        let cleanAlias = isFav ? String(device.displayName.dropFirst(2)) : device.displayName
                        Button(isFav ? "取消地址簿收藏" : "收藏到地址簿") {
                            Task {
                                do {
                                    let existing = try await store.accountAuth.listAddressBook().first { $0.device_id == device.id }
                                    let keptAlias = (existing?.alias.isEmpty == false) ? existing!.alias : cleanAlias
                                    let keptGroup = existing?.group_name ?? ""
                                    let keptTags = existing?.tags ?? []
                                    let keptNotes = existing?.notes ?? ""
                                    _ = try await store.accountAuth.upsertAddressBookEntry(
                                        deviceId: device.id,
                                        alias: keptAlias,
                                        groupName: keptGroup,
                                        tags: keptTags,
                                        notes: keptNotes,
                                        favorite: !isFav
                                    )
                                    applyDeviceDisplayName(device: device, displayName: isFav ? keptAlias : "★ \(keptAlias)")
                                } catch {
                                    store.alertMessage = "更新地址簿收藏失败：\(error.localizedDescription)"
                                }
                            }
                        }
                        Button("编辑备注与分组…") {
                            Task {
                                do {
                                    let existing = try await store.accountAuth.listAddressBook().first { $0.device_id == device.id }
                                    addressBookAliasDraft = (existing?.alias.isEmpty == false) ? existing!.alias : cleanAlias
                                    addressBookGroupDraft = existing?.group_name ?? ""
                                    addressBookTagsDraft = existing?.tags ?? []
                                    addressBookNotesDraft = existing?.notes ?? ""
                                    addressBookFavDraft = existing?.favorite ?? isFav
                                    addressBookEditDevice = device
                                } catch {
                                    store.alertMessage = "读取地址簿失败：\(error.localizedDescription)"
                                }
                            }
                        }
                        if device.ownerUsername == nil {
                            Button("从账号吊销设备", role: .destructive) {
                                Task {
                                    let revoked = await store.revokeAccountDevice(deviceId: device.id)
                                    if revoked, let first = store.ownedDevices.first {
                                        store.selectedDestination = .device(first.id)
                                    }
                                }
                            }
                        }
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

            // Floating pill utility group (macOS 26+ native Liquid Glass with macOS 14/15 fallback)
            HStack(spacing: 2) {
                headerPillButton(icon: "rectangle.stack", help: "全部设备") {
                    store.selectedDestination = .allDevices
                }
                headerPillButton(
                    icon: (store.isSyncing || store.isProbingPresence) ? "arrow.triangle.2.circlepath" : "arrow.clockwise",
                    help: "检测设备在线状态并同步"
                ) {
                    Task {
                        await store.probeAllSavedHosts()
                        if !store.serverUserId.isEmpty {
                            await store.syncFromServer()
                        }
                    }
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
            .modifier(ToolbarPillGlassModifier())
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
        .accessibilityLabel(help)
    }

    // MARK: - Single Device Workstation Stage (Original KenFutRemote Layout)

    private func deviceDetailStage(_ device: DeviceItem) -> some View {
        let activeForThisDevice = store.activeSession?.device.id == device.id ? store.activeSession : nil

        return ScrollView {
            VStack(spacing: 16) {
                if store.permissions.missingHostPermissionsCount > 0 {
                    permissionMissingBanner
                }

                if let session = activeForThisDevice {
                    activeSessionBanner(session)
                }

                deviceOverviewCard(device: device, activeSession: activeForThisDevice)
                streamTelemetryProfileCard(device: device)
            }
            .padding(.horizontal, 28)
            .padding(.vertical, 22)
            .frame(maxWidth: 820)
            .frame(maxWidth: .infinity)
        }
    }

    private func deviceOverviewCard(
        device: DeviceItem,
        activeSession: ActiveStreamSession?
    ) -> some View {
        let isLocalSelf = device.id == "local-this-mac"
        let rtt = store.rttMs(for: device)

        return VStack(alignment: .leading, spacing: 18) {
            HStack(alignment: .center, spacing: 16) {
                // Large crisp platform emblem
                ZStack {
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .fill(
                            device.isOnline
                                ? LinearGradient(
                                    colors: [Color(red: 0.10, green: 0.45, blue: 0.92), Color(red: 0.08, green: 0.62, blue: 0.68)],
                                    startPoint: .topLeading,
                                    endPoint: .bottomTrailing
                                )
                                : LinearGradient(
                                    colors: [Color.secondary.opacity(0.28), Color.secondary.opacity(0.18)],
                                    startPoint: .topLeading,
                                    endPoint: .bottomTrailing
                                )
                        )
                        .frame(width: 56, height: 56)

                    Image(systemName: platformLargeSymbol(device.platform))
                        .font(.system(size: 24, weight: .semibold))
                        .foregroundStyle(device.isOnline ? .white : .secondary)
                }

                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 8) {
                        Text(device.displayName)
                            .font(.system(size: 19, weight: .bold))
                            .foregroundStyle(device.isOnline ? .primary : .secondary)

                        if store.isDevicePaired(device) {
                            Text("已配对 · 免码")
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(.green)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 2.5)
                                .background(Color.green.opacity(0.13), in: Capsule())
                        }
                    }

                    HStack(spacing: 10) {
                        Label(device.platform.displayName, systemImage: "desktopcomputer")
                        if let addr = device.observedAddress, !isLocalSelf {
                            Label(addr, systemImage: "network")
                        } else {
                            Text(device.resolutionHint)
                        }
                        if device.isOnline, let rtt {
                            Label("\(rtt) ms", systemImage: "bolt.fill")
                                .foregroundStyle(.green)
                        }
                    }
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
                }

                Spacer()

                // Action cluster adapts cleanly to Active / Online / Offline state
                HStack(spacing: 8) {
                    if let session = activeSession {
                        Button("显示远控窗口") {
                            openWindow(id: "stream-session", value: session.id)
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)
                    } else if device.isOnline {
                        Button {
                            Task { await launchSession(device: device, viewOnly: false) }
                        } label: {
                            Label(isLocalSelf ? "本机画面自测" : "进入远控", systemImage: "play.fill")
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)

                        Button("仅观看") {
                            Task { await launchSession(device: device, viewOnly: true) }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.large)
                    } else {
                        Button {
                            if let addr = device.observedAddress {
                                Task { await store.probeSingleHost(endpoint: addr) }
                            }
                        } label: {
                            if store.isProbingPresence {
                                ProgressView().controlSize(.small)
                            } else {
                                Label("重新检测", systemImage: "arrow.clockwise")
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)
                        .disabled(store.isProbingPresence || device.observedAddress == nil)

                        Button("进入远控") {}
                            .buttonStyle(.bordered)
                            .controlSize(.large)
                            .disabled(true)
                    }
                }
            }

            if !device.isOnline {
                Divider().opacity(0.45)

                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 8) {
                        Image(systemName: "wifi.slash")
                            .foregroundStyle(.secondary)
                        Text("目标设备当前离线，暂时无法建立远控会话")
                            .font(.system(size: 13, weight: .semibold))
                        Spacer()
                        if let checked = store.lastPresenceCheckAt {
                            Text("上次检测 \(checked.formatted(date: .omitted, time: .shortened))")
                                .font(.caption2.monospacedDigit())
                                .foregroundStyle(.tertiary)
                        }
                    }

                    HStack(spacing: 10) {
                        offlineChecklistBadge("1. 确认对端设备已开机唤醒")
                        offlineChecklistBadge("2. 确认对端 KenFutRemote 运行中")
                        offlineChecklistBadge("3. 确认放行 UDP 52888")
                    }
                }
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 11, style: .continuous))
            }
        }
        .padding(22)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
    }

    private func offlineChecklistBadge(_ text: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundStyle(.secondary)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(Color(nsColor: .windowBackgroundColor).opacity(0.8), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
    }

    private func streamTelemetryProfileCard(device: DeviceItem) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("串流配置与通道能力")
                    .font(.system(size: 13.5, weight: .semibold))
                Spacer()
                Button {
                    showQuickParamsPopover.toggle()
                } label: {
                    Label("调整参数", systemImage: "slider.horizontal.3")
                        .font(.caption.weight(.medium))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .popover(isPresented: $showQuickParamsPopover, arrowEdge: .bottom) {
                    quickParamsPopover
                }
            }

            HStack(spacing: 12) {
                specMetricTile(title: "传输通道", value: "\(device.route.shortLabel) :52888")
                specMetricTile(title: "视频编码", value: "\(store.settings.codec.displayName) · \(store.settings.targetFps) FPS")
                specMetricTile(title: "码率上限", value: "\(Int(store.settings.bitrateMbps)) Mbps")
                specMetricTile(title: "加密与认证", value: "TLS 1.3 · E2EE")
            }

            Divider().opacity(0.35)

            HStack(spacing: 10) {
                capabilityButton(icon: "doc.on.clipboard", title: "双向剪贴板", enabled: device.isOnline) {
                    store.alertMessage = "双向剪贴板同步已集成在单端口 :52888 远控会话中，进入远控后自动双向同步。"
                }
                capabilityButton(icon: "folder", title: "文件传输", enabled: device.isOnline) {
                    activeFileTransferDevice = device
                }
                capabilityButton(icon: "terminal", title: "远程终端", enabled: device.isOnline) {
                    activeTerminalDevice = device
                }
                capabilityButton(icon: "point.3.connected.trianglepath.dotted", title: "端口映射", enabled: device.isOnline) {
                    activePortForwardDevice = device
                }
                Spacer()
            }
        }
        .padding(20)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
    }

    private func specMetricTile(title: String, value: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title)
                .font(.caption2)
                .foregroundStyle(.secondary)
            Text(value)
                .font(.system(size: 12.5, weight: .semibold).monospacedDigit())
                .lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(Color(nsColor: .windowBackgroundColor).opacity(0.75), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
    }

    private func capabilityButton(icon: String, title: String, enabled: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Label(title, systemImage: icon)
                .font(.caption.weight(.medium))
        }
        .buttonStyle(.bordered)
        .controlSize(.small)
        .disabled(!enabled)
    }

    private func platformLargeSymbol(_ platform: DevicePlatform) -> String {
        switch platform {
        case .macos: "apple.logo"
        case .windows: "pc"
        case .linux: "terminal"
        case .ios: "iphone"
        case .android: "smartphone"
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

    private func applyDeviceDisplayName(device: DeviceItem, displayName: String) {
        let updated = DeviceItem(
            id: device.id,
            displayName: displayName,
            platform: device.platform,
            isOnline: device.isOnline,
            route: device.route,
            observedAddress: device.observedAddress,
            resolutionHint: device.resolutionHint,
            ownerUsername: device.ownerUsername,
            sharePermission: device.sharePermission,
            maxRelayBitrateKbps: device.maxRelayBitrateKbps,
            lanSessionId: device.lanSessionId,
            lanSpkiPin: device.lanSpkiPin,
            mediaPort: device.mediaPort
        )
        if let idx = store.sharedDevices.firstIndex(where: { $0.id == device.id }) {
            store.sharedDevices[idx] = updated
        } else {
            store.upsertInMemoryDevice(updated)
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

/// 顶栏悬浮工具胶囊：macOS 26+ 使用原生 Liquid Glass，旧版 macOS 回退为系统控件背景与细边框。
private struct ToolbarPillGlassModifier: ViewModifier {
    func body(content: Content) -> some View {
        if #available(macOS 26.0, *) {
            content.glassEffect(.regular.interactive(), in: Capsule())
        } else {
            content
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
    }
}
