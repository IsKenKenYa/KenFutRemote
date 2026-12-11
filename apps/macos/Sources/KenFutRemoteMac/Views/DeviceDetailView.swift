// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 单设备 Hero 详情视图，遵循 kfr-design-system.html 规范（.hero .shot / .info / .strip）。

import SwiftUI

struct DeviceDetailView: View {
    @Bindable var store: AppStore
    let device: DeviceItem
    let onLaunchSession: (DeviceItem, Bool) -> Void
    let onOpenStreamWindow: (String) -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var heroHovering = false

    private var activeForThisDevice: ActiveStreamSession? {
        store.activeSession?.device.id == device.id ? store.activeSession : nil
    }

    private var isLocalSelf: Bool { device.id == "local-this-mac" }
    private var isRustDesk: Bool { store.rustDeskPeers.contains { $0.id == device.id } }
    private var canLaunch: Bool { (device.isOnline || isRustDesk) && activeForThisDevice == nil }

    var body: some View {
        ScrollView {
            VStack(spacing: 0) {
                heroShot
                heroInfoRow
                dividerLine
                heroToolStrip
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
            Button {
                onLaunchSession(device, false)
            } label: {
                HStack(spacing: CcSpace.s2) {
                    Text(isLocalSelf ? "本机画面自测" : "进入桌面")
                    Image(systemName: KfrIcon.enter.rawValue)
                        .font(.system(size: 13, weight: .semibold))
                        .offset(x: (heroHovering && !reduceMotion) ? 2 : 0)
                }
            }
            .buttonStyle(KfrActionButtonStyle(variant: .primary, large: true))
        } else {
            Label("设备离线", systemImage: KfrIcon.power.rawValue)
        }
    }

    private var heroInfoRow: some View {
        HStack(spacing: CcSpace.s4) {
            HStack(spacing: 5) {
                Image(systemName: KfrIcon.secure.rawValue)
                    .foregroundStyle(device.isOnline ? CcPalette.success : CcPalette.textTertiary)
                    .accessibilityHidden(true)
                Text(securityLabel)
            }

            if !device.resolutionHint.isEmpty {
                HStack(spacing: 5) {
                    Image(systemName: KfrIcon.monitor.rawValue)
                        .accessibilityHidden(true)
                    Text(device.resolutionHint)
                }
            }

            HStack(spacing: 5) {
                Image(systemName: KfrIcon.key.rawValue)
                    .accessibilityHidden(true)
                Text(pairingLabel)
            }

            Spacer(minLength: CcSpace.s2)

            if let endpointLabel {
                Text(endpointLabel)
                    .lineLimit(1)
                    .foregroundStyle(CcPalette.textTertiary)
            }
        }
        .font(CcType.footnote.monospacedDigit())
        .foregroundStyle(CcPalette.textSecondary)
        .padding(.horizontal, CcSpace.s4)
        .padding(.vertical, CcSpace.s3)
        .overlay(alignment: .bottom) {
            dividerLine
        }
    }

    private var heroToolStrip: some View {
        HStack(spacing: 0) {
            toolStripButton(icon: .viewOnly, label: "仅观看", enabled: canLaunch) {
                onLaunchSession(device, true)
            }

        }
        .frame(height: 44)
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


    private var securityLabel: String {
        if isLocalSelf { return "本机预览" }
        if isRustDesk {
            if activeForThisDevice != nil { return "RustDesk · 已连接" }
            return device.isOnline ? "RustDesk · 在线" : "RustDesk 节点"
        }
        return device.isOnline ? "直连 · 加密" : "未连接"
    }

    private var pairingLabel: String {
        if isLocalSelf { return "本机环境" }
        if isRustDesk { return "ID 已登记" }
        return "远端设备"
    }

    private var endpointLabel: String? {
        if let addr = device.observedAddress, !addr.isEmpty { return addr }
        if isRustDesk { return device.id }
        return nil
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
