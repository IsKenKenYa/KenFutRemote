// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 被控状态侧栏卡片、入站连接请求确认弹窗、安全密码设置分组与会话认证弹窗。

import SwiftUI
import UserNotifications

/// 左侧栏顶部的「本机被控中」紧凑蓝玻璃提示卡，遵循 docs/design/kfr-design-pages.html #main .ctrl-banner。
struct IncomingSecurityView: View {
    let store: AppStore

    var body: some View {
        if !store.incomingControllers.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    Image(systemName: "rectangle.inset.filled.and.person.filled")
                        .font(.system(size: 13, weight: .semibold))
                        .accessibilityHidden(true)
                    Text("本机被控中")
                        .font(CcType.bodySemibold)
                }
                .foregroundStyle(.white)

                Text("\(store.incomingControllers.count) 台设备正在控制此电脑")
                    .font(.system(size: 11.5))
                    .foregroundStyle(Color.white.opacity(0.90))

                VStack(spacing: 6) {
                    ForEach(store.incomingControllers) { peer in
                        HStack(spacing: 6) {
                            Image(systemName: KfrIcon.device.rawValue)
                                .font(.system(size: 12))
                                .foregroundStyle(Color.white.opacity(0.92))
                                .accessibilityHidden(true)

                            Text(peer.name.isEmpty ? kfrFormatDeviceId(peer.peerId) : peer.name)
                                .font(.system(size: 12, weight: .medium))
                                .foregroundStyle(.white)
                                .lineLimit(1)

                            Spacer(minLength: 4)

                            Button("断开") {
                                Task { await store.respondToIncoming(.disconnect, peer: peer) }
                            }
                            .buttonStyle(.plain)
                            .focusEffectDisabled()
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(Color(srgbHex: 0xB42318))
                            .padding(.horizontal, 8)
                            .frame(height: 22)
                            .background(Color.white.opacity(0.92), in: .rect(cornerRadius: 6))
                            .disabled(store.pendingIncomingActions.contains(peer.id))
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 6)
                        .background(Color.white.opacity(0.16), in: .rect(cornerRadius: 8))
                    }
                }
                .padding(.top, 2)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                LinearGradient(
                    colors: [
                        Color(srgbHex: 0x3563E9, alpha: 0.92),
                        Color(srgbHex: 0x5580F5, alpha: 0.88),
                    ],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                ),
                in: .rect(cornerRadius: 10)
            )
            .shadow(color: Color(srgbHex: 0x3563E9, alpha: 0.30), radius: 10, y: 4)
        }
    }
}

/// 临时远程协助入站连接请求确认弹窗（macOS 按钮顺序：左「拒绝」，右主按钮「允许」，30 秒无操作自动拒绝）。
struct IncomingRequestDialogView: View {
    static let defaultTimeoutSeconds = 30

    let store: AppStore
    let peer: KfrRdIncomingPeer
    let timeoutSeconds: Int
    @State private var remainingSeconds: Int

    init(store: AppStore, peer: KfrRdIncomingPeer, timeoutSeconds: Int = Self.defaultTimeoutSeconds) {
        self.store = store
        self.peer = peer
        let clamped = max(1, timeoutSeconds)
        self.timeoutSeconds = clamped
        _remainingSeconds = State(initialValue: clamped)
    }

    private var busy: Bool {
        store.pendingIncomingActions.contains(peer.id)
    }

