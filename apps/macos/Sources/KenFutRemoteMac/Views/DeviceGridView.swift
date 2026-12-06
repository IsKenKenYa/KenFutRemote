// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// UU-style modern device card grid with OS badge, online status, paired badge,
// direct quick actions (connect / file transfer / terminal), and more menu.

import SwiftUI

struct DeviceGridView: View {
    let devices: [DeviceItem]
    let savedEndpoints: Set<String>
    let pairedEndpoints: Set<String>
    let hasAccount: Bool
    let onRefresh: () -> Void
    let onConnect: (DeviceItem) -> Void
    let onFileTransfer: (DeviceItem) -> Void
    let onTerminal: (DeviceItem) -> Void
    let onToggleFavorite: (DeviceItem) -> Void
    let onEditAddressBook: (DeviceItem) -> Void
    let onRevokeOrRemove: (DeviceItem) -> Void

    private let columns = [
        GridItem(.adaptive(minimum: 290, maximum: 380), spacing: 16),
    ]

    var body: some View {
        Group {
            if devices.isEmpty {
                ContentUnavailableView(
                    "暂无已注册设备",
                    systemImage: "desktopcomputer",
                    description: Text("请前往「添加直连设备」完成一次配对，或登录账号同步名下设备。")
                )
            } else {
                ScrollView {
                    LazyVGrid(columns: columns, spacing: 16) {
                        ForEach(devices) { device in
                            let isSavedDirect = device.observedAddress.map { savedEndpoints.contains($0) } ?? false
                            let isPaired = device.observedAddress.map { pairedEndpoints.contains($0) } ?? false
                            DeviceCard(
                                device: device,
                                isSavedDirect: isSavedDirect,
                                isPaired: isPaired,
                                hasAccount: hasAccount,
                                onConnect: { onConnect(device) },
                                onFileTransfer: { onFileTransfer(device) },
                                onTerminal: { onTerminal(device) },
                                onToggleFavorite: { onToggleFavorite(device) },
                                onEditAddressBook: { onEditAddressBook(device) },
                                onRevokeOrRemove: { onRevokeOrRemove(device) }
                            )
                        }
                    }
                    .padding(24)
                }
            }
        }
        .navigationTitle("全部设备")
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button(action: onRefresh) {
                    Label("刷新", systemImage: "arrow.clockwise")
                }
            }
        }
    }
}

private struct DeviceCard: View {
    let device: DeviceItem
    let isSavedDirect: Bool
    let isPaired: Bool
    let hasAccount: Bool
    let onConnect: () -> Void
    let onFileTransfer: () -> Void
    let onTerminal: () -> Void
    let onToggleFavorite: () -> Void
    let onEditAddressBook: () -> Void
    let onRevokeOrRemove: () -> Void

    @State private var isHovered = false

    private var isFavorite: Bool {
        device.displayName.hasPrefix("★ ")
    }

    private var cleanDisplayName: String {
        isFavorite ? String(device.displayName.dropFirst(2)) : device.displayName
    }

    private var isLocalMac: Bool {
        device.id == "local-this-mac"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                ZStack {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(device.isOnline ? Color.accentColor.opacity(0.14) : Color.secondary.opacity(0.10))
                        .frame(width: 38, height: 38)
                    Image(systemName: device.platform.symbolName)
                        .font(.system(size: 17, weight: .semibold))
                        .foregroundStyle(device.isOnline ? Color.accentColor : Color.secondary)
                }

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 5) {
                        if isFavorite {
                            Image(systemName: "star.fill")
                                .font(.system(size: 11))
                                .foregroundStyle(.yellow)
                        }
                        Text(cleanDisplayName)
                            .font(.system(size: 14.5, weight: .semibold))
                            .lineLimit(1)
                    }
                    Text(device.observedAddress ?? device.resolutionHint)
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer()

                HStack(spacing: 5) {
                    Circle()
                        .fill(device.isOnline ? Color.green : Color.secondary.opacity(0.4))
                        .frame(width: 7, height: 7)
                    Text(device.isOnline ? "在线" : "离线")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(device.isOnline ? Color.green : Color.secondary)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(
                    (device.isOnline ? Color.green : Color.secondary).opacity(0.12),
                    in: Capsule()
                )
            }

            HStack(spacing: 6) {
                Text(device.platform.displayName)
                    .font(.caption2.weight(.medium))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 2.5)
                    .background(Color.primary.opacity(0.06), in: Capsule())

                Text(device.route.shortLabel)
                    .font(.caption2.weight(.medium))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 2.5)
                    .background(Color.primary.opacity(0.06), in: Capsule())

                if isPaired {
                    Text("免码已配对")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.blue)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 2.5)
                        .background(Color.blue.opacity(0.12), in: Capsule())
                } else if device.ownerUsername != nil {
                    Text("共享设备")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.purple)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 2.5)
                        .background(Color.purple.opacity(0.12), in: Capsule())
                }
            }

            Divider().opacity(0.35)

            HStack(spacing: 6) {
                Button(action: onConnect) {
                    Text(isPaired ? "免码秒连" : "进入远控")
                        .font(.system(size: 12, weight: .semibold))
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .disabled(!device.isOnline)

                Button(action: onFileTransfer) {
                    Label("文件", systemImage: "folder")
                        .font(.system(size: 11.5))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(!device.isOnline)

                Button(action: onTerminal) {
                    Label("终端", systemImage: "terminal")
                        .font(.system(size: 11.5))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(!device.isOnline)

                Spacer()

                if !isLocalMac {
                    Menu {
                        if hasAccount {
                            Button(isFavorite ? "取消收藏" : "收藏设备", action: onToggleFavorite)
                            Button("修改别名与分组…", action: onEditAddressBook)
                            Divider()
                        }
                        if isSavedDirect || (hasAccount && device.ownerUsername == nil) {
                            Button(isSavedDirect ? "移除设备" : "吊销设备", role: .destructive, action: onRevokeOrRemove)
                        }
                    } label: {
                        Image(systemName: "ellipsis")
                            .font(.system(size: 12, weight: .semibold))
                            .frame(width: 24, height: 22)
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                    .accessibilityLabel("更多设备操作")
                }
            }
        }
        .padding(16)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(isHovered ? Color.accentColor.opacity(0.42) : Color.primary.opacity(0.08), lineWidth: isHovered ? 1.1 : 0.8)
        )
        .shadow(color: .black.opacity(isHovered ? 0.08 : 0.03), radius: isHovered ? 10 : 4, y: isHovered ? 4 : 2)
        .onHover { hovering in
            isHovered = hovering
        }
    }
}
