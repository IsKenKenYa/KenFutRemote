// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 远程协助视图（本设备凭据 + 连接伙伴设备），遵循 docs/design/kfr-design-pages.html #assist 规范。

import AppKit
import SwiftUI

struct RemoteAssistView: View {
    @Bindable var store: AppStore
    @Environment(\.openWindow) private var openWindow

    @State private var showPassword = false
    @State private var copiedCredentials = false
    @State private var rustDeskPeer = ""
    @State private var rustDeskPassword = ""
    @State private var rustDeskPlatform: DevicePlatform = .windows
    @State private var peerInputError: String?
    @State private var remoteAssistEnabled: Bool?
    @State private var updatingRemoteAssist = false
    @State private var remoteAssistError: String?

    var body: some View {
        ScrollView {
            VStack(spacing: CcSpace.s4) {
                localDeviceCard
                connectPartnerCard
            }
            .frame(maxWidth: 680)
            .padding(.horizontal, CcSpace.s6)
            .padding(.vertical, CcSpace.s6)
            .frame(maxWidth: .infinity)
        }
        .task {
            await store.refreshRustDeskIdentity()
            await updateRemoteAssist()
        }
    }

    // MARK: - Top Card: 本设备

    private var localDeviceCard: some View {
        VStack(spacing: 0) {
            HStack(spacing: CcSpace.s3) {
                Text("本设备")
                    .font(CcType.title3)
                    .foregroundStyle(CcPalette.textPrimary)

                Spacer()

                CcStatusPill(kind: onlinePillState)
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 14)

            Rectangle()
                .fill(CcPalette.borderHairline)
                .frame(height: 1)

            VStack(alignment: .leading, spacing: CcSpace.s4) {
                Toggle("允许他人远程协助", isOn: Binding(
                    get: { remoteAssistEnabled ?? false },
                    set: { enabled in Task { await updateRemoteAssist(enabled) } }
                ))
                .toggleStyle(.switch)
                .disabled(remoteAssistEnabled == nil || updatingRemoteAssist)

                if let remoteAssistError {
                    Text(remoteAssistError)
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.danger)
                }

                HStack(alignment: .bottom, spacing: CcSpace.s8) {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("设备 ID")
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)

                        Text(formattedDeviceId)
                            .font(.system(size: 28, weight: .bold, design: .monospaced).monospacedDigit())
                            .foregroundStyle(CcPalette.textPrimary)
                            .textSelection(.enabled)
                            .lineLimit(1)
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        Text("密码 · 一次性密码")
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)

                        HStack(spacing: CcSpace.s2) {
                            Text(displayedPassword)
                                .font(.system(size: 22, weight: .semibold, design: .monospaced).monospacedDigit())
                                .tracking(showPassword ? 0.5 : 2.0)
                                .foregroundStyle(CcPalette.textPrimary)
                                .textSelection(.enabled)
                                .lineLimit(1)

                            KfrIconButton(
                                icon: showPassword ? .viewHidden : .viewOnly,
                                label: showPassword ? "隐藏密码" : "显示密码"
                            ) {
                                showPassword.toggle()
                            }
                            .disabled(store.rdIdentity?.oneTimePassword.isEmpty ?? true)

                            KfrIconButton(
                                icon: .refresh,
                                label: "刷新一次性密码"
                            ) {
                                Task { await store.refreshRustDeskIdentity(rotatePassword: true) }
                            }
                        }

                        Text("每次远控结束后刷新")
                            .font(.system(size: 11))
                            .foregroundStyle(CcPalette.textSecondary)
                    }

                    Spacer(minLength: CcSpace.s2)

