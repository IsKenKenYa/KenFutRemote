// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 直连与常用设备管理视图（兼容 RustDesk ID / 直连 IP 登记与 :52888 永久配对）。

import SwiftUI

struct DirectDevicesView: View {
    @Bindable var store: AppStore
    @Environment(\.openWindow) private var openWindow

    @State private var aliasDraft = ""
    @State private var passcodeDraft = ""
    @State private var isPairing = false
    @State private var statusBanner: (isError: Bool, title: String, detail: String)?

    @State private var rdAddress = ""
    @State private var rdPassword = ""
    @State private var rdAlias = ""
    @State private var rdPlatform: DevicePlatform = .windows
    @State private var rdViewOnly = false
    @State private var rdValidationError: String?

    private var hasLegacyUnifiedCore: Bool {
        store.unifiedCore?.isOpen == true
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: CcSpace.s5) {
                if hasLegacyUnifiedCore {
                    addDirectHostCard
                    if let banner = statusBanner {
                        statusResultCard(banner)
                    }
                    savedDirectHostsCard
                    pairedControllersCard
                } else {
                    rustDeskDirectAddCard
                    rustDeskPeerListCard
                }
            }
            .frame(maxWidth: 680)
            .padding(.horizontal, CcSpace.s6)
            .padding(.vertical, CcSpace.s8)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            if hasLegacyUnifiedCore {
                store.reloadUnifiedStateFromRust()
            }
        }
    }

    // MARK: - RustDesk 直连与常用设备

    private var rustDeskDirectAddCard: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            Text("添加直连或常用设备")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)

            Text("支持输入局域网直连地址（如 192.168.1.20:21118 或 Tailscale IP）或 9 位 RustDesk 设备 ID。")
                .font(CcType.footnote)
                .foregroundStyle(CcPalette.textSecondary)

            VStack(alignment: .leading, spacing: CcSpace.s3) {
                HStack(spacing: CcSpace.s3) {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("设备地址或 ID")
                            .font(CcType.footnoteMedium)
                            .foregroundStyle(CcPalette.textPrimary)
                        TextField("192.168.1.20 或 9 位设备 ID", text: $rdAddress)
                            .textFieldStyle(.roundedBorder)
                            .onChange(of: rdAddress) { _, _ in rdValidationError = nil }
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        Text("设备别名（仅限设备 ID）")
                            .font(CcType.footnoteMedium)
                            .foregroundStyle(CcPalette.textPrimary)
                        TextField("例如：工作室主机", text: $rdAlias)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 180)
                            .disabled(rdAddress.contains(":"))
                    }
                }

                if rdAddress.contains(":") && !rdAlias.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Text("直接连接 IP:端口 不支持保存别名；如需保存别名，请填写 9 位 RustDesk 设备 ID。")
                        .font(CcType.caption)
                        .foregroundStyle(CcPalette.textSecondary)
                }

                if let rdValidationError {
                    Label(rdValidationError, systemImage: KfrIcon.warning.rawValue)
                        .font(CcType.caption)
                        .foregroundStyle(CcPalette.danger)
                }

                HStack(spacing: CcSpace.s3) {
                    SecureField("访问密码（可选）", text: $rdPassword)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 180)

                    Picker("系统", selection: $rdPlatform) {
                        ForEach(DevicePlatform.allCases, id: \.self) { platform in
                            Text(platform.displayName).tag(platform)
                        }
                    }
                    .frame(width: 150)

                    Toggle("仅观看", isOn: $rdViewOnly)
                        .toggleStyle(.checkbox)

                    Spacer()

                    Button("连接并添加") {
                        connectAndSaveRustDeskTarget()
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
                    .disabled(rdAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
        .padding(CcSpace.s5)
        .modifier(CcCardModifier(radius: CcRadius.panel))
    }

    private var rustDeskPeerListCard: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            HStack {
                Text("已登记设备（\(store.rustDeskDevices.count) 台）")
                    .font(CcType.title3)
                    .foregroundStyle(CcPalette.textPrimary)
                Spacer()
                KfrIconButton(icon: .refresh, label: "刷新设备列表") {
                    Task {
                        do { try await store.refreshRustDeskPeers() }
                        catch { store.alertMessage = error.localizedDescription }
                    }
                }
            }

            if store.rustDeskDevices.isEmpty {
                Text("暂无已登记的远端设备。在上方输入对方设备 ID 或直连 IP 完成连接后，将自动保存于此。")
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)
            } else {
                VStack(spacing: CcSpace.s2) {
                    ForEach(store.rustDeskDevices) { device in
                        HStack(spacing: CcSpace.s3) {
                            KfrBrandLogo(platform: device.platform, size: 16)
                                .foregroundStyle(CcPalette.textSecondary)

                            VStack(alignment: .leading, spacing: 2) {
                                Text(device.displayName)
                                    .font(CcType.bodySemibold)
                                    .foregroundStyle(CcPalette.textPrimary)
                                Text("\(device.platform.displayName) · \(device.id)")
                                    .font(CcType.captionMono)
                                    .foregroundStyle(CcPalette.textSecondary)
                            }

                            Spacer()

                            CcStatusPill(online: device.isOnline)

                            Button("连接") {
                                store.selectedDestination = .device(device.id)
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                            Button("移除") {
                                Task { await store.changeRustDeskPeer("remove_peer", id: device.id) }
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .danger))
                        }
                        .padding(.horizontal, CcSpace.s3)
                        .padding(.vertical, 10)
                        .background(CcPalette.bgSubtle, in: .rect(cornerRadius: CcRadius.row))
                    }
                }
            }
        }
        .padding(CcSpace.s5)
        .modifier(CcCardModifier(radius: CcRadius.panel))
    }

    private func connectAndSaveRustDeskTarget() {
        let target = rdAddress.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !target.isEmpty else {
            rdValidationError = "请输入设备 ID 或直连 IP 地址"
            return
        }
        let trimmedAlias = rdAlias.trimmingCharacters(in: .whitespacesAndNewlines)
        let supportsAlias = !target.contains(":")
        let session = store.openRustDeskSession(
            peerId: target,
            password: rdPassword,
            platform: rdPlatform,
            viewOnly: rdViewOnly
        )
        if supportsAlias && !trimmedAlias.isEmpty {
            Task { await store.changeRustDeskPeer("set_peer_alias", id: target, alias: trimmedAlias) }
            rdAlias = ""
        }
        rdPassword = ""
        openWindow(id: "stream-session", value: session.id)
    }

    // MARK: - Legacy :52888 Direct Pairing (used when libkfr_core.dylib is loaded)

    private var addDirectHostCard: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            Text("添加直连设备（单端口 :52888 永久配对）")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)

            Text("支持局域网 IP、Tailscale / WireGuard / EasyTier 组网 IP 或公网 IPv4 / IPv6。首次输入 6 位验证码完成 Ed25519 公钥配对后，以后点击「进入桌面」免码秒连。")
                .font(CcType.footnote)
                .foregroundStyle(CcPalette.textSecondary)

            TextField("设备备注名（可选，如 客厅 Windows 台式机）", text: $aliasDraft)
                .textFieldStyle(.roundedBorder)

            HStack(spacing: CcSpace.s2) {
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
                .buttonStyle(KfrActionButtonStyle(variant: .primary))
                .disabled(
                    isPairing
                        || store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .padding(CcSpace.s5)
        .modifier(CcCardModifier(radius: CcRadius.panel))
    }

    private var savedDirectHostsCard: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            HStack {
                Text("已保存的直连设备（\(store.savedHosts.count) 台）")
                    .font(CcType.title3)
                    .foregroundStyle(CcPalette.textPrimary)
                Spacer()
                if !store.savedHosts.isEmpty {
                    Button {
                        Task { await store.probeAllSavedHosts() }
                    } label: {
                        Label(store.isProbingPresence ? "检测中…" : "检测在线状态", systemImage: KfrIcon.refresh.rawValue)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                    .disabled(store.isProbingPresence)
                }
            }

            if store.savedHosts.isEmpty {
                Text("暂无已保存的直连设备。")
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)
            } else {
                VStack(spacing: CcSpace.s2) {
                    ForEach(store.savedHosts) { host in
                        let probe = store.hostReachabilityByEndpoint[host.endpoint]
                        let isOnline = probe?.online ?? false
                        HStack(spacing: CcSpace.s3) {
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: CcSpace.s2) {
                                    Text(host.display_name.isEmpty ? host.endpoint : host.display_name)
                                        .font(CcType.bodySemibold)
                                        .foregroundStyle(isOnline ? CcPalette.textPrimary : CcPalette.textSecondary)
                                    CcStatusPill(online: isOnline, rttMs: probe?.rtt_ms.map(Int.init))
                                    if host.paired {
                                        KfrTagBadge(text: "已配对 · 免码")
                                    }
                                }
                                Text("\(host.platform) · \(host.endpoint)")
                                    .font(CcType.captionMono)
                                    .foregroundStyle(CcPalette.textSecondary)
                            }

                            Spacer()

                            Button("进入桌面") {
                                Task { await connectSavedHost(host) }
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .primary))
                            .disabled(!isOnline)

                            Button("移除", role: .destructive) {
                                store.removeSavedHost(host.endpoint)
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .danger))
                        }
                        .padding(.horizontal, CcSpace.s3)
                        .padding(.vertical, 10)
                        .background(CcPalette.bgSubtle, in: .rect(cornerRadius: CcRadius.row))
                    }
                }
            }
        }
        .padding(CcSpace.s5)
        .modifier(CcCardModifier(radius: CcRadius.panel))
    }

    private var pairedControllersCard: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            Text("已授权免码控制本机的设备（\(store.pairedClients.count) 台）")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)

            if store.pairedClients.isEmpty {
                Text("暂无已配对的控制端。")
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)
            } else {
                VStack(spacing: CcSpace.s2) {
                    ForEach(store.pairedClients) { client in
                        HStack(spacing: CcSpace.s3) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(client.display_name)
                                    .font(CcType.bodySemibold)
                                Text("\(client.platform) · ID \(client.client_device_id) · Key \(client.ed25519_pub_hex.prefix(16))…")
                                    .font(CcType.captionMono)
                                    .foregroundStyle(CcPalette.textSecondary)
                            }
                            Spacer()
                            Button("撤销授权", role: .destructive) {
                                store.revokePairedClient(ed25519PubHex: client.ed25519_pub_hex)
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .danger))
                        }
                        .padding(.horizontal, CcSpace.s3)
                        .padding(.vertical, 10)
                        .background(CcPalette.bgSubtle, in: .rect(cornerRadius: CcRadius.row))
                    }
                }
            }
        }
        .padding(CcSpace.s5)
        .modifier(CcCardModifier(radius: CcRadius.panel))
    }

    private func statusResultCard(_ banner: (isError: Bool, title: String, detail: String)) -> some View {
        HStack(alignment: .top, spacing: CcSpace.s2) {
            Image(systemName: banner.isError ? KfrIcon.warning.rawValue : KfrIcon.checkCircle.rawValue)
                .foregroundStyle(banner.isError ? CcPalette.warning : CcPalette.success)
            VStack(alignment: .leading, spacing: 3) {
                Text(banner.title)
                    .font(CcType.bodySemibold)
                Text(banner.detail)
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)
                    .textSelection(.enabled)
            }
            Spacer()
        }
        .padding(CcSpace.s4)
        .background(
            (banner.isError ? CcPalette.warningBg : CcPalette.successBg),
            in: .rect(cornerRadius: CcRadius.card)
        )
    }

    private func runPairAndSave() async {
        let ep = store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines)
        let code = passcodeDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !ep.isEmpty else {
            statusBanner = (true, "请输入对方主机 IP 地址", "支持局域网 IP 或组网/公网 IP。")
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
