// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 工具栏账户弹出层（已登录状态 / 未登录表单），遵循 docs/design/kfr-design-pages.html #account 规范。

import SwiftUI

struct AccountPopoverView: View {
    @Bindable var store: AppStore
    @Environment(\.dismiss) private var dismiss

    @State private var username = ""
    @State private var password = ""
    @State private var totpCode = ""
    @State private var serverHost = "默认服务器"
    @State private var status: (isError: Bool, text: String)?
    @State private var busy = false

    var body: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            if let account = store.rustDeskAccount {
                signedInContent(account: account)
            } else {
                signedOutContent
            }

            if let status {
                Label(
                    status.text,
                    systemImage: status.isError ? KfrIcon.warning.rawValue : KfrIcon.checkCircle.rawValue
                )
                .font(CcType.footnote)
                .foregroundStyle(status.isError ? CcPalette.danger : CcPalette.successText)
                .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(CcSpace.s4)
        .frame(width: 300)
        .task {
            await loadServerHost()
        }
    }

    // MARK: - Signed In

    private func signedInContent(account: String) -> some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            HStack(spacing: CcSpace.s3) {
                Circle()
                    .fill(CcPalette.bgSelected)
                    .frame(width: 44, height: 44)
                    .overlay {
                        Image(systemName: KfrIcon.account.rawValue)
                            .font(.system(size: 20, weight: .regular))
                            .foregroundStyle(CcPalette.accentText)
                    }

                VStack(alignment: .leading, spacing: 2) {
                    Text(account)
                        .font(CcType.title3)
                        .foregroundStyle(CcPalette.textPrimary)
                        .lineLimit(1)
                    Text("已登录 · \(serverHost)")
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.textSecondary)
                        .lineLimit(1)
                }

                Spacer(minLength: CcSpace.s1)

