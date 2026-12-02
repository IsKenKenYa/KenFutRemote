// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Single-port (`:52888`) Remote Assist & Direct Pairing UI backed 100% by shared Rust `kfr-core`.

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

    @State private var lanPasscode = ""
    @State private var pairPermanently = true
    @State private var isConnecting = false
    @State private var statusBanner: (isError: Bool, title: String, detail: String)?
    @State private var lastResult: DirectConnectResultDTO?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                localHostCard
                outboundConnectCard

                if let banner = statusBanner {
                    statusResultCard(banner)
                }

                if !store.pairedClients.isEmpty {
                    pairedClientsCard
                }
            }
            .padding(28)
            .frame(maxWidth: 780)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            store.reloadUnifiedStateFromRust()
        }
        .sheet(isPresented: $showCustomCodeSheet) {
            customCodeEditorSheet
        }
    }

    // MARK: - Card 1: 本设备单端口 (:52888) 统一主机

    private var localHostCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("本设备（单端口 :52888 统一主机）")
                        .font(.system(size: 15, weight: .semibold))
                    Text(store.hostStatusMessage)
                        .font(.caption)
                        .foregroundStyle(store.allowRemoteAssist || store.allowUnattendedPaired ? .green : .secondary)
                }
                Spacer()
                Toggle(
                    "允许临时远程协助",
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
                    Text("局域网直连地址（认证 + 媒体同端口）")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text(store.localLanEndpoint)
                        .font(.system(size: 20, weight: .bold).monospacedDigit())
                        .textSelection(.enabled)
                    Text("设备 ID：\(formattedDeviceId)")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.tertiary)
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

                        Button {
                            store.rotateTemporaryPasscode()
                        } label: {
                            Image(systemName: "arrow.clockwise")
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .help("立即刷新 6 位临时验证码")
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
                    Text(copiedToast ? "已复制" : "复制并分享")
                        .font(.system(size: 12.5, weight: .medium))
                }
                .buttonStyle(.bordered)
            }
        }
        .padding(20)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
    }

    // MARK: - Card 2: 连接远程主机（单端口 :52888，支持永久免码配对与一次性协助）

    private var outboundConnectCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("连接局域网 / 组网主机（单端口 :52888）")
                    .font(.system(size: 15, weight: .semibold))
                Spacer()
                Toggle("永久配对（后续免验证码直连）", isOn: $pairPermanently)
                    .toggleStyle(.checkbox)
                    .controlSize(.small)
            }

            Text(
                pairPermanently
                    ? "首次输入 6 位验证码完成 Ed25519 公钥双向交换后，该主机永久写入我的设备，以后免码秒连（即使对方关闭临时协助）。"
                    : "一次性临时协助模式：仅本次有效，保留 TOFU 证书指纹校验，不授予永久免码权限。"
            )
            .font(.caption)
            .foregroundStyle(.secondary)

            HStack(spacing: 10) {
                TextField(
                    "主机 IP（如 192.168.5.10:52888 或 Tailscale IP）",
                    text: Binding(
                        get: { store.lastLanTargetAddress },
                        set: { store.lastLanTargetAddress = $0 }
                    )
                )
                .textFieldStyle(.roundedBorder)

                TextField("6 位码（已配对可留空）", text: $lanPasscode)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 155)

                Button {
                    Task { await runDirectConnect() }
                } label: {
                    if isConnecting {
                        ProgressView().controlSize(.small)
                    } else {
                        Text(lanPasscode.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "免码直连" : (pairPermanently ? "配对并连接" : "协助连接"))
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(isConnecting || store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
    }

    // MARK: - Card 3: 已授信免码控制端列表（可一键撤销）

    private var pairedClientsCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("已授信的免码控制端（\(store.pairedClients.count) 台）")
                .font(.system(size: 13.5, weight: .semibold))
            Text("以下设备已通过 6 位验证码完成 Ed25519 公钥配对，可免验证码直连本机；点击撤销后立即失效。")
                .font(.caption)
                .foregroundStyle(.secondary)

            ForEach(store.pairedClients) { client in
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("\(client.display_name) (\(client.platform))")
                            .font(.system(size: 13, weight: .medium))
                        Text("Ed25519：\(client.ed25519_pub_hex.prefix(16))…\(client.ed25519_pub_hex.suffix(8))")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button("撤销信任", role: .destructive) {
                        store.revokePairedClient(ed25519PubHex: client.ed25519_pub_hex)
                    }
                    .controlSize(.small)
                    .buttonStyle(.bordered)
                }
                .padding(.vertical, 4)
            }
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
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

            if let res = lastResult, res.accepted {
                Button("立即打开远控画面") {
                    Task {
                        if let dev = store.ownedDevices.first(where: { $0.observedAddress == res.endpoint }),
                           let session = await store.connect(device: dev, viewOnly: false)
                        {
                            store.selectedDestination = .device(dev.id)
                            openWindow(id: "stream-session", value: session.id)
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .padding(.top, 4)
            }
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

    private func runDirectConnect() async {
        let ep = store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines)
        let code = lanPasscode.trimmingCharacters(in: .whitespacesAndNewlines)
        if !code.isEmpty && (code.count != 6 || !code.allSatisfy(\.isNumber)) {
            statusBanner = (true, "验证码格式无效", "请输入 6 位纯数字验证码，或留空以使用已配对设备的 Ed25519 免码连接。")
            return
        }

        isConnecting = true
        lastResult = nil
        defer { isConnecting = false }

        let res = await store.directConnect(
            endpoint: ep,
            passcode: code.isEmpty ? nil : code,
            pairPermanently: !code.isEmpty && pairPermanently
        )
        lastResult = res

        if res.accepted {
            lanPasscode = ""
            let modeLabel = res.paired ? "永久 Ed25519 配对已建立（以后免码秒连）" : "一次性远程协助已建立"
            statusBanner = (
                false,
                "已验证并连接至 \(res.host_display_name) — \(modeLabel)",
                "地址：\(res.media_endpoint) · 平台：\(res.host_platform) · SPKI：\(res.spki_sha256_hex.prefix(16))…"
            )
            // Auto-select & launch remote stream window immediately!
            if let dev = store.ownedDevices.first(where: { $0.observedAddress == res.endpoint }) {
                store.selectedDestination = .device(dev.id)
                if let session = await store.connect(device: dev, viewOnly: false) {
                    openWindow(id: "stream-session", value: session.id)
                }
            }
        } else if res.needs_passcode {
            statusBanner = (
                true,
                "首次连接或信任已失效，需要输入 6 位验证码",
                "请在右侧输入对方屏幕显示的 6 位验证码完成配对（勾选「永久配对」后以后免码直连）。"
            )
        } else {
            let reasonText: String = switch res.reason {
            case "incoming_disabled": "被控端未开启「允许临时远程协助」开关。"
            case "incorrect_passcode": "6 位验证码错误，请核对对方屏幕。"
            case "rate_limited": "错误次数过多，已被对方限流锁定 30 秒。"
            case "unpaired_client": "本机未在对方信任列表中（可能已被撤销），请重新输入 6 位验证码配对。"
            default: res.error ?? res.reason ?? "连接失败，请确认对方已启动且放行 UDP 52888。"
            }
            statusBanner = (true, "连接未通过", reasonText)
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

    private func copyAssistInvite() {
        let codeToShare: String = switch currentPolicy {
        case .customOnly: store.customAssistPasscode.count == 6 ? store.customAssistPasscode : "未设置"
        case .tempOnly, .both: store.localTemporaryPasscode
        }
        let text = "KenFutRemote 远程协助\n局域网地址：\(store.localLanEndpoint)\n设备 ID：\(formattedDeviceId)\n6 位验证码：\(codeToShare)"
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copiedToast = true
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.5))
            copiedToast = false
        }
    }
}
