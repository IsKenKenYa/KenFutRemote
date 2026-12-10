// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 远程协助视图（RustDesk 本机 ID / 一次性连接码 + 对端连接），遵循 kfr-design-system.html .code6 与表单规范。

import AppKit
import SwiftUI

struct RemoteAssistView: View {
    @Bindable var store: AppStore
    @Environment(\.openWindow) private var openWindow

    @State private var copiedCodeToast = false
    @State private var copiedIdToast = false
    @State private var rustDeskPeer = ""
    @State private var rustDeskPassword = ""
    @State private var rustDeskPlatform: DevicePlatform = .windows
    @State private var rustDeskViewOnly = false
    @State private var peerInputError: String?

    var body: some View {
        ScrollView {
            VStack(spacing: CcSpace.s5) {
                localAssistCard
                connectPeerCard

            }
            .frame(maxWidth: 560)
            .padding(.horizontal, CcSpace.s6)
            .padding(.vertical, CcSpace.s8)
            .frame(maxWidth: .infinity)
        }
        .task {
            await store.refreshRustDeskIdentity()
        }
    }

    // MARK: - 本机 ID 与连接码（.code6）

    private var localAssistCard: some View {
        VStack(spacing: CcSpace.s5) {
            HStack(spacing: CcSpace.s3) {
                VStack(alignment: .leading, spacing: CcSpace.s1) {
                    Text("本机设备 ID")
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.textSecondary)

                    HStack(spacing: CcSpace.s2) {
                        Text(formattedRustDeskId)
                            .font(CcType.title2.monospacedDigit())
                            .foregroundStyle(CcPalette.textPrimary)
                            .textSelection(.enabled)

                        KfrIconButton(
                            icon: copiedIdToast ? .check : .copy,
                            label: "复制本机 ID",
                            color: copiedIdToast ? CcPalette.successText : CcPalette.textSecondary
                        ) {
                            copyToClipboard(store.rdIdentity?.deviceId ?? "")
                            triggerToast($copiedIdToast)
                        }
                        .disabled(store.rdIdentity?.deviceId.isEmpty ?? true)
                    }
                }

                Spacer()

                CcStatusPill(kind: onlinePillState)
            }

            Rectangle()
                .fill(CcPalette.borderHairline)
                .frame(height: 1)

            VStack(spacing: CcSpace.s3) {
                Text("本机连接码 · 仅限当前会话使用")
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)

                passcodeBoxes(store.rdIdentity?.oneTimePassword ?? "------")

                HStack(spacing: CcSpace.s2) {
                    Button {
                        copyToClipboard(store.rdIdentity?.oneTimePassword ?? "")
                        triggerToast($copiedCodeToast)
                    } label: {
                        Label(
                            copiedCodeToast ? "已复制" : "复制连接码",
                            systemImage: copiedCodeToast ? KfrIcon.check.rawValue : KfrIcon.copy.rawValue
                        )
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                    .disabled(store.rdIdentity?.oneTimePassword.isEmpty ?? true)

                    Button {
                        Task { await store.refreshRustDeskIdentity(rotatePassword: true) }
                    } label: {
                        Label("换一个", systemImage: KfrIcon.refresh.rawValue)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .ghost))
                }
            }