                Button {
                    Task { await signOut() }
                } label: {
                    Image(systemName: "rectangle.portrait.and.arrow.right")
                        .font(.system(size: 14, weight: .regular))
                        .foregroundStyle(CcPalette.textSecondary)
                        .frame(width: 28, height: 28)
                        .contentShape(.rect(cornerRadius: CcRadius.control))
                }
                .buttonStyle(.plain)
                .focusEffectDisabled()
                .disabled(busy)
                .help("退出登录")
                .accessibilityLabel("退出登录")
            }

            VStack(spacing: 0) {
                kvRow(
                    icon: KfrIcon.device.rawValue,
                    label: "本账号设备",
                    value: "\(store.rustDeskDevices.count) 台 · \(store.rustDeskDevices.count(where: \.isOnline)) 台在线",
                    valueColor: CcPalette.textSecondary
                )
                MacFormDivider()
                kvRow(
                    icon: "server.rack",
                    label: "服务器",
                    value: serverStatusInfo.label,
                    valueColor: serverStatusInfo.color
                )
            }
            .background(CcPalette.macFormBg, in: .rect(cornerRadius: 10))
            .overlay {
                RoundedRectangle(cornerRadius: 10)
                    .strokeBorder(CcPalette.macRowLine, lineWidth: 0.5)
                    .allowsHitTesting(false)
            }

            HStack(spacing: CcSpace.s2) {
                Button("管理设备") {
                    store.selectedDestination = .allDevices
                    dismiss()
                }
                .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                .frame(maxWidth: .infinity)

                Button("服务器设置") {
                    store.openSettings(tab: .network)
                    dismiss()
                }
                .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                .frame(maxWidth: .infinity)
            }
        }
    }

    private func kvRow(icon: String, label: String, value: String, valueColor: Color) -> some View {
        HStack(spacing: CcSpace.s2) {
            Image(systemName: icon)
                .font(.system(size: 13))
                .foregroundStyle(CcPalette.textSecondary)
                .frame(width: 16)
                .accessibilityHidden(true)
            Text(label)
                .font(CcType.body)
                .foregroundStyle(CcPalette.textPrimary)
            Spacer(minLength: CcSpace.s2)
            Text(value)
                .font(CcType.footnote.monospacedDigit())
                .foregroundStyle(valueColor)
                .lineLimit(1)
        }
        .padding(.horizontal, CcSpace.s3)
        .frame(minHeight: 38)
    }

    // MARK: - Signed Out

    private var signedOutContent: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            HStack(spacing: CcSpace.s3) {
                Circle()
                    .fill(CcPalette.bgSubtle)
                    .frame(width: 40, height: 40)
                    .overlay {
                        Image(systemName: KfrIcon.account.rawValue)
                            .font(.system(size: 18))
                            .foregroundStyle(CcPalette.textSecondary)
                    }
                VStack(alignment: .leading, spacing: 2) {
                    Text("登录账号")
                        .font(CcType.title3)
                        .foregroundStyle(CcPalette.textPrimary)
                    Text("同步设备列表并免密直连 · \(serverHost)")
                        .font(.system(size: 11))
                        .foregroundStyle(CcPalette.textSecondary)
                        .lineLimit(1)
                }
            }

            VStack(spacing: CcSpace.s2) {
                TextField("用户名", text: $username)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit { Task { await signIn() } }
                SecureField("密码", text: $password)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit { Task { await signIn() } }
                TextField("动态验证码（可选）", text: $totpCode)
                    .monospacedDigit()
                    .textFieldStyle(.roundedBorder)
                    .onSubmit { Task { await signIn() } }
            }
            .disabled(busy)

            HStack(spacing: CcSpace.s2) {
                Button("服务器设置") {
                    store.openSettings(tab: .network)
                    dismiss()
                }
                .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                Spacer()

                if busy {
                    ProgressView().controlSize(.small)
                }

                Button("登录") {
                    Task { await signIn() }
                }
                .buttonStyle(KfrActionButtonStyle(variant: .primary))
                .disabled(busy || username.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || password.isEmpty)
            }
        }
    }

    // MARK: - Helpers & Actions

    private var serverStatusInfo: (label: String, color: Color) {
        guard let state = store.rdIdentity?.onlineState else {
            return ("连接中", CcPalette.textSecondary)
        }
        switch state {
        case .reachable(let ok):
            return ok ? ("正常", CcPalette.successText) : ("离线", CcPalette.textSecondary)
        case .value(let val):
            return val > 0 ? ("正常", CcPalette.successText) : ("连接中", CcPalette.textSecondary)
        case .label(let text):
            let lower = text.lowercased()
            if lower.contains("online") || lower.contains("ready") || lower.contains("connected") {
                return ("正常", CcPalette.successText)
            }
            if lower.contains("off") || lower.contains("error") || lower.contains("fail") {
                return ("离线", CcPalette.danger)
            }
            return ("连接中", CcPalette.textSecondary)
        }
    }

    private func loadServerHost() async {
        guard let cfg = try? await store.rdService.serverConfig() else { return }
        let raw = !cfg.apiServer.isEmpty ? cfg.apiServer : cfg.idServer
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            serverHost = "默认服务器"
            return
        }
        if let url = URL(string: trimmed), let host = url.host, !host.isEmpty {
            serverHost = host
        } else {
            serverHost = trimmed
        }
    }

    private func signIn() async {
        let user = username.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !busy, !user.isEmpty, !password.isEmpty else { return }
        busy = true
        status = nil
        defer { busy = false }
        do {
            try await store.signInToRustDesk(
                username: user,
                password: password,
                totpCode: totpCode.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : totpCode
            )
            password = ""
            totpCode = ""
            status = (false, "登录成功。")
        } catch {
            status = (true, error.localizedDescription)
        }
    }

    private func signOut() async {
        guard !busy else { return }
        busy = true
        status = nil
        defer { busy = false }
        do {
            try await store.signOutOfRustDesk()
            status = (false, "已退出登录。")
        } catch {
            status = (true, error.localizedDescription)
        }
    }
}
