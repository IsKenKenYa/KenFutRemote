// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 直连与常用设备管理。

import SwiftUI

struct DirectDevicesView: View {
    @Bindable var store: AppStore
    let onConnect: (DeviceItem) -> Void
    var onEditDevice: ((DeviceItem) -> Void)? = nil
    var onWakeOnLan: ((DeviceItem) -> Void)? = nil
    let onRemove: (DeviceItem) -> Void
    @Environment(\.openWindow) private var openWindow

    @State private var rdAddress = ""
    @State private var rdPassword = ""
    @State private var rdAlias = ""
    @State private var rdPlatform: DevicePlatform = .windows
    @State private var rdViewOnly = false
    @State private var rdValidationError: String?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: CcSpace.s5) {
                rustDeskDirectAddCard
                rustDeskPeerListCard
            }
            .frame(maxWidth: 680)
            .padding(.horizontal, CcSpace.s6)
            .padding(.vertical, CcSpace.s8)
            .frame(maxWidth: .infinity)
        }
    }

    // MARK: - RustDesk 直连与常用设备

    private var rustDeskDirectAddCard: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            Text("添加直连或常用设备")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)

            Text("支持输入局域网直连地址（如 192.168.1.20:21118 或 Tailscale IP）或 9 位设备编号。")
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
                    Text("直接连接 IP:端口 不支持保存别名；如需保存别名，请填写 9 位设备编号。")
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
                                let savedMac = store.wakeOnLanMac(for: device.id)
                                Text(savedMac.map { "\(device.platform.displayName) · \(device.id) · MAC \($0)" }
                                     ?? "\(device.platform.displayName) · \(device.id)")
                                    .font(CcType.captionMono)
                                    .foregroundStyle(CcPalette.textSecondary)
                            }

                            Spacer()

                            CcStatusPill(online: device.isOnline)

                            if !device.isOnline, let onWakeOnLan {
                                Button("远程唤醒 (WOL)") {
                                    onWakeOnLan(device)
                                }
                                .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                            }

                            if let onEditDevice {
                                Button("MAC") {
                                    onEditDevice(device)
                                }
                                .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                                .help("编辑别名与远程唤醒 MAC 地址")
                            }

                            Button("连接") {
                                onConnect(device)
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                            Button("移除") {
                                onRemove(device)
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

}
