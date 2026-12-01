// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Floating native macOS Preferences sheet with segmented icon tabs (General / Permissions / Stream / Network).

import SwiftUI

enum SettingsTab: String, CaseIterable, Identifiable {
    case general = "常规"
    case permissions = "权限与安全"
    case stream = "串流"
    case network = "网络"

    var id: String { rawValue }

    var symbolName: String {
        switch self {
        case .general: "gearshape"
        case .permissions: "lock.shield"
        case .stream: "display"
        case .network: "globe"
        }
    }
}

struct SettingsSheetView: View {
    @Bindable var store: AppStore
    @Environment(\.dismiss) private var dismiss
    @State private var selectedTab: SettingsTab = .general

    @State private var launchAtLogin = false
    @State private var keepMacAwake = true
    @State private var closeWindowBehavior = "隐藏到菜单栏"

    init(store: AppStore) {
        self.store = store
        _selectedTab = State(initialValue: store.settingsInitialTab)
    }

    var body: some View {
        VStack(spacing: 0) {
            // Header bar with title & close button
            ZStack {
                Text("设置")
                    .font(.system(size: 14, weight: .semibold))
                HStack {
                    Spacer()
                    Button {
                        dismiss()
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 17))
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 18)
            .padding(.top, 14)
            .padding(.bottom, 10)

            // Centered icon tab bar (matching clean macOS native preferences panel)
            HStack(spacing: 8) {
                ForEach(SettingsTab.allCases) { tab in
                    Button {
                        selectedTab = tab
                    } label: {
                        VStack(spacing: 4) {
                            ZStack(alignment: .topTrailing) {
                                Image(systemName: tab.symbolName)
                                    .font(.system(size: 18, weight: .regular))
                                if tab == .permissions && store.permissions.missingHostPermissionsCount > 0 {
                                    Circle()
                                        .fill(Color.orange)
                                        .frame(width: 7, height: 7)
                                        .offset(x: 4, y: -2)
                                }
                            }
                            Text(tab.rawValue)
                                .font(.system(size: 11.5, weight: selectedTab == tab ? .semibold : .regular))
                        }
                        .foregroundStyle(selectedTab == tab ? Color.accentColor : Color.secondary)
                        .frame(width: 74, height: 52)
                        .background(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .fill(selectedTab == tab ? Color(nsColor: .controlBackgroundColor) : Color.clear)
                                .shadow(color: selectedTab == tab ? .black.opacity(0.06) : .clear, radius: 4, y: 1)
                        )
                        .contentShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.bottom, 14)

            Divider().opacity(0.4)

            ScrollView {
                VStack(spacing: 14) {
                    switch selectedTab {
                    case .general:
                        generalTab
                    case .permissions:
                        permissionsTab
                    case .stream:
                        streamTab
                    case .network:
                        networkTab
                    }
                }
                .padding(20)
            }
        }
        .frame(width: 600, height: 480)
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear {
            selectedTab = store.settingsInitialTab
            store.permissions.refreshAllNoPrompt()
        }
        .onChange(of: store.settingsInitialTab) { _, nextTab in
            selectedTab = nextTab
        }
    }

    // MARK: - Tab 1: General

    private var generalTab: some View {
        @Bindable var permissions = store.permissions
        return VStack(spacing: 14) {
            settingsCard {
                // Hard-interlocked host control switch
                VStack(alignment: .leading, spacing: 8) {
                    Toggle(isOn: $permissions.allowHostControl) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("允许本设备被控")
                                .font(.system(size: 13.5, weight: .medium))
                            Text("开启后，本机可通过 kfr-daemon 接受同账号或授权好友的远程控制。")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .toggleStyle(.switch)
                    .disabled(!store.permissions.isScreenCaptureGranted)

                    if !store.permissions.isScreenCaptureGranted {
                        HStack(spacing: 8) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(.orange)
                            Text("由于未开启「录屏与系统录音」权限，允许本设备被控将保持关闭状态。")
                                .font(.caption)
                                .foregroundStyle(.orange)
                            Spacer()
                            Button("去授权") {
                                selectedTab = .permissions
                            }
                            .controlSize(.small)
                            .buttonStyle(.borderedProminent)
                        }
                        .padding(10)
                        .background(Color.orange.opacity(0.10), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    }
                }
            }

            settingsCard {
                VStack(spacing: 14) {
                    Toggle("开机自启动（M2 SMAppService）", isOn: $launchAtLogin)
                        .toggleStyle(.switch)
                        .disabled(true)

                    Divider().opacity(0.4)

                    Toggle(isOn: $keepMacAwake) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("让这台 Mac 保持唤醒状态")
                                .font(.system(size: 13.5))
                            Text("防止电脑进入睡眠状态，导致无法远程访问。")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .toggleStyle(.switch)

                    Divider().opacity(0.4)

                    HStack {
                        Text("关闭窗口时")
                            .font(.system(size: 13.5))
                        Spacer()
                        Picker("", selection: $closeWindowBehavior) {
                            Text("隐藏到菜单栏").tag("隐藏到菜单栏")
                            Text("直接退出应用").tag("直接退出应用")
                        }
                        .labelsHidden()
                        .frame(width: 140)
                    }
                }
            }
        }
    }

    // MARK: - Tab 2: Permissions & Security

    private var permissionsTab: some View {
        VStack(spacing: 14) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("macOS 系统隐私权限检查")
                        .font(.system(size: 13.5, weight: .semibold))
                    Text("采用无弹窗实时预检；在系统设置勾选授权后切回本窗口将自动刷新状态（录屏权限通常需重启应用生效）。")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                HStack(spacing: 8) {
                    Button {
                        store.permissions.refreshAllNoPrompt()
                    } label: {
                        Label("刷新状态", systemImage: "arrow.clockwise")
                    }
                    .controlSize(.small)

                    if store.permissions.isAppBundle {
                        Button {
                            store.permissions.relaunchApp()
                        } label: {
                            Label("重启应用", systemImage: "power.circle")
                        }
                        .controlSize(.small)
                    }
                }
            }
            .padding(.horizontal, 4)

            settingsCard {
                VStack(spacing: 14) {
                    ForEach(Array(MacPermissionKind.allCases.enumerated()), id: \.element.id) { index, kind in
                        if index > 0 {
                            Divider().opacity(0.4)
                        }
                        permissionRow(kind)
                    }
                }
            }

            settingsCard {
                let diag = store.permissions.diagnostics
                VStack(alignment: .leading, spacing: 6) {
                    Text("当前进程与签名诊断")
                        .font(.system(size: 12.5, weight: .semibold))
                    HStack(spacing: 6) {
                        Circle()
                            .fill(diag.isAdHocSigned || !diag.isAppBundle ? Color.orange : Color.green)
                            .frame(width: 7, height: 7)
                        Text("签名：\(diag.signingSummary)")
                            .font(.caption)
                            .foregroundStyle(diag.isAdHocSigned ? .orange : .secondary)
                    }
                    Text("运行形态：\(diag.isAppBundle ? ".app 应用包" : "裸二进制（可能继承终端权限）") · PID \(diag.processId)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text("提示：从旧版 ad-hoc 切换到固定证书后，若系统设置里「录屏与系统录音」仍勾选但此处显示未开启，请先在系统设置中选中旧 KenFutRemote 点「-」移除，再重新勾选并完全退出重开。")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    private func permissionRow(_ kind: MacPermissionKind) -> some View {
        let state = store.permissions.states[kind] ?? .unknown
        let granted = state.isEffectivelyGranted
        let statusColor: Color = switch state {
        case .granted: Color.green
        case .grantedViaAccessibility: Color.cyan
        case .denied: Color.orange
        case .unknown: Color.secondary
        }

        return HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(kind.title)
                        .font(.system(size: 13.5, weight: .medium))
                    if kind.isRequiredForHostControl {
                        Text("必需")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(.orange)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1.5)
                            .background(Color.orange.opacity(0.14), in: Capsule())
                    }
                }
                Text(kind.subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Spacer()

            HStack(spacing: 8) {
                HStack(spacing: 5) {
                    Circle()
                        .fill(statusColor)
                        .frame(width: 7, height: 7)
                    Text(state.label)
                        .font(.caption.weight(.medium))
                        .foregroundStyle(granted ? statusColor : Color.secondary)
                }

                if !granted {
                    Button("申请 / 前往设置") {
                        store.permissions.requestOrOpenSettings(for: kind)
                    }
                    .controlSize(.small)
                    .buttonStyle(.borderedProminent)
                } else {
                    Button("打开设置") {
                        store.permissions.openSystemSettings(for: kind)
                    }
                    .controlSize(.small)
                    .buttonStyle(.bordered)
                }
            }
        }
    }

    // MARK: - Tab 3: Stream

    private var streamTab: some View {
        settingsCard {
            VStack(spacing: 16) {
                HStack {
                    Text("视频编码格式")
                    Spacer()
                    Picker("", selection: $store.settings.codec) {
                        ForEach(VideoCodec.allCases) { codec in
                            Text(codec.displayName).tag(codec)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 220)
                }

                Divider().opacity(0.4)

                HStack {
                    Text("采集分辨率档位")
                    Spacer()
                    Picker("", selection: $store.settings.captureResolution) {
                        ForEach(CaptureResolutionPreset.allCases) { preset in
                            Text(preset.displayName).tag(preset)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 260)
                }

                Divider().opacity(0.4)

                HStack {
                    Text("目标帧率")
                    Spacer()
                    Picker("", selection: $store.settings.targetFps) {
                        ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                            Text("\(fps) FPS").tag(fps)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 260)
                }

                Divider().opacity(0.4)

                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("目标码率（最高 500 Mbps）")
                        Spacer()
                        Slider(
                            value: Binding(
                                get: { Double(store.settings.bitrateKbps) / 1000.0 },
                                set: { store.settings.bitrateKbps = Int($0.rounded()) * 1000 }
                            ),
                            in: Double(StreamSettings.minBitrateMbps)...Double(StreamSettings.maxBitrateMbps),
                            step: 4
                        )
                        .frame(width: 200)
                        Text("\(Int(store.settings.bitrateMbps)) Mbps")
                            .monospacedDigit()
                            .frame(width: 72, alignment: .trailing)
                    }

                    HStack(spacing: 6) {
                        Spacer()
                        ForEach(StreamSettings.bitratePresetsMbps, id: \.self) { mbps in
                            Button("\(mbps)M") {
                                store.settings.bitrateKbps = mbps * 1000
                            }
                            .controlSize(.mini)
                            .buttonStyle(.bordered)
                        }
                    }
                }

                HStack {
                    Spacer()
                    Button("保存串流参数") {
                        Task { await store.saveSettings(store.settings) }
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
        }
    }

    // MARK: - Tab 4: Network / kfr-server

    private var networkTab: some View {
        settingsCard {
            VStack(alignment: .leading, spacing: 14) {
                VStack(alignment: .leading, spacing: 5) {
                    Text("kfr-server 信令与中转地址")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    TextField("http://127.0.0.1:4432", text: $store.settings.serverUrl)
                        .textFieldStyle(.roundedBorder)
                }

                VStack(alignment: .leading, spacing: 5) {
                    Text("用户 ID（用于拉取自有设备与好友共享设备）")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    TextField("例如 user-alice", text: $store.serverUserId)
                        .textFieldStyle(.roundedBorder)
                }

                VStack(alignment: .leading, spacing: 5) {
                    Text("Operator Admin Token（可选）")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    SecureField("Bearer Token", text: $store.serverAdminToken)
                        .textFieldStyle(.roundedBorder)
                }

                HStack {
                    Button("保存并同步设备") {
                        Task {
                            await store.saveSettings(store.settings)
                            await store.syncFromServer()
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(store.isSyncing)

                    Spacer()

                    Text(store.serverSyncStatus)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    private func settingsCard<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        content()
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(16)
            .background(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(Color(nsColor: .controlBackgroundColor))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
            )
    }
}
