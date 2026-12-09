// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Pure ephemeral Remote Assist page (temporary 6-digit codes, never persists unattended trust).
// Mirrors Windows `RemoteAssistView.cs` 1:1; long-term paired devices live in `DirectDevicesView.swift`.

import AppKit
import Foundation
import SwiftUI

private enum AssistPasscodePolicyUI: String, CaseIterable, Identifiable {
    case tempOnly = "temp_only"
    case customOnly = "custom_only"
    case both = "both"

    var id: String { rawValue }

    var label: String {
        switch self {
        case .tempOnly: "仅使用临时验证码"
        case .customOnly: "仅使用自定义验证码"
        case .both: "同时使用两种验证码"
        }
    }
}

struct RemoteAssistView: View {
    @Bindable var store: AppStore
    @Environment(\.openWindow) private var openWindow

    @State private var customCodeDraft = ""
    @State private var showCodePlaintext = true
    @State private var showCustomCodeSheet = false
    @State private var copiedToast = false

    @State private var assistEndpoint = ""
    @State private var assistPasscode = ""
    @State private var recentEndpoints: [String] = []
    @State private var smartPasteHint = false
    @State private var isConnecting = false
    @State private var statusBanner: (isError: Bool, title: String, detail: String)?
    @State private var rustDeskPeer = ""
    @State private var rustDeskPassword = ""
    @State private var rustDeskPlatform = DevicePlatform.windows
    @State private var rustDeskViewOnly = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                rustDeskCard
                localHostCard
                temporaryAssistConnectCard

