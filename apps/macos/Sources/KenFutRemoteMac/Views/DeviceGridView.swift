// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 全部设备网格视图，遵循 kfr-design-system.html .dcard 卡片规范。

import SwiftUI

struct DeviceGridView: View {
    let devices: [DeviceItem]
    let onSelect: (DeviceItem) -> Void
    let onConnect: (DeviceItem) -> Void
    let onWatch: (DeviceItem) -> Void
    let onToggleFavorite: (DeviceItem) -> Void
    let onEditAddressBook: (DeviceItem) -> Void
    var onWakeOnLan: ((DeviceItem) -> Void)? = nil
    let onRevokeOrRemove: (DeviceItem) -> Void
    let onAddDevice: () -> Void
    let onConnectByID: () -> Void
    let onSignIn: (() -> Void)?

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
                            DeviceGridCard(
                                device: device,
                                onSelect: { onSelect(device) },
                                onConnect: { onConnect(device) },
                                onWatch: { onWatch(device) },
                                onToggleFavorite: { onToggleFavorite(device) },
                                onEditAddressBook: { onEditAddressBook(device) },
                                onWakeOnLan: onWakeOnLan.map { handler in { handler(device) } },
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
        }
    }

    @ViewBuilder
    private var emptyState: some View {
        if devices.isEmpty {
            ContentUnavailableView {
                Label("暂无远程设备", systemImage: KfrIcon.device.rawValue)
            } description: {
                EmptyView()
            } actions: {
                Button("添加直连设备", action: onAddDevice)
                Button("连接设备 ID", action: onConnectByID)
                if let onSignIn {
                    Button("登录账户", action: onSignIn)
                }
            }
        } else {
            ContentUnavailableView.search(text: searchText)
        }
    }
}

private struct DeviceGridCard: View {
    let device: DeviceItem
    let onSelect: () -> Void
    let onConnect: () -> Void
    let onWatch: () -> Void
    let onToggleFavorite: () -> Void
    let onEditAddressBook: () -> Void
    let onWakeOnLan: (() -> Void)?
    let onRevokeOrRemove: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var hovering = false

    private var isFavorite: Bool { device.favorite == true }

    var body: some View {
        let labels = DeviceGridLabels(device)
        VStack(spacing: 0) {
            ZStack {
                KfrDeviceThumbnailBackdrop(
                    device: device,
                    logoSize: 40
                )

                VStack {
                    HStack {
                        HStack(spacing: 5) {
                            CcStatusDot(color: device.isOnline ? CcPalette.overlayLiveDot : CcPalette.textTertiary)
                            Text(labels.status)
                                .font(CcType.caption)
                                .foregroundStyle(.white.opacity(device.isOnline ? 1.0 : 0.72))
                        }
                        .padding(.horizontal, CcSpace.s2)
                        .frame(height: 20)
                        .background(Color.black.opacity(device.isOnline ? 0.55 : 0.28), in: Capsule())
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

                VStack(alignment: .leading, spacing: 2) {
                    Text(labels.title)
                        .font(CcType.bodySemibold)
                        .foregroundStyle(device.isOnline ? CcPalette.textPrimary : CcPalette.textSecondary)
                    Text(labels.subtitle)
                        .font(CcType.captionMono)
                        .foregroundStyle(CcPalette.textTertiary)
                }
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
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
        .gesture(
            TapGesture(count: 2).onEnded { onConnect() }
                .exclusively(before: TapGesture().onEnded { onSelect() })
        )
        .accessibilityElement(children: .combine)
        .accessibilityLabel(labels.accessibilityLabel)
        .accessibilityAction(named: "查看详情", onSelect)
        .accessibilityAction(named: "进入桌面", onConnect)
        .contextMenu {
            Button("查看详情", systemImage: KfrIcon.info.rawValue, action: onSelect)
            Divider()
            Button("进入桌面", systemImage: KfrIcon.enter.rawValue, action: onConnect)
            Button("仅观看", systemImage: KfrIcon.viewOnly.rawValue, action: onWatch)
            Divider()
            Button(isFavorite ? "取消收藏" : "收藏设备", systemImage: KfrIcon.favorite.rawValue, action: onToggleFavorite)
            Button("编辑别名与 MAC…", systemImage: KfrIcon.edit.rawValue, action: onEditAddressBook)
            if !device.isOnline, let onWakeOnLan {
                Button("远程唤醒 (WOL)", systemImage: KfrIcon.power.rawValue, action: onWakeOnLan)
            }
            Divider()
            Button("移除设备", systemImage: KfrIcon.delete.rawValue, role: .destructive, action: onRevokeOrRemove)
        }
    }
}

struct DeviceGridLabels {
    let title: String
    let subtitle: String
    let status: String
    let accessibilityLabel: String

    init(_ device: DeviceItem) {
        let displayID = device.displayDeviceID
        let cleanName = device.cleanDisplayTitle
        let trimmedName = kfrTrimDeviceLabel(cleanName)
        if trimmedName.isEmpty || trimmedName == device.id || trimmedName == displayID {
            title = displayID ?? "未命名设备"
        } else if displayID == nil && (trimmedName == "0" || trimmedName == "—") {
            title = "未命名设备"
        } else {
            title = cleanName
        }
        if let displayID, title != displayID {
            subtitle = displayID
        } else {
            subtitle = device.platform.displayName
        }
        status = device.isOnline ? "在线" : "离线"
        let nameAndStatus = "\(title)，\(status)"
        accessibilityLabel = displayID.map { "\(nameAndStatus)，ID \($0)" } ?? nameAndStatus
    }
}