            if let error = store.rdIdentityError {
                HStack(spacing: CcSpace.s2) {
                    Image(systemName: KfrIcon.warning.rawValue)
                        .foregroundStyle(CcPalette.warning)
                        .accessibilityHidden(true)
                    Text(error)
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.textSecondary)
                }
                .padding(CcSpace.s3)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(CcPalette.warningBg, in: .rect(cornerRadius: CcRadius.row))
            }
        }
        .padding(CcSpace.s6)
        .modifier(CcCardModifier(radius: CcRadius.panel, elevatedShadow: true))
    }

    @ViewBuilder
    private func passcodeBoxes(_ code: String) -> some View {
        let chars = Array(code)
        if chars.count <= 8 {
            HStack(spacing: CcSpace.s2) {
                ForEach(Array(chars.enumerated()), id: \.offset) { idx, ch in
                    if chars.count == 6 && idx == 3 {
                        Spacer().frame(width: CcSpace.s2)
                    }
                    Text(String(ch))
                        .font(CcType.display)
                        .foregroundStyle(CcPalette.textPrimary)
                        .frame(width: 44, height: 56)
                        .background(CcPalette.bgSubtle, in: .rect(cornerRadius: CcRadius.row))
                        .overlay {
                            RoundedRectangle(cornerRadius: CcRadius.row)
                                .strokeBorder(CcPalette.borderHairline, lineWidth: 1)
                                .allowsHitTesting(false)
                        }
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("本机连接码 \(code)")
        } else {
            Text(code)
                .font(CcType.display)
                .foregroundStyle(CcPalette.textPrimary)
                .textSelection(.enabled)
                .padding(.horizontal, CcSpace.s4)
                .padding(.vertical, CcSpace.s2)
                .background(CcPalette.bgSubtle, in: .rect(cornerRadius: CcRadius.row))
        }
    }

    // MARK: - 连接到对方

    private var connectPeerCard: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            Text("连接到对方")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)

            HStack(alignment: .top, spacing: CcSpace.s3) {
                VStack(alignment: .leading, spacing: 6) {
                    Text("对方设备 ID")
                        .font(CcType.footnoteMedium)
                        .foregroundStyle(CcPalette.textPrimary)
                    TextField("输入 9 位设备 ID 或 IP 地址", text: $rustDeskPeer)
                        .textFieldStyle(.roundedBorder)
                        .onChange(of: rustDeskPeer) { _, _ in
                            peerInputError = nil
                        }
                        .onSubmit { connectToRustDeskPeer() }
                    if let peerInputError {
                        Label(peerInputError, systemImage: KfrIcon.warning.rawValue)
                            .font(CcType.caption)
                            .foregroundStyle(CcPalette.danger)
                    }
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text("对方密码")
                        .font(CcType.footnoteMedium)
                        .foregroundStyle(CcPalette.textPrimary)
                    SecureField("一次性或固定密码", text: $rustDeskPassword)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 170)
                        .onSubmit { connectToRustDeskPeer() }
                }
            }

            HStack(spacing: CcSpace.s3) {
                Picker("对方系统", selection: $rustDeskPlatform) {
                    ForEach(DevicePlatform.allCases, id: \.self) { platform in
                        Text(platform.displayName).tag(platform)
                    }
                }
                .frame(width: 180)

                Toggle("仅观看", isOn: $rustDeskViewOnly)
                    .toggleStyle(.checkbox)

                Spacer()

                Button("连接", action: connectToRustDeskPeer)
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
                    .disabled(rustDeskPeer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(CcSpace.s5)
        .modifier(CcCardModifier(radius: CcRadius.panel))
    }


    private var formattedRustDeskId: String {
        guard let raw = store.rdIdentity?.deviceId, !raw.isEmpty else { return "—" }
        let digits = raw.filter(\.isNumber)
        if digits.count == 9, digits.count == raw.count {
            return "\(digits.prefix(3)) \(digits.dropFirst(3).prefix(3)) \(digits.suffix(3))"
        }
        return raw
    }

    private var onlinePillState: CcStatusPill.StateKind {
        guard let state = store.rdIdentity?.onlineState else { return .connecting }
        switch state {
        case .reachable(let ok):
            return ok ? .online(rttMs: nil) : .offline
        case .value(let val):
            return val > 0 ? .online(rttMs: nil) : .connecting
        case .label(let text):
            let lower = text.lowercased()
            if lower.contains("online") || lower.contains("ready") || lower.contains("connected") {
                return .online(rttMs: nil)
            }
            if lower.contains("off") || lower.contains("error") || lower.contains("fail") {
                return .offline
            }
            return .connecting
        }
    }

    private func connectToRustDeskPeer() {
        let peerId = rustDeskPeer.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !peerId.isEmpty else {
            peerInputError = "请输入对方设备 ID 或 IP 地址"
            return
        }
        let session = store.openRustDeskSession(
            peerId: peerId,
            password: rustDeskPassword,
            platform: rustDeskPlatform,
            viewOnly: rustDeskViewOnly
        )
        rustDeskPassword = ""
        openWindow(id: "stream-session", value: session.id)
    }

    private func copyToClipboard(_ text: String) {
        guard !text.isEmpty else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    private func triggerToast(_ flag: Binding<Bool>) {
        flag.wrappedValue = true
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.5))
            flag.wrappedValue = false
        }
    }

}
