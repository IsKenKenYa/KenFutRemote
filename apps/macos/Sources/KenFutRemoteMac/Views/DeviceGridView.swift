// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 全部设备网格视图，遵循 kfr-design-system.html .dcard 卡片规范。

import SwiftUI

struct DeviceGridView: View {
    let devices: [DeviceItem]
    let savedEndpoints: Set<String>
    let pairedEndpoints: Set<String>
    let rustDeskPeerIDs: Set<String>
    let rttProvider: (DeviceItem) -> UInt32?
    let onRefresh: () -> Void
    let onSelect: (DeviceItem) -> Void
    let onConnect: (DeviceItem) -> Void
    let onWatch: (DeviceItem) -> Void
    let onFileTransfer: (DeviceItem) -> Void
    let onTerminal: (DeviceItem) -> Void
    let onToggleFavorite: (DeviceItem) -> Void
    let onEditAddressBook: (DeviceItem) -> Void
    let onRevokeOrRemove: (DeviceItem) -> Void

    @State private var searchText = ""

    private var filteredDevices: [DeviceItem] {
        let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return devices }
        return devices.filter {
            $0.displayName.localizedStandardContains(query)
                || $0.id.localizedStandardContains(query)
                || ($0.observedAddress?.localizedStandardContains(query) ?? false)
        }
    }

    private let columns = [
        GridItem(.adaptive(minimum: 220, maximum: 280), spacing: CcSpace.s4)
    ]

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: CcSpace.s4) {
                headerRow

                if filteredDevices.isEmpty {
                    emptyState
                        .frame(maxWidth: .infinity)
                        .padding(.top, 64)
                } else {
                    LazyVGrid(columns: columns, spacing: CcSpace.s4) {
                        ForEach(filteredDevices) { device in
                            let isSavedDirect = device.observedAddress.map { savedEndpoints.contains($0) } ?? false
                            let isPaired = device.observedAddress.map { pairedEndpoints.contains($0) } ?? false
                            DeviceGridCard(
                                device: device,
                                rttMs: device.isOnline ? rttProvider(device).map(Int.init) : nil,
                                isSavedDirect: isSavedDirect,
                                isPaired: isPaired,
                                isRustDeskPeer: rustDeskPeerIDs.contains(device.id),
                                onSelect: { onSelect(device) },
                                onConnect: { onConnect(device) },
                                onWatch: { onWatch(device) },
                                onFileTransfer: { onFileTransfer(device) },
                                onTerminal: { onTerminal(device) },
                                onToggleFavorite: { onToggleFavorite(device) },
                                onEditAddressBook: { onEditAddressBook(device) },
                                onRevokeOrRemove: { onRevokeOrRemove(device) }
                            )
                        }
                    }
                }
            }
            .frame(maxWidth: 1120)
            .padding(.horizontal, CcSpace.s6)
            .padding(.vertical, CcSpace.s6)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var headerRow: some View {
        HStack(spacing: CcSpace.s3) {
            HStack(spacing: CcSpace.s2) {
                Image(systemName: KfrIcon.search.rawValue)
                    .font(.system(size: 13))
                    .foregroundStyle(CcPalette.textTertiary)
                    .accessibilityHidden(true)
                TextField("搜索设备名称、ID 或地址", text: $searchText)
                    .textFieldStyle(.plain)
                    .font(CcType.body)
                if !searchText.isEmpty {
                    Button {
                        searchText = ""
                    } label: {
                        Image(systemName: KfrIcon.close.rawValue)
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(CcPalette.textTertiary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("清空搜索")
                }
            }
            .padding(.horizontal, CcSpace.s3)
            .frame(maxWidth: 280, minHeight: 30, maxHeight: 30)
            .background(CcPalette.bgSubtle, in: .rect(cornerRadius: CcRadius.control))
            .overlay {
                RoundedRectangle(cornerRadius: CcRadius.control)
                    .strokeBorder(CcPalette.borderHairline, lineWidth: 1)
                    .allowsHitTesting(false)
            }

            Spacer()

            Button(action: onRefresh) {
                Label("刷新状态", systemImage: KfrIcon.refresh.rawValue)
            }
            .buttonStyle(KfrActionButtonStyle(variant: .secondary))
        }
    }

    @ViewBuilder
    private var emptyState: some View {
        if searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            ContentUnavailableView(
                "暂无已登记设备",
                systemImage: KfrIcon.device.rawValue,
                description: Text("前往「添加直连设备」或「远程协助」连接新设备。")
            )
        } else {
            ContentUnavailableView.search(text: searchText)
        }
    }
}

private struct DeviceGridCard: View {
    let device: DeviceItem
    let rttMs: Int?
    let isSavedDirect: Bool
    let isPaired: Bool
    let isRustDeskPeer: Bool
    let onSelect: () -> Void
    let onConnect: () -> Void
    let onWatch: () -> Void
    let onFileTransfer: () -> Void
    let onTerminal: () -> Void
    let onToggleFavorite: () -> Void
    let onEditAddressBook: () -> Void
    let onRevokeOrRemove: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var hovering = false