                if let banner = statusBanner {
                    statusResultCard(banner)
                }
            }
            .padding(.horizontal, 40)
            .padding(.vertical, 28)
            .frame(maxWidth: 680)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            store.reloadUnifiedStateFromRust()
            recentEndpoints = RecentAssistHistory.load()
            if assistEndpoint.isEmpty {
                assistEndpoint = store.lastLanTargetAddress
            }
        }
        .sheet(isPresented: $showCustomCodeSheet) {
            customCodeEditorSheet
        }
    }

    private var rustDeskCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("RustDesk 远程协助").font(.headline)
            if let identity = store.rdIdentity {
                LabeledContent("本机 ID", value: identity.deviceId).textSelection(.enabled)
                LabeledContent("一次性密码") {
                    HStack {
                        Text(identity.oneTimePassword).monospaced().textSelection(.enabled)
                        Button("刷新") { Task { await store.refreshRustDeskIdentity(rotatePassword: true) } }
                    }
                }
            }
            if let error = store.rdIdentityError {
                Text(error).font(.caption).foregroundStyle(.secondary)
            }
            TextField("对方设备 ID", text: $rustDeskPeer)
            SecureField("对方设备密码", text: $rustDeskPassword)
            HStack {
                Picker("对方系统", selection: $rustDeskPlatform) {
                    ForEach(DevicePlatform.allCases, id: \.self) { platform in
                        Text(platform.displayName).tag(platform)
                    }
                }
                Toggle("仅查看", isOn: $rustDeskViewOnly)
                Spacer()
                Button("连接") {
                    let session = store.openRustDeskSession(
                        peerId: rustDeskPeer.trimmingCharacters(in: .whitespacesAndNewlines),
                        password: rustDeskPassword, platform: rustDeskPlatform, viewOnly: rustDeskViewOnly
                    )
                    rustDeskPassword = ""
                    openWindow(id: "stream-session", value: session.id)
                }
                .buttonStyle(.borderedProminent)
                .disabled(rustDeskPeer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .textFieldStyle(.roundedBorder)
        .padding(22)
        .modifier(CcCardModifier(pureBackground: true, radius: 8, shadowOpacity: 0.03))
        .task { await store.refreshRustDeskIdentity() }
    }

    // MARK: - Card 1: 本设备（单端口 :52888 统一主机）

    private var localHostCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("本设备")
                        .font(.system(size: 15, weight: .semibold))
                    Text(store.hostStatusMessage)
                        .font(.caption)
                        .foregroundStyle(store.allowRemoteAssist || store.allowUnattendedPaired ? .green : .secondary)
                }
                Spacer()
                Toggle(
                    "允许他人远程协助",
                    isOn: Binding(
                        get: { store.allowRemoteAssist },
                        set: { store.setRemoteAssistEnabled($0) }
                    )
                )
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(!store.permissions.isScreenCaptureGranted)
            }

            if !store.permissions.isScreenCaptureGranted {
                Text("提示：请先在「设置 → 权限与安全」开启录屏权限，才能接受远程连接。")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }

            HStack(alignment: .top, spacing: 32) {
                VStack(alignment: .leading, spacing: 6) {
                    Text("本设备 ID")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text(formattedDeviceId)
                        .font(.system(size: 24, weight: .bold).monospacedDigit())
                        .textSelection(.enabled)
                    Text("直连地址：\(store.localLanEndpoint)")
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }

                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 4) {
                        Text("验证方式：")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Menu {
                            ForEach(AssistPasscodePolicyUI.allCases) { policy in
                                Button {
                                    store.updateAssistCodePolicy(policy.rawValue)
                                } label: {
                                    if currentPolicy == policy {
                                        Label(policy.label, systemImage: "checkmark")
                                    } else {
                                        Text(policy.label)
                                    }
                                }
                            }
                            Divider()
                            Button("修改自定义验证码…") {
                                customCodeDraft = store.customAssistPasscode
                                showCustomCodeSheet = true
                            }
                        } label: {
                            HStack(spacing: 3) {
                                Text(currentPolicy.label)
                                    .font(.caption.weight(.medium))
                                Image(systemName: "chevron.down")
                                    .font(.system(size: 9, weight: .semibold))
                            }
                            .foregroundStyle(.primary)
                        }
                        .menuStyle(.borderlessButton)
                        .fixedSize()
                    }

                    HStack(spacing: 8) {
                        Text(displayedPasscode)
                            .font(.system(size: 24, weight: .bold).monospacedDigit())
                            .foregroundStyle(store.allowRemoteAssist ? .primary : .secondary)

                        Button {
                            showCodePlaintext.toggle()
                        } label: {
                            Image(systemName: showCodePlaintext ? "eye" : "eye.slash")
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(showCodePlaintext ? "隐藏验证码" : "显示验证码")

                        Button {
                            store.rotateTemporaryPasscode()
                        } label: {
                            Image(systemName: "arrow.clockwise")
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .help("立即刷新 6 位临时验证码")
                        .accessibilityLabel("刷新 6 位临时验证码")
                    }

                    if let spki = store.storeInfo?.spki_sha256_hex, !spki.isEmpty {
                        Text("本机 SPKI：\(spki.prefix(16))…\(spki.suffix(8))")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.tertiary)
                    }
                }

                Spacer()

                Button {
                    copyAssistInvite()
                } label: {
                    Label(copiedToast ? "已复制" : "一键复制连接口令包", systemImage: copiedToast ? "checkmark" : "doc.on.doc")
                        .font(.system(size: 12.5, weight: .medium))
                }
                .buttonStyle(.borderedProminent)
            }

            Divider().opacity(0.35)

            HStack {
                Text("允许已配对的自有设备（当前 \(store.pairedClients.count) 台）免码无人值守直连本机")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Spacer()
                Toggle(
                    "",
                    isOn: Binding(
                        get: { store.allowUnattendedPaired },
                        set: { store.setUnattendedPairedEnabled($0) }
                    )
                )
                .labelsHidden()
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(!store.permissions.isScreenCaptureGranted)
            }
        }
        .padding(22)
        .modifier(CcCardModifier(pureBackground: true, radius: 8, shadowOpacity: 0.03))
    }

    // MARK: - Card 2: 远控伙伴设备（临时一次性协助，不写入永久免码信任）

    private var temporaryAssistConnectCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("远控伙伴设备（临时协助）")
                    .font(.system(size: 15, weight: .semibold))
                Spacer()
                Button("长期设备请用「添加直连设备」→") {
                    store.selectedDestination = .directDevices
                }
                .buttonStyle(.link)
                .font(.caption)
            }

            Text("临时一次性协助：输入对方 IP 和 6 位验证码立即协助一次，不会保存免码权限（长期使用的自有设备请前往左侧「添加直连设备」完成永久配对）。")
                .font(.caption)
                .foregroundStyle(.secondary)

            HStack(spacing: 10) {
                TextField("粘贴口令包或输入对方 IP（如 192.168.5.10:52888）", text: $assistEndpoint)
                    .textFieldStyle(.roundedBorder)
                    .onChange(of: assistEndpoint) { _, newValue in
                        applySmartPasteIfMatched(newValue)
                    }
                    .onSubmit {
                        if !isConnecting && !assistEndpoint.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            Task { await runTemporaryAssist() }
                        }
                    }

                TextField("6 位验证码", text: $assistPasscode)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 132)
                    .onChange(of: assistPasscode) { _, newValue in
                        applySmartPasteIfMatched(newValue)
                    }
                    .onSubmit {
                        if !isConnecting && !assistEndpoint.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            Task { await runTemporaryAssist() }
                        }
                    }

                Button {
                    Task { await runTemporaryAssist() }
                } label: {
                    if isConnecting {
                        ProgressView().controlSize(.small)
                    } else {
                        Text("开始临时协助")
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(
                    isConnecting
                        || assistEndpoint.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }

            if smartPasteHint {
                Label("已自动识别口令包中的连接地址与 6 位验证码", systemImage: "sparkles")
                    .font(.caption)
                    .foregroundStyle(.green)
            }

            if !recentEndpoints.isEmpty {
                HStack(spacing: 6) {
                    Text("最近连接：")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 6) {
                            ForEach(recentEndpoints, id: \.self) { recent in
                                Button {
                                    assistEndpoint = recent
                                } label: {
                                    Text(recent)
                                        .font(.caption2.monospacedDigit())
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 3)
                                        .background(Color.primary.opacity(0.07), in: Capsule())
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }
                }
            }
        }
        .padding(22)
        .modifier(CcCardModifier(pureBackground: true, radius: 8, shadowOpacity: 0.03))
    }

    private func statusResultCard(_ banner: (isError: Bool, title: String, detail: String)) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Image(systemName: banner.isError ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                    .foregroundStyle(banner.isError ? .orange : .green)
                Text(banner.title)
                    .font(.system(size: 13.5, weight: .semibold))
            }
            Text(banner.detail)
                .font(.caption)
                .foregroundStyle(.secondary)
                .textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .background(
            (banner.isError ? Color.orange : Color.green).opacity(0.10),
            in: RoundedRectangle(cornerRadius: 12, style: .continuous)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .stroke((banner.isError ? Color.orange : Color.green).opacity(0.30), lineWidth: 0.8)
        )
    }

    private var customCodeEditorSheet: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("设置自定义 6 位验证码")
                .font(.headline)
            TextField("请输入 6 位数字验证码", text: $customCodeDraft)
                .textFieldStyle(.roundedBorder)
            HStack {
                Spacer()
                Button("取消") { showCustomCodeSheet = false }
                Button("保存") {
                    let digits = customCodeDraft.filter(\.isNumber)
                    if digits.count == 6 {
                        showCustomCodeSheet = false
                        store.updateCustomPasscode(digits)
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(customCodeDraft.filter(\.isNumber).count != 6)
            }
        }
        .padding(20)
        .frame(width: 320)
    }

    // MARK: - Actions & Formatting

    private func runTemporaryAssist() async {
        let ep = assistEndpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        let code = assistPasscode.trimmingCharacters(in: .whitespacesAndNewlines)
        guard code.count == 6 && code.allSatisfy(\.isNumber) else {
            statusBanner = (true, "验证码格式无效", "临时远程协助必须输入对方屏幕上的 6 位纯数字验证码。")
            return
        }

        isConnecting = true
        defer { isConnecting = false }

        let outcome = await store.temporaryAssistConnect(endpoint: ep, passcode: code)
        if outcome.ok, let target = outcome.device {
            recentEndpoints = RecentAssistHistory.record(ep)
            assistPasscode = ""
            statusBanner = (
                false,
                outcome.message,
                "一次性会话 · 地址：\(outcome.result.media_endpoint) · SPKI：\(outcome.result.spki_sha256_hex.prefix(16))…"
            )
            if let session = await store.connect(device: target, viewOnly: false) {
                openWindow(id: "stream-session", value: session.id)
            }
        } else {
            statusBanner = (true, "临时协助未通过", outcome.message)
        }
    }

    private var currentPolicy: AssistPasscodePolicyUI {
        AssistPasscodePolicyUI(rawValue: store.assistCodePolicy) ?? .tempOnly
    }

    private var formattedDeviceId: String {
        let raw = store.localDeviceId.filter(\.isNumber)
        guard raw.count == 9 else { return store.localDeviceId }
        return "\(raw.prefix(3)) \(raw.dropFirst(3).prefix(3)) \(raw.suffix(3))"
    }

    private var displayedPasscode: String {
        let raw: String = switch currentPolicy {
        case .tempOnly: store.localTemporaryPasscode
        case .customOnly: store.customAssistPasscode.count == 6 ? store.customAssistPasscode : "未设置"
        case .both: store.localTemporaryPasscode
        }
        return showCodePlaintext ? raw : "••••••"
    }

    private func applySmartPasteIfMatched(_ raw: String) {
        let parsed = ConnectionPasscodePack.parseSmartPaste(raw)
        guard parsed.hasBoth, let ep = parsed.endpoint, let code = parsed.passcode else { return }
        if assistEndpoint != ep { assistEndpoint = ep }
        if assistPasscode != code { assistPasscode = code }
        smartPasteHint = true
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(2.0))
            smartPasteHint = false
        }
    }

    private func copyAssistInvite() {
        let codeToShare: String = switch currentPolicy {
        case .customOnly: store.customAssistPasscode.count == 6 ? store.customAssistPasscode : "未设置"
        case .tempOnly, .both: store.localTemporaryPasscode
        }
        let text = ConnectionPasscodePack.format(address: store.localLanEndpoint, passcode: codeToShare)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copiedToast = true
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.5))
            copiedToast = false
        }
    }
}
