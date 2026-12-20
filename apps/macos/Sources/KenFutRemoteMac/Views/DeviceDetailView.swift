// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 单设备 Hero 详情视图，遵循 kfr-design-system.html 规范（.hero .shot / .info / .strip）。

import SwiftUI

struct DeviceDetailView: View {
    @Bindable var store: AppStore
    let device: DeviceItem
    let onLaunchSession: (DeviceItem, KfrRdSessionMode) -> Void
    let onOpenStreamWindow: (String) -> Void
    var onWakeOnLan: ((DeviceItem) -> Void)? = nil
    let peerActions: DevicePeerMenuActions

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var heroHovering = false

    private var activeForThisDevice: ActiveStreamSession? {
        store.activeSessionsById.values.first {
            $0.device.id == device.id && ($0.rdTarget == nil || $0.rdTarget?.mode == .control || $0.rdTarget?.mode == .viewOnly)
        }
    }

    private var isRustDesk: Bool { store.rustDeskPeers.contains { $0.id == device.id } }
    private var canLaunch: Bool { (device.isOnline || isRustDesk) && activeForThisDevice == nil }

    var body: some View {
        ScrollView {
            VStack(spacing: 0) {
                heroShot
                heroInfoRow
                if !device.isLocalPreview { heroToolStrip }
            }
            .frame(maxWidth: 600)
            .clipShape(.rect(cornerRadius: CcRadius.panel))
            .modifier(CcCardModifier(radius: CcRadius.panel, elevatedShadow: true))
            .padding(.horizontal, CcSpace.s6)
            .padding(.vertical, CcSpace.s8)
            .frame(maxWidth: .infinity)
        }
    }

    private var heroShot: some View {
        ZStack(alignment: .bottom) {
            KfrDeviceThumbnailBackdrop(
                device: device,
                logoSize: 56
            )
            .aspectRatio(2.2, contentMode: .fit)
            .overlay {
                if heroHovering && canLaunch {
                    Color.black.opacity(0.10)
                        .allowsHitTesting(false)
                }
            }

            ctaOverlay
                .padding(.bottom, CcSpace.s4)
        }
        .onHover { hovering in
            if reduceMotion {
                heroHovering = hovering
            } else {
                withAnimation(CcMotion.easeFast) {
                    heroHovering = hovering
                }
            }
        }
    }