    var body: some View {
        VStack(spacing: CcSpace.s4) {
            VStack(spacing: CcSpace.s2) {
                Image(systemName: KfrIcon.secure.rawValue)
                    .font(.system(size: 36, weight: .regular))
                    .foregroundStyle(CcPalette.accentText)
                    .accessibilityHidden(true)

                Text("有设备请求控制此电脑")
                    .font(CcType.title3)
                    .foregroundStyle(CcPalette.textPrimary)

                Text("通过设备编号与一次性密码验证 · \(remainingSeconds) 秒后自动拒绝")
                    .font(CcType.footnote.monospacedDigit())
                    .foregroundStyle(CcPalette.textSecondary)
            }

            HStack(spacing: CcSpace.s3) {
                Image(systemName: KfrIcon.device.rawValue)
                    .font(.system(size: 18))
                    .foregroundStyle(CcPalette.textSecondary)
                    .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: 2) {
                    Text(peer.name.isEmpty ? "远端设备" : peer.name)
                        .font(CcType.bodyMedium)
                        .foregroundStyle(CcPalette.textPrimary)
                        .lineLimit(1)
                    Text("ID \(kfrFormatDeviceId(peer.peerId)) · \(peer.ip)")
                        .font(CcType.captionMono)
                        .foregroundStyle(CcPalette.textSecondary)
                        .textSelection(.enabled)
                }

                Spacer(minLength: 0)
            }
            .padding(.horizontal, CcSpace.s3)
            .padding(.vertical, 10)
            .background(CcPalette.bgSubtle, in: .rect(cornerRadius: 10))

            HStack(spacing: CcSpace.s2) {
                Button("拒绝（\(remainingSeconds)）") {
                    Task { await store.respondToIncoming(.reject, peer: peer) }
                }
                .monospacedDigit()
                .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                .frame(maxWidth: .infinity)
                .keyboardShortcut(.cancelAction)
                .disabled(busy)

                Button("允许") {
                    Task { await store.respondToIncoming(.accept, peer: peer) }
                }
                .buttonStyle(KfrActionButtonStyle(variant: .primary))
                .frame(maxWidth: .infinity)
                .keyboardShortcut(.defaultAction)
                .disabled(busy || !store.canEnableIncomingControl)
            }
        }
        .padding(CcSpace.s5)
        .frame(width: 400)
        .interactiveDismissDisabled()
        .task(id: peer.id) {
            remainingSeconds = timeoutSeconds
            while remainingSeconds > 0 && !Task.isCancelled {
                do {
                    try await Task.sleep(for: .seconds(1))
                } catch {
                    return
                }
                guard !Task.isCancelled else { return }
                remainingSeconds -= 1
            }
            guard !Task.isCancelled, !busy else { return }
            await store.respondToIncoming(.reject, peer: peer)
        }
    }
}

@MainActor
final class IncomingRequestPresenter: NSObject, UNUserNotificationCenterDelegate {
    private var panel: NSPanel?
    private var displayedPeerId: UInt32?
    private var notificationCenter: UNUserNotificationCenter?

    func configureNotifications() {
        guard Bundle.main.bundleIdentifier != nil, Bundle.main.bundleURL.pathExtension == "app" else { return }
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        notificationCenter = center
    }

    func update(store: AppStore, previous: [KfrRdIncomingPeer]) {
        let requests = store.canEnableIncomingControl ? store.incomingRequests : []
        if let peer = requests.first {
            if displayedPeerId != peer.id {
                let approvalPanel = panel ?? makePanel()
                approvalPanel.contentView = NSHostingView(rootView: IncomingRequestDialogView(store: store, peer: peer))
                approvalPanel.orderFrontRegardless()
                panel = approvalPanel
                displayedPeerId = peer.id
            }
        } else {
            panel?.close()
            panel = nil
            displayedPeerId = nil
        }

        guard let center = notificationCenter else { return }
        let requestIds = Set(requests.map(\.id))
        let previousIds = Set(previous.map(\.id))
        let removed = previousIds.subtracting(requestIds).map(notificationId)
        if !removed.isEmpty {
            center.removePendingNotificationRequests(withIdentifiers: removed)
            center.removeDeliveredNotifications(withIdentifiers: removed)
        }
        for id in requestIds.subtracting(previousIds) {
            notifyIncoming(id, center: center, store: store)
        }
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list]
    }

    private func makePanel() -> NSPanel {
        let panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 260),
            styleMask: [.titled, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.title = "远程控制请求"
        panel.level = .floating
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.center()
        return panel
    }

    private func notificationId(_ id: UInt32) -> String { "kfr.incoming.\(id)" }

    private func notifyIncoming(_ id: UInt32, center: UNUserNotificationCenter, store: AppStore) {
        let identifier = notificationId(id)
        Task { [weak store] in
            do {
                guard try await center.requestAuthorization(options: [.alert]),
                      let store, store.incomingRequests.contains(where: { $0.id == id }) else { return }
                let content = UNMutableNotificationContent()
                content.title = "远程控制请求"
                content.body = "请在 KenFutRemote 中允许或拒绝此请求。"
                try await center.add(UNNotificationRequest(identifier: identifier, content: content, trigger: nil))
                if !store.incomingRequests.contains(where: { $0.id == id }) {
                    center.removeDeliveredNotifications(withIdentifiers: [identifier])
                }
            } catch {
                store?.diagnostics.log(level: "WARN", category: "incoming", error.localizedDescription)
            }
        }
    }
}

