// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Direct Devices page (LAN / Tailscale / WireGuard / EasyTier / Public IPv4 & IPv6):
// Pair ONCE with a 6-digit code -> host records our Ed25519 key -> zero-code unattended reconnect forever.
// Mirrors Windows `DirectDevicesView.cs` 1:1.

import Foundation
import SwiftUI

struct DirectDevicesView: View {
    @Bindable var store: AppStore
    @Environment(\.openWindow) private var openWindow

    @State private var aliasDraft = ""
    @State private var passcodeDraft = ""
    @State private var isPairing = false
    @State private var statusBanner: (isError: Bool, title: String, detail: String)?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                addDirectHostCard

                if let banner = statusBanner {
                    statusResultCard(banner)
                }

                savedDirectHostsCard
                pairedControllersCard
            }
            .padding(28)
            .frame(maxWidth: 780)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            store.reloadUnifiedStateFromRust()
        }
    }

    // MARK: - Card 1: 添加直连设备（首次 6 位码永久配对）

    private var addDirectHostCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("添加直连设备（单端口 :52888 永久配对）")
                .font(.system(size: 15, weight: .semibold))

            Text("支持局域网 IP、Tailscale / WireGuard / EasyTier 组网 IP 或公网 IPv4 / IPv6。首次输入 6 位验证码完成 Ed25519 公钥配对后，以后点击「进入远控」免码秒连（即使对方关闭临时协助）。")
                .font(.caption)
                .foregroundStyle(.secondary)

            TextField("设备备注名（可选，如 客厅 Windows 台式机）", text: $aliasDraft)
                .textFieldStyle(.roundedBorder)

            HStack(spacing: 10) {
                TextField(
                    "粘贴口令包或输入主机 IP（如 192.168.5.10）",
                    text: Binding(
                        get: { store.lastLanTargetAddress },
                        set: { newValue in
                            let parsed = ConnectionPasscodePack.parseSmartPaste(newValue)
                            if parsed.hasBoth, let ep = parsed.endpoint, let code = parsed.passcode {
                                store.lastLanTargetAddress = ep
                                passcodeDraft = code
                            } else {
                                store.lastLanTargetAddress = newValue
                            }
                        }
                    )
                )
                .textFieldStyle(.roundedBorder)
                .onSubmit {
                    if !isPairing && !store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        Task { await runPairAndSave() }
                    }
                }

                TextField("6 位验证码", text: $passcodeDraft)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 128)
                    .onChange(of: passcodeDraft) { _, newValue in
                        let parsed = ConnectionPasscodePack.parseSmartPaste(newValue)
                        if parsed.hasBoth, let ep = parsed.endpoint, let code = parsed.passcode {
                            store.lastLanTargetAddress = ep
                            passcodeDraft = code
                        }
                    }
                    .onSubmit {
                        if !isPairing && !store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            Task { await runPairAndSave() }
                        }
                    }

                Button {
                    Task { await runPairAndSave() }
                } label: {
                    if isPairing {
                        ProgressView().controlSize(.small)
                    } else {
                        Text("配对并添加")
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(
                    isPairing
                        || store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .padding(20)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
    }

    // MARK: - Card 2: 已保存的直连设备

    private var savedDirectHostsCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("已保存的直连设备（\(store.savedHosts.count) 台）")
                    .font(.system(size: 14.5, weight: .semibold))
                Spacer()
                if !store.savedHosts.isEmpty {
                    Button {
                        Task { await store.probeAllSavedHosts() }
                    } label: {
                        Label(store.isProbingPresence ? "检测中…" : "检测在线状态", systemImage: "arrow.clockwise")
                            .font(.caption)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(store.isProbingPresence)
                }
            }

            if store.savedHosts.isEmpty {
                Text("暂无已保存的直连设备。在上方输入对方主机 IP 与 6 位验证码完成一次配对后，该设备会出现在这里与左侧「我的设备」中。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                VStack(spacing: 8) {
                    ForEach(store.savedHosts) { host in
                        let probe = store.hostReachabilityByEndpoint[host.endpoint]
                        let isOnline = probe?.online ?? false
                        HStack(spacing: 12) {
                            Circle()
                                .fill(isOnline ? Color.green : Color.secondary.opacity(0.4))
                                .frame(width: 8, height: 8)

                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 8) {
                                    Text(host.display_name.isEmpty ? host.endpoint : host.display_name)
                                        .font(.system(size: 14, weight: .semibold))
                                        .foregroundStyle(isOnline ? .primary : .secondary)
                                    if isOnline, let rtt = probe?.rtt_ms {
                                        Text("在线 · \(rtt) ms")
                                            .font(.system(size: 10.5, weight: .semibold).monospacedDigit())
                                            .foregroundStyle(.green)
                                            .padding(.horizontal, 7)
                                            .padding(.vertical, 2)
                                            .background(Color.green.opacity(0.14), in: Capsule())
                                    } else {
                                        Text("离线")
                                            .font(.system(size: 10.5, weight: .medium))
                                            .foregroundStyle(.secondary)
                                            .padding(.horizontal, 7)
                                            .padding(.vertical, 2)
                                            .background(Color.secondary.opacity(0.14), in: Capsule())
                                    }
                                    if host.paired {
                                        Text("已配对 · 免码")
                                            .font(.system(size: 10.5, weight: .semibold))
                                            .foregroundStyle(.blue)
                                            .padding(.horizontal, 7)
                                            .padding(.vertical, 2)
                                            .background(Color.blue.opacity(0.12), in: Capsule())
                                    }
                                }
                                Text("\(host.platform) · \(host.endpoint)")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }

                            Spacer()

                            Button("进入远控") {
                                Task { await connectSavedHost(host) }
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(!isOnline)

                            Button("移除", role: .destructive) {
                                store.removeSavedHost(host.endpoint)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                        .background(Color(nsColor: .windowBackgroundColor).opacity(0.7), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .stroke(Color.primary.opacity(0.06), lineWidth: 0.8)
                        )
                    }
                }
            }
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
    }

    // MARK: - Card 3: 已授权免码控制本机的设备

    private var pairedControllersCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("已授权免码控制本机的设备（\(store.pairedClients.count) 台）")
                .font(.system(size: 14.5, weight: .semibold))

            if store.pairedClients.isEmpty {
                Text("暂无已配对的控制端。当您的 Windows 电脑或其他自有设备完成一次配对后，将显示于此并可随时一键撤销授权。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                VStack(spacing: 8) {
                    ForEach(store.pairedClients) { client in
                        HStack(spacing: 12) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(client.display_name)
                                    .font(.system(size: 13.5, weight: .semibold))
                                Text("\(client.platform) · ID \(client.client_device_id) · Key \(client.ed25519_pub_hex.prefix(16))…")
                                    .font(.caption2.monospaced())
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Button("撤销授权", role: .destructive) {
                                store.revokePairedClient(ed25519PubHex: client.ed25519_pub_hex)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                        .background(Color(nsColor: .windowBackgroundColor).opacity(0.7), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .stroke(Color.primary.opacity(0.06), lineWidth: 0.8)
                        )
                    }
                }
            }
        }
        .padding(20)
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

    // MARK: - Actions

    private func runPairAndSave() async {
        let ep = store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines)
        let code = passcodeDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !ep.isEmpty else {
            statusBanner = (true, "请输入对方主机 IP 地址", "支持局域网 IP（如 192.168.5.10）或组网/公网 IP。")
            return
        }
        guard code.count == 6 && code.allSatisfy(\.isNumber) else {
            statusBanner = (true, "验证码格式无效", "请输入对方屏幕上显示的 6 位纯数字验证码。")
            return
        }

        isPairing = true
        defer { isPairing = false }

        let outcome = await store.pairAndSaveDirectHost(
            endpoint: ep,
            passcode: code,
            customAlias: aliasDraft
        )
        if outcome.ok {
            passcodeDraft = ""
            aliasDraft = ""
            statusBanner = (
                false,
                outcome.message,
                "地址：\(outcome.result.media_endpoint) · 平台：\(outcome.result.host_platform) · SPKI：\(outcome.result.spki_sha256_hex.prefix(16))…"
            )
            if let dev = store.ownedDevices.first(where: { $0.observedAddress == outcome.result.endpoint }) {
                store.selectedDestination = .device(dev.id)
                if let session = await store.connect(device: dev, viewOnly: false) {
                    openWindow(id: "stream-session", value: session.id)
                }
            }
        } else {
            statusBanner = (true, "配对失败", outcome.message)
        }
    }

    private func connectSavedHost(_ host: SavedDirectHostDTO) async {
        guard let dev = store.ownedDevices.first(where: { $0.id == host.id || $0.observedAddress == host.endpoint }) else {
            return
        }
        store.selectedDestination = .device(dev.id)
        if let session = await store.connect(device: dev, viewOnly: false) {
            openWindow(id: "stream-session", value: session.id)
        }
    }
}
