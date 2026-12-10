import SwiftUI

struct IncomingSecurityView: View {
    let store: AppStore

    var body: some View {
        if !store.incomingControllers.isEmpty || !store.incomingRequests.isEmpty {
            VStack(spacing: 8) {
                ForEach(store.incomingControllers) { peer in
                    HStack(spacing: 12) {
                        Label("本机被控中", systemImage: "exclamationmark.shield.fill")
                            .font(.headline)
                            .foregroundStyle(CcPalette.danger)
                        Text(peer.name.isEmpty ? peer.peerId : "\(peer.name) · \(peer.peerId)")
                            .lineLimit(1)
                        Spacer()
                        action(.disconnect, peer: peer, destructive: true)
                    }
                    .padding(12)
                    .background(CcPalette.warningBg, in: .rect(cornerRadius: 8))
                }
                if let peer = store.incomingRequests.first {
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 4) {
                            Label("远程控制请求", systemImage: "person.badge.shield.checkmark")
                                .font(.headline)
                            Text("\(peer.name) · ID \(peer.peerId) · \(peer.ip)")
                                .textSelection(.enabled)
                        }
                        Spacer()
                        action(.reject, peer: peer, destructive: true)
                        action(.accept, peer: peer, destructive: false)
                    }
                    .padding(12)
                    .background(.regularMaterial, in: .rect(cornerRadius: 8))
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 32)
            .padding(.bottom, 8)
            .background(CcPalette.bgContent)
        }
    }

    private func action(_ action: KfrRdIncomingAction, peer: KfrRdIncomingPeer, destructive: Bool) -> some View {
        Button(action.label, role: destructive ? .destructive : nil) {
            Task { await store.respondToIncoming(action, peer: peer) }
        }
        .buttonStyle(.borderedProminent)
        .tint(destructive ? CcPalette.danger : CcPalette.accent)
        .disabled(store.pendingIncomingActions.contains(peer.id))
    }
}

struct PermanentPasswordSettingsView: View {
    let service: KfrRdService
    @State private var status: KfrRdPermanentPasswordStatus?
    @State private var method: KfrRdVerificationMethod?
    @State private var password = ""
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            HStack(spacing: CcSpace.s3) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("允许同账号控制本设备").font(CcType.bodyMedium)
                    Text("同一账号名下的个人设备无需输入密码，直接一键连接。")
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.textSecondary)
                }
                Spacer(minLength: 0)
                Toggle("允许同账号控制本设备", isOn: Binding(
                    get: { status?.allowSameAccount ?? true },
                    set: { enabled in Task { await updateSameAccount(enabled) } }
                ))
                .labelsHidden()
                .toggleStyle(.switch)
                .disabled(status == nil || busy)
            }
            Divider()
            HStack {
                Text("远程协助访问密码").font(CcType.bodySemibold)
                Spacer()
                if let status {
                    Text(status.hasPassword ? "已设置固定密码" : "未设置固定密码")
                        .foregroundStyle(.secondary)
                }
                Button("刷新") { Task { await update(save: false) } }
                    .disabled(busy)
            }
            Picker("验证方式", selection: $method) {
                if method == nil {
                    Text(status?.verificationMethod ?? "请选择").tag(nil as KfrRdVerificationMethod?)
                }
                ForEach(KfrRdVerificationMethod.allCases) { method in
                    Text(method.label).tag(Optional(method))
                }
            }
            .disabled(status == nil || busy)
            HStack {
                SecureField("输入固定密码", text: $password)
                    .textFieldStyle(.roundedBorder)
                    .disabled(status == nil || busy)
                Button("保存") { Task { await update(save: true) } }
                    .disabled(status == nil || method == nil || password.isEmpty || busy)
            }
            if busy { ProgressView().controlSize(.small) }
            if let errorMessage {
                Text(errorMessage).font(.footnote).foregroundStyle(CcPalette.danger)
            }
        }
        .task { await update(save: false) }
    }

    private func update(save: Bool) async {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            if save, let method {
                try await service.setPermanentPassword(password, verificationMethod: method)
                password = ""
            }
            let current = try await service.permanentPasswordStatus()
            status = current
            method = KfrRdVerificationMethod(rawValue: current.verificationMethod)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func updateSameAccount(_ enabled: Bool) async {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            try await service.setAllowSameAccount(enabled)
            let current = try await service.permanentPasswordStatus()
            status = current
            method = KfrRdVerificationMethod(rawValue: current.verificationMethod)
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

struct SessionAuthenticationSheet: View {
    let challenge: KfrRdAuthenticationChallenge
    let submit: (String, Bool) async throws -> Void
    let cancel: () -> Void
    @State private var code = ""
    @State private var trustDevice = false
    @State private var submitting = false
    @State private var errorMessage: String?

    private var canSubmit: Bool {
        guard !submitting else { return false }
        if !challenge.isTwoFactor { return !code.isEmpty }
        return code.utf8.count == 6 && code.utf8.allSatisfy { (48...57).contains($0) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(challenge.isTwoFactor ? "两步验证" : (challenge.isRetry ? "请重新输入设备密码" : "输入设备密码"))
                .font(.headline)
            SecureField(challenge.isTwoFactor ? "6 位验证码" : "设备密码", text: $code)
                .textFieldStyle(.roundedBorder)
                .disabled(submitting)
                .onSubmit(submitCode)
            if challenge.isTwoFactor {
                Toggle("信任此设备", isOn: $trustDevice)
                    .disabled(submitting)
            }
            if let errorMessage {
                Text(errorMessage).foregroundStyle(CcPalette.danger)
            }
            HStack {
                Spacer()
                if submitting { ProgressView().controlSize(.small) }
                Button("取消", role: .cancel, action: cancel)
                Button("验证", action: submitCode)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canSubmit)
            }
        }
        .padding(24)
        .frame(width: 380)
        .interactiveDismissDisabled()
    }

    private func submitCode() {
        guard canSubmit else { return }
        submitting = true
        errorMessage = nil
        Task {
            defer { submitting = false }
            do {
                try await submit(code, trustDevice)
                code = ""
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }
}