/// 设置「安全」页签中的访问权限与密码分组表单。
struct ScreenRecordingWarning: View {
    let store: AppStore
    @State private var couldNotOpenSettings = false

    var body: some View {
        HStack(spacing: CcSpace.s3) {
            Label(AppStore.screenRecordingRequiredMessage, systemImage: KfrIcon.warning.rawValue)
                .font(CcType.footnote)
                .foregroundStyle(CcPalette.textPrimary)
            Spacer(minLength: CcSpace.s2)
            Button("打开系统设置") {
                Task {
                    do { try await store.permissions.openSystemSettings(for: .screenCapture) }
                    catch { couldNotOpenSettings = true }
                }
            }
            .buttonStyle(KfrActionButtonStyle(variant: .secondary))
        }
        .padding(CcSpace.s3)
        .background(CcPalette.warningBg, in: .rect(cornerRadius: CcRadius.row))
        .alert("无法打开系统设置", isPresented: $couldNotOpenSettings) {
            Button("好", role: .cancel) { couldNotOpenSettings = false }
        } message: {
            Text("请在「隐私与安全性」中打开「屏幕与系统音频录制」。")
        }
    }
}

struct RemoteAssistPermissionToggle: View {
    let store: AppStore

    var body: some View {
        VStack(alignment: .leading, spacing: CcSpace.s2) {
            Toggle("允许他人远程协助", isOn: Binding(
                get: { store.remoteAssistEnabled == true },
                set: { enabled in Task { await store.updateRemoteAssist(enabled) } }
            ))
            .toggleStyle(.switch)
            .disabled(store.remoteAssistEnabled == nil || store.updatingRemoteAssist
                      || (!store.canEnableIncomingControl && store.remoteAssistEnabled != true))

            if let error = store.remoteAssistError {
                Text(error).font(CcType.footnote).foregroundStyle(CcPalette.danger)
            }
        }
    }
}

struct PermanentPasswordSettingsView: View {
    let store: AppStore
    private var service: KfrRdService { store.rdService }
    @State private var status: KfrRdPermanentPasswordStatus?
    @State private var password = ""
    @State private var busy = false
    @State private var confirmingPasswordClear = false
    @State private var feedback: (isError: Bool, text: String)?