    @ViewBuilder
    private var ctaOverlay: some View {
        if let session = activeForThisDevice {
            Button {
                onOpenStreamWindow(session.id)
            } label: {
                Label("显示远控窗口", systemImage: KfrIcon.fullscreen.rawValue)
            }
            .buttonStyle(KfrActionButtonStyle(variant: .primary, large: true))
        } else if canLaunch {
            HStack(spacing: CcSpace.s2) {
                Button {
                    onLaunchSession(device, .control)
                } label: {
                    HStack(spacing: CcSpace.s2) {
                        Text(device.isLocalPreview ? "本机画面自测" : "进入桌面")
                        Image(systemName: KfrIcon.enter.rawValue)
                            .font(.system(size: 13, weight: .semibold))
                            .offset(x: (heroHovering && !reduceMotion) ? 2 : 0)
                    }
                }
                .buttonStyle(KfrActionButtonStyle(variant: .primary, large: true))

                if !device.isOnline, !device.isLocalPreview, let onWakeOnLan {
                    Button {
                        onWakeOnLan(device)
                    } label: {
                        Label("远程唤醒 (WOL)", systemImage: KfrIcon.power.rawValue)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary, large: true))
                }
            }
        } else if !device.isOnline, !device.isLocalPreview, let onWakeOnLan {
            Button {
                onWakeOnLan(device)
            } label: {
                Label("远程唤醒 (WOL)", systemImage: KfrIcon.power.rawValue)
            }
            .buttonStyle(KfrActionButtonStyle(variant: .secondary, large: true))
        }
    }

    private var heroInfoRow: some View {
        let labels = DeviceDetailLabels(device, isRegistered: isRustDesk, hasActiveSession: activeForThisDevice != nil)
        return HStack(spacing: CcSpace.s4) {
            HStack(spacing: CcSpace.s1) {
                CcStatusDot(color: device.isOnline ? CcPalette.success : CcPalette.textTertiary)
                Text(labels.status)
            }

            if !device.resolutionHint.isEmpty {
                HStack(spacing: CcSpace.s1) {
                    Image(systemName: KfrIcon.monitor.rawValue)
                        .accessibilityHidden(true)
                    Text(device.resolutionHint)
                        .monospacedDigit()
                }
            }

            Spacer(minLength: CcSpace.s2)

            if let endpointLabel = labels.endpoint {
                Text(endpointLabel)
                    .font(CcType.footnote.monospaced())
                    .lineLimit(1)
                    .foregroundStyle(CcPalette.textTertiary)
                    .layoutPriority(1)
            }
        }
        .font(CcType.footnote)
        .foregroundStyle(CcPalette.textSecondary)
        .padding(.horizontal, CcSpace.s4)
        .padding(.vertical, CcSpace.s3)
        .overlay(alignment: .bottom) {
            dividerLine
        }
    }

    private var heroToolStrip: some View {
        HStack(spacing: 0) {
            toolStripButton(icon: .fileTransfer, label: "文件传输", enabled: isRustDesk) {
                onLaunchSession(device, .fileTransfer)
            }
            verticalDividerLine
            toolStripButton(icon: .viewOnly, label: "仅观看", enabled: canLaunch) {
                onLaunchSession(device, .viewOnly)
            }
            verticalDividerLine
            toolStripButton(icon: .terminal, label: "终端", enabled: isRustDesk) {
                onLaunchSession(device, .terminal)
            }
            if isRustDesk {
                verticalDividerLine
                Menu {
                    peerActions
                } label: {
                    Image(systemName: KfrIcon.more.rawValue)
                        .foregroundStyle(CcPalette.textSecondary)
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel("更多")
                .help("更多")
            }
        }
        .frame(height: 44)
    }

    private var verticalDividerLine: some View {
        Rectangle()
            .fill(CcPalette.borderHairline)
            .frame(width: 1)
    }

    private func toolStripButton(
        icon: KfrIcon,
        label: String,
        enabled: Bool,
        helpText: String? = nil,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: icon.rawValue)
                    .font(.system(size: 14, weight: .regular))
                    .foregroundStyle(enabled ? CcPalette.textSecondary : CcPalette.textTertiary.opacity(0.5))
                    .accessibilityHidden(true)
                Text(label)
                    .font(CcType.bodyMedium)
                    .foregroundStyle(enabled ? CcPalette.textPrimary : CcPalette.textTertiary.opacity(0.6))
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(StripCellButtonStyle())
        .disabled(!enabled)
        .help(helpText ?? label)
    }

    private var dividerLine: some View {
        Rectangle()
            .fill(CcPalette.borderHairline)
            .frame(height: 1)
    }
}

struct DevicePeerMenuActions: View {
    let device: DeviceItem
    let toggleFavorite: (DeviceItem) -> Void
    let editAlias: (DeviceItem) -> Void
    var wakeOnLan: ((DeviceItem) -> Void)? = nil
    let remove: (DeviceItem) -> Void

    var body: some View {
        Button(device.favorite == true ? "取消收藏" : "收藏", systemImage: KfrIcon.favorite.rawValue) {
            toggleFavorite(device)
        }
        Button("编辑别名与 MAC…", systemImage: KfrIcon.edit.rawValue) { editAlias(device) }
        if !device.isOnline, let wakeOnLan {
            Button("远程唤醒 (WOL)", systemImage: KfrIcon.power.rawValue) {
                wakeOnLan(device)
            }
        }
        Divider()
        Button("移除设备", systemImage: KfrIcon.delete.rawValue, role: .destructive) {
            remove(device)
        }
    }
}

struct DeviceDetailLabels {
    let status: String
    let endpoint: String?

    init(_ device: DeviceItem, isRegistered: Bool, hasActiveSession: Bool) {
        if device.isLocalPreview {
            status = "本机预览"
        } else if hasActiveSession {
            status = "会话已打开"
        } else if device.isOnline {
            status = isRegistered ? "加密就绪" : "直连 · 加密"
        } else {
            status = isRegistered ? "离线 · 已登记" : "离线"
        }

        if let address = device.observedAddress.map(kfrTrimDeviceLabel), !address.isEmpty, address != "0" {
            endpoint = address
        } else {
            endpoint = isRegistered ? device.displayDeviceID : nil
        }
    }
}

private struct StripCellButtonStyle: ButtonStyle {
    @State private var hovering = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                configuration.isPressed
                    ? CcPalette.bgSelected
                    : (hovering ? CcPalette.bgHover : Color.clear)
            )
            .onHover { hovering = $0 }
    }
}
