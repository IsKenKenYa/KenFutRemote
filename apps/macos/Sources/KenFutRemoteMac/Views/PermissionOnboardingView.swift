// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 首次启动权限引导面板，遵循 docs/design/kfr-design-pages.html #onboarding 规范。

import SwiftUI

struct PermissionOnboardingView: View {
    let permissions: MacPermissionsManager
    let onFinish: () -> Void

    private struct OnboardingPermissionItem: Identifiable {
        let kind: MacPermissionKind
        let title: String
        let description: String
        let required: Bool
        let icon: String

        var id: MacPermissionKind { kind }
    }

    private static let items: [OnboardingPermissionItem] = [
        OnboardingPermissionItem(
            kind: .screenCapture,
            title: "屏幕录制",
            description: "被控时采集本机屏幕画面与系统音频",
            required: true,
            icon: KfrIcon.monitor.rawValue
        ),
        OnboardingPermissionItem(
            kind: .accessibility,
            title: "辅助功能",
            description: "被控时接收对方的键盘与鼠标操作",
            required: true,
            icon: KfrIcon.cursor.rawValue
        ),
        OnboardingPermissionItem(
            kind: .localNetwork,
            title: "本地网络",
            description: "发现同一局域网设备并直连；未开启仍可通过设备编号连接",
            required: false,
            icon: "wifi"
        ),
    ]

    private var allRequiredGranted: Bool {
        permissions.isScreenCaptureGranted && permissions.isAccessibilityGranted
    }

    var body: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            VStack(alignment: .leading, spacing: CcSpace.s2) {
                HStack(spacing: CcSpace.s3) {
                    Image(systemName: KfrIcon.secure.rawValue)
                        .font(.system(size: 28, weight: .regular))
                        .foregroundStyle(CcPalette.accentText)
                        .accessibilityHidden(true)

                    VStack(alignment: .leading, spacing: 2) {
                        Text("授予被控所需权限")
                            .font(CcType.title2)
                            .foregroundStyle(CcPalette.textPrimary)
                        Text("只作为主控端使用时可以跳过，之后可随时在设置中补充。")
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)
                    }
                }
            }

            VStack(spacing: CcSpace.s2) {
                ForEach(Self.items) { item in
                    permissionCard(item)
                }
            }

            HStack(spacing: CcSpace.s2) {
                Button("刷新状态") {
                    permissions.refreshAllNoPrompt()
                }
                .buttonStyle(KfrActionButtonStyle(variant: .ghost))

                Spacer()

                Button("仅作为主控端，稍后设置", action: onFinish)
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                    .keyboardShortcut(.cancelAction)

                Button(allRequiredGranted ? "完成设置" : "继续", action: onFinish)
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
                    .keyboardShortcut(.defaultAction)
            }
            .padding(.top, CcSpace.s1)
        }
        .padding(CcSpace.s5)
        .frame(width: 520)
        .onAppear {
            permissions.refreshAllNoPrompt()
        }
    }

    private func permissionCard(_ item: OnboardingPermissionItem) -> some View {
        let state = permissions.states[item.kind] ?? .unknown
        let granted = state.isEffectivelyGranted

        return HStack(spacing: CcSpace.s3) {
            Image(systemName: item.icon)
                .font(.system(size: 16, weight: .medium))
                .foregroundStyle(granted ? CcPalette.successText : CcPalette.textSecondary)
                .frame(width: 32, height: 32)
                .background(granted ? CcPalette.successBg : CcPalette.bgSubtle, in: .rect(cornerRadius: 8))
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(item.title)
                        .font(CcType.bodyMedium)
                        .foregroundStyle(CcPalette.textPrimary)

                    Text(item.required ? "必需" : "可选")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(item.required ? CcPalette.warning : CcPalette.textSecondary)
                        .padding(.horizontal, 6)
                        .frame(height: 18)
                        .background(
                            item.required ? CcPalette.warningBg : CcPalette.bgSubtle,
                            in: Capsule()
                        )
                }

                Text(item.description)
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Spacer(minLength: CcSpace.s2)

            if granted {
                Label("已授权", systemImage: KfrIcon.checkCircle.rawValue)
                    .font(CcType.footnoteMedium)
                    .foregroundStyle(CcPalette.successText)
            } else {
                HStack(spacing: CcSpace.s2) {
                    if item.kind == .localNetwork && state == .unknown {
                        Text("按需授权")
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)
                    } else {
                        Label("未授权", systemImage: KfrIcon.warning.rawValue)
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.warning)
                    }

                    Button("前往系统设置") {
                        permissions.requestOrOpenSettings(for: item.kind)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: item.required ? .primary : .secondary))
                }
            }
        }
        .padding(.horizontal, CcSpace.s3)
        .padding(.vertical, CcSpace.s3)
        .background(CcPalette.macFormBg, in: .rect(cornerRadius: CcRadius.card))
        .overlay {
            RoundedRectangle(cornerRadius: CcRadius.card)
                .strokeBorder(CcPalette.macRowLine, lineWidth: 0.5)
                .allowsHitTesting(false)
        }
    }
}