    private var method: KfrRdVerificationMethod? {
        status.flatMap { KfrRdVerificationMethod(rawValue: $0.verificationMethod) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            MacSettingsGroup(title: "访问权限") {
                MacSettingsRow(title: "允许他人远程协助") {
                    RemoteAssistPermissionToggle(store: store)
                        .labelsHidden()
                }
                MacFormDivider()
                MacSettingsRow(
                    title: "允许同账号设备控制本机",
                    subtitle: "已登录同一账号的设备可以直接连接"
                ) {
                    Toggle("允许同账号设备控制本机", isOn: Binding(
                        get: { status?.allowSameAccount == true },
                        set: { enabled in
                            Task {
                                await update {
                                    try await store.setAllowSameAccount(enabled)
                                    status?.allowSameAccount = enabled
                                }
                            }
                        }
                    ))
                    .labelsHidden()
                    .toggleStyle(.switch)
                    .disabled(status == nil || busy || (!store.canEnableIncomingControl && status?.allowSameAccount != true))
                }
            }
            .task { await store.updateRemoteAssist() }

            MacSettingsGroup(title: "密码") {
                MacSettingsRow(title: "密码验证方式") {
                    Picker("密码验证方式", selection: Binding(
                        get: { method },
                        set: { selection in
                            guard let selection, selection != method else { return }
                            Task {
                                await update {
                                    try await service.perform { try $0.setApproveMode(selection) }
                                    status?.verificationMethod = selection.rawValue
                                }
                            }
                        }
                    )) {
                        if method == nil {
                            Text(status?.verificationMethod ?? "请选择").tag(nil as KfrRdVerificationMethod?)
                        }
                        ForEach(KfrRdVerificationMethod.allCases) { item in
                            Text(item.label).tag(Optional(item))
                        }
                    }
                    .labelsHidden()
                    .frame(width: 200)
                    .disabled(status == nil || busy)
                }

                MacFormDivider()

                MacSettingsRow(
                    title: "固定密码",
                    subtitle: passwordSubtitle
                ) {
                    HStack(spacing: CcSpace.s2) {
                        SecureField("输入新固定密码", text: $password)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 168)
                            .disabled(status == nil || busy)
                            .onSubmit { Task { await savePassword() } }

                        Button("保存") {
                            Task { await savePassword() }
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .primary))
                        .disabled(status == nil || method == nil || password.isEmpty || busy)
                    }
                }

                if status?.hasPassword == true {
                    MacFormDivider()
                    MacSettingsRow(title: "清除固定密码") {
                        Button("清除固定密码", role: .destructive) {
                            confirmingPasswordClear = true
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .danger))
                        .disabled(busy)
                    }
                }

                if let feedback {
                    MacFormDivider()
                    HStack(spacing: 6) {
                        Image(systemName: feedback.isError ? KfrIcon.warning.rawValue : KfrIcon.checkCircle.rawValue)
                        Text(feedback.text)
                    }
                    .font(CcType.footnote)
                    .foregroundStyle(feedback.isError ? CcPalette.danger : CcPalette.successText)
                    .padding(.horizontal, CcSpace.s3)
                    .padding(.vertical, CcSpace.s2)
                }
            }
        }
        .task {
            await update { status = try await service.permanentPasswordStatus() }
        }
        .alert("清除固定密码？", isPresented: $confirmingPasswordClear) {
            Button("取消", role: .cancel) {}
            Button("清除", role: .destructive) {
                Task {
                    await update {
                        try await service.perform { try $0.clearPermanentPassword() }
                        status?.hasPassword = false
                        password = ""
                    }
                }
            }
        } message: {
            Text("清除后，使用该密码的设备将无法通过固定密码连接。")
        }
    }

    private var passwordSubtitle: String {
        guard let status else { return "正在读取当前配置…" }
        return status.hasPassword ? "已设置 · 用于无人值守连接" : "未设置固定密码"
    }

    private func savePassword() async {
        guard let method, !password.isEmpty else { return }
        await update {
            try await service.setPermanentPassword(password, verificationMethod: method)
            password = ""
            status?.hasPassword = true
            feedback = (false, "已更新固定密码。")
        }
    }

    private func update(_ action: @MainActor () async throws -> Void) async {
        guard !busy else { return }
        busy = true
        feedback = nil
        defer { busy = false }
        do {
            try await action()
        } catch {
            feedback = (true, error.localizedDescription)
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
            if !challenge.text.isEmpty {
                Text(challenge.text)
                    .foregroundStyle(CcPalette.textSecondary)
            }
            Group {
                if challenge.isTwoFactor {
                    TextField("6 位验证码", text: $code)
                        .monospacedDigit()
                } else {
                    SecureField("设备密码", text: $code)
                }
            }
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