    private var isLocalMac: Bool { device.id == "local-this-mac" }
    private var isFavorite: Bool { device.displayName.hasPrefix("★ ") }
    private var cleanName: String { isFavorite ? String(device.displayName.dropFirst(2)) : device.displayName }

    var body: some View {
        VStack(spacing: 0) {
            ZStack {
                KfrDeviceThumbnailBackdrop(
                    device: device,
                    logoSize: 40
                )

                VStack {
                    HStack {
                        if device.isOnline {
                            HStack(spacing: 5) {
                                CcStatusDot(color: CcPalette.overlayLiveDot)
                                Text(rttMs.map { "\($0) ms" } ?? "在线")
                                    .font(CcType.caption.monospacedDigit())
                                    .foregroundStyle(.white)
                            }
                            .padding(.horizontal, 8)
                            .frame(height: 20)
                            .background(Color.black.opacity(0.55), in: Capsule())
                        }
                        Spacer()
                        if isFavorite {
                            Image(systemName: KfrIcon.favoriteFilled.rawValue)
                                .font(.system(size: 13))
                                .foregroundStyle(CcPalette.brandGold)
                                .accessibilityLabel("已收藏")
                        }
                    }
                    Spacer()
                }
                .padding(CcSpace.s2)
            }
            .aspectRatio(16.0 / 9.0, contentMode: .fit)

            HStack(spacing: CcSpace.s2) {
                KfrBrandLogo(platform: device.platform, size: 15)
                    .foregroundStyle(CcPalette.textSecondary)

                Text(cleanName)
                    .font(CcType.bodySemibold)
                    .foregroundStyle(device.isOnline ? CcPalette.textPrimary : CcPalette.textSecondary)
                    .lineLimit(1)

                Spacer(minLength: CcSpace.s1)

                Text(statusText)
                    .font(CcType.caption.monospacedDigit())
                    .foregroundStyle(CcPalette.textTertiary)
                    .lineLimit(1)
            }
            .padding(.horizontal, CcSpace.s3)
            .padding(.vertical, 10)
        }
        .clipShape(.rect(cornerRadius: CcRadius.card))
        .modifier(CcCardModifier(radius: CcRadius.card, hovering: hovering))
        .offset(y: (hovering && !reduceMotion) ? -1 : 0)
        .animation(reduceMotion ? nil : CcMotion.easeFast, value: hovering)
        .onHover { hovering = $0 }
        .contentShape(.rect(cornerRadius: CcRadius.card))
        .simultaneousGesture(
            TapGesture(count: 2).onEnded {
                if device.isOnline || isRustDeskPeer {
                    onConnect()
                } else {
                    onSelect()
                }
            }
        )
        .overlay(alignment: .bottomTrailing) {
            EmptyView()
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(cleanName)，\(statusText)")
        .accessibilityAction(named: "查看详情", onSelect)
        .accessibilityAction(named: "进入桌面") {
            if device.isOnline || isRustDeskPeer { onConnect() }
        }
        .background {
            Button(action: onSelect) {
                Color.clear
            }
            .buttonStyle(.plain)
            .accessibilityLabel("查看 \(cleanName) 详情")
        }
        .contextMenu {
            Button("查看详情", systemImage: KfrIcon.info.rawValue, action: onSelect)
            Divider()
            Button("进入桌面", systemImage: KfrIcon.enter.rawValue, action: onConnect)
                .disabled(!device.isOnline && !isRustDeskPeer)
            Button("仅观看", systemImage: KfrIcon.viewOnly.rawValue, action: onWatch)
                .disabled(!device.isOnline && !isRustDeskPeer)
            if !isRustDeskPeer && !isLocalMac {
                Divider()
                Button("文件传输", systemImage: KfrIcon.fileTransfer.rawValue, action: onFileTransfer)
                    .disabled(!device.isOnline)
                Button("终端", systemImage: KfrIcon.terminal.rawValue, action: onTerminal)
                    .disabled(!device.isOnline)
            }
            if isRustDeskPeer {
                Divider()
                Button(isFavorite ? "取消收藏" : "收藏设备", systemImage: KfrIcon.favorite.rawValue, action: onToggleFavorite)
                Button("编辑别名…", systemImage: KfrIcon.edit.rawValue, action: onEditAddressBook)
            }
            if (isSavedDirect || isRustDeskPeer) && !isLocalMac {
                Divider()
                Button("移除设备", systemImage: KfrIcon.delete.rawValue, role: .destructive, action: onRevokeOrRemove)
            }
        }
    }

    private var statusText: String {
        if isLocalMac { return "本机" }
        if !device.isOnline { return isRustDeskPeer ? "离线" : "离线" }
        if isPaired { return "免码直连" }
        return isRustDeskPeer ? "在线" : "直连"
    }
}
