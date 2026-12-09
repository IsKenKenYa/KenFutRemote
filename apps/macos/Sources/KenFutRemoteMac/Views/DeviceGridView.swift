// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 1:1 port of CC-Remote's `MdSwiftDevicesView` & `MdSwiftDeviceCard`:
// 56pt crisp horizontal rows, `#FBFBFB` surface, `#EFEFEF` border, hover highlight,
// inline quick icons (connect / file transfer / terminal / more) + full context menu.

import SwiftUI

struct DeviceGridView: View {
    let devices: [DeviceItem]
    let savedEndpoints: Set<String>
    let pairedEndpoints: Set<String>
    let rustDeskPeerIDs: Set<String>
    let onRefresh: () -> Void
    let onSelect: (DeviceItem) -> Void
    let onConnect: (DeviceItem) -> Void
    let onWatch: (DeviceItem) -> Void
    let onFileTransfer: (DeviceItem) -> Void
    let onTerminal: (DeviceItem) -> Void
    let onToggleFavorite: (DeviceItem) -> Void
    let onEditAddressBook: (DeviceItem) -> Void
    let onRevokeOrRemove: (DeviceItem) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 6) {
                    Text("全部电脑")
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(CcPalette.textPrimary)
                    Text("\(devices.count)")
                        .font(.system(size: 14).monospacedDigit())
                        .foregroundStyle(CcPalette.textMuted)
                    Spacer()
                    Button(action: onRefresh) {
                        Label("刷新状态", systemImage: "arrow.clockwise")
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(CcPalette.textSecondary)
                            .padding(.horizontal, 10)
                            .frame(height: 26)
                            .background(CcPalette.greyButtonBg, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                    }
                    .buttonStyle(.plain)
                }

                if devices.isEmpty {
                    VStack(spacing: 10) {
                        Image(systemName: "macbook.and.iphone")
                            .font(.system(size: 34, weight: .light))
                            .foregroundStyle(CcPalette.textMuted)
                        Text("暂无已注册设备")
                            .font(.system(size: 15, weight: .semibold))
                            .foregroundStyle(CcPalette.textPrimary)
                        Text("前往「添加直连设备」完成配对，或在「远程协助」输入设备 ID。")
                            .font(.system(size: 12.5))
                            .foregroundStyle(CcPalette.textMuted)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.top, 60)
                } else {
                    LazyVStack(spacing: 8) {
                        ForEach(devices) { device in
                            let isSavedDirect = device.observedAddress.map { savedEndpoints.contains($0) } ?? false
                            let isPaired = device.observedAddress.map { pairedEndpoints.contains($0) } ?? false
                            CcDeviceListRow(
                                device: device,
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
            .frame(maxWidth: 1080)
            .padding(.horizontal, 40)
            .padding(.vertical, 24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

private struct CcDeviceListRow: View {
    let device: DeviceItem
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

    @State private var hovering = false

    private var isLocalMac: Bool { device.id == "local-this-mac" }
    private var isFavorite: Bool { device.displayName.hasPrefix("★ ") }
    private var cleanName: String { isFavorite ? String(device.displayName.dropFirst(2)) : device.displayName }

    var body: some View {
        HStack(spacing: 8) {
            HStack(spacing: 10) {
                Image(systemName: device.platform.symbolName)
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(.white)
                    .frame(width: 32, height: 32)
                    .background(
                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                            .fill(device.isOnline ? CcPalette.accent : CcPalette.offlineTile)
                    )

                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 7) {
                        if isFavorite {
                            Image(systemName: "star.fill")
                                .font(.system(size: 11))
                                .foregroundStyle(.yellow)
                        }
                        Text(cleanName)
                            .font(.system(size: 14, weight: .medium))
                            .foregroundStyle(CcPalette.textPrimary)
                            .lineLimit(1)
                        if isLocalMac {
                            tagBadge("本机")
                        } else if isPaired {
                            tagBadge("免码")
                        } else if device.ownerUsername != nil {
                            tagBadge("共享")
                        }
                    }
                    HStack(spacing: 5) {
                        Circle()
                            .fill(device.isOnline ? CcPalette.online : CcPalette.offlineTile)
                            .frame(width: 6, height: 6)
                        Text(device.observedAddress ?? device.resolutionHint)
                            .font(.system(size: 11).monospacedDigit())
                            .foregroundStyle(CcPalette.textSecondary)
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: 8)
            }
            .frame(maxHeight: .infinity)
            .contentShape(Rectangle())
            .onTapGesture(count: 2) {
                if device.isOnline || isRustDeskPeer { onConnect() } else { onSelect() }
            }
            .onTapGesture(count: 1) {
                onSelect()
            }

            if device.isOnline || isRustDeskPeer {
                rowIconButton("play.rectangle", tip: isPaired ? "免码秒连" : "进入远控", action: onConnect)
                if !isLocalMac { rowIconButton("eye", tip: "观看模式", action: onWatch) }
                if !isRustDeskPeer {
                    rowIconButton("folder", tip: "文件传输", action: onFileTransfer)
                    rowIconButton("terminal", tip: "远程终端", action: onTerminal)
                }
            }

            if !isLocalMac {
                Menu {
                    Button("进入远控", action: onConnect).disabled(!device.isOnline && !isRustDeskPeer)
                    Button("观看模式", action: onWatch).disabled(!device.isOnline && !isRustDeskPeer)
                    if isRustDeskPeer {
                        Divider()
                        Button(isFavorite ? "取消收藏" : "收藏设备", action: onToggleFavorite)
                        Button("修改设备别名…", action: onEditAddressBook)
                    } else {
                        Button("文件传输", action: onFileTransfer).disabled(!device.isOnline)
                        Button("远程终端", action: onTerminal).disabled(!device.isOnline)
                    }
                    if isSavedDirect || isRustDeskPeer {
                        Divider()
                        Button("移除设备", role: .destructive, action: onRevokeOrRemove)
                    }
                } label: {
                    Image(systemName: "ellipsis")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(CcPalette.textSecondary)
                        .frame(width: 26, height: 26)
                        .contentShape(Rectangle())
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel("更多设备操作")
            }

            rowIconButton("chevron.right", size: 11, tip: "查看详情", action: onSelect)
        }
        .padding(.leading, 16)
        .padding(.trailing, 10)
        .frame(height: 56)
        .modifier(CcCardModifier(hovering: hovering, radius: 8))
        .onHover { hovering = $0 }
    }

    private func tagBadge(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(CcPalette.accent)
            .padding(.horizontal, 6)
            .frame(height: 18)
            .background(CcPalette.accentSoft, in: RoundedRectangle(cornerRadius: 4, style: .continuous))
    }

    private func rowIconButton(
        _ symbol: String,
        size: CGFloat = 15,
        tip: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: size))
                .foregroundStyle(CcPalette.textSecondary)
                .frame(width: 28, height: 28)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(tip)
        .accessibilityLabel(tip)
    }
}