                    Button {
                        copyCredentials()
                    } label: {
                        Label(
                            copiedCredentials ? "已复制" : "复制连接信息",
                            systemImage: copiedCredentials ? KfrIcon.check.rawValue : KfrIcon.copy.rawValue
                        )
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                    .disabled(store.rdIdentity?.deviceId.isEmpty ?? true)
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
            .padding(18)
        }
        .modifier(CcCardModifier(radius: CcRadius.card))
    }

    // MARK: - Bottom Card: 连接伙伴设备

    private var connectPartnerCard: some View {
        VStack(spacing: 0) {
            HStack(spacing: CcSpace.s3) {
                Text("连接伙伴设备")
                    .font(CcType.title3)
                    .foregroundStyle(CcPalette.textPrimary)

                Spacer()

                Picker("目标系统", selection: $rustDeskPlatform) {
                    ForEach(DevicePlatform.allCases, id: \.self) { platform in
                        Text(platform.displayName).tag(platform)
                    }
                }
                .labelsHidden()
                .frame(width: 116)
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 14)

            Rectangle()
                .fill(CcPalette.borderHairline)
                .frame(height: 1)

            VStack(alignment: .leading, spacing: CcSpace.s3) {
                HStack(alignment: .bottom, spacing: 10) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("伙伴的设备 ID 或 IP 地址")
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)
                        TextField("例如 482 117 905", text: $rustDeskPeer)
                            .textFieldStyle(.roundedBorder)
                            .onChange(of: rustDeskPeer) { _, _ in
                                peerInputError = nil
                            }
                            .onSubmit { connectToRustDeskPeer(viewOnly: false) }
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("密码")
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)
                        SecureField("一次性或固定密码", text: $rustDeskPassword)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 180)
                            .onSubmit { connectToRustDeskPeer(viewOnly: false) }
                    }

                    Button("连接") {
                        connectToRustDeskPeer(viewOnly: false)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
                    .disabled(trimmedPeerInput.isEmpty)

                    Button {
                        connectToRustDeskPeer(viewOnly: true)
                    } label: {
                        Label("仅观看", systemImage: KfrIcon.viewOnly.rawValue)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                    .disabled(trimmedPeerInput.isEmpty)
                }

                if let peerInputError {
                    Label(peerInputError, systemImage: KfrIcon.warning.rawValue)
                        .font(CcType.caption)
                        .foregroundStyle(CcPalette.danger)
                }
            }
            .padding(18)
        }
        .modifier(CcCardModifier(radius: CcRadius.card))
    }

    // MARK: - Helpers

    private func updateRemoteAssist(_ enabled: Bool? = nil) async {
        guard !updatingRemoteAssist else { return }
        updatingRemoteAssist = true
        remoteAssistError = nil
        defer { updatingRemoteAssist = false }
        do {
            remoteAssistEnabled = try await store.rdService.perform { bridge in
                if let enabled { return try bridge.setRemoteAssistEnabled(enabled) }
                return try bridge.getRemoteAssistEnabled()
            }
        } catch {
            remoteAssistError = error.localizedDescription
        }
    }

    private var formattedDeviceId: String {
        kfrFormatDeviceId(store.rdIdentity?.deviceId ?? "")
    }

    private var displayedPassword: String {
        guard let pw = store.rdIdentity?.oneTimePassword, !pw.isEmpty else {
            return "••••••••"
        }
        return showPassword ? pw : "••••••••"
    }

    private var trimmedPeerInput: String {
        rustDeskPeer.trimmingCharacters(in: .whitespacesAndNewlines)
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

    private func connectToRustDeskPeer(viewOnly: Bool) {
        let peerId = trimmedPeerInput.replacingOccurrences(of: " ", with: "")
        guard !peerId.isEmpty else {
            peerInputError = "请输入对方设备 ID 或 IP 地址"
            return
        }
        let session = store.openRustDeskSession(
            peerId: peerId,
            password: rustDeskPassword,
            platform: rustDeskPlatform,
            viewOnly: viewOnly
        )
        rustDeskPassword = ""
        openWindow(id: "stream-session", value: session.id)
    }

    private func copyCredentials() {
        guard let identity = store.rdIdentity, !identity.deviceId.isEmpty else { return }
        let text = "设备 ID：\(formattedDeviceId)\n一次性密码：\(identity.oneTimePassword)"
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copiedCredentials = true
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.5))
            copiedCredentials = false
        }
    }
}
