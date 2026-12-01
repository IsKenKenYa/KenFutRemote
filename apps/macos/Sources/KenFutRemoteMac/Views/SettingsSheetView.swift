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

    init(store: AppStore, initialTab: SettingsTab = .general) {
        self.store = store
        _selectedTab = State(initialValue: initialTab)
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
            store.permissions.refreshAllNoPrompt()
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
                Button {
                    store.permissions.refreshAllNoPrompt()
                } label: {
                    Label("刷新状态", systemImage: "arrow.clockwise")
                }
                .controlSize(.small)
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
                VStack(alignment: .leading, spacing: 6) {
                    Text("常见权限未生效排查")
                        .font(.system(size: 12.5, weight: .semibold))
                    Text("1. 使用 ad-hoc 签名重编 .app 后签名哈希会变化：若系统设置里已勾选但此处仍显示「未开启」，请在系统设置中先点下方「-」移除旧条目，重新授权并完全重启应用（也可构建时设置 KFR_CODESIGN_IDENTITY 使用固定证书）。")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text("2. 从终端直接运行裸二进制会继承终端权限；请直接双击运行打包后的 KenFutRemote.app 以验证真实 TCC 状态。")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    private func permissionRow(_ kind: MacPermissionKind) -> some View {
        let state = store.permissions.states[kind] ?? .unknown
        let granted = state.isEffectivelyGranted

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
                        .fill(granted ? Color.green : Color.orange)
                        .frame(width: 7, height: 7)
                    Text(state.label)
                        .font(.caption.weight(.medium))
                        .foregroundStyle(granted ? Color.green : Color.secondary)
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
                    Text("目标帧率")
                    Spacer()
                    Picker("", selection: $store.settings.targetFps) {
                        ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                            Text("\(fps) FPS").tag(fps)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 220)
                }

                Divider().opacity(0.4)

                HStack {
                    Text("目标码率")
                    Spacer()
                    Slider(
                        value: Binding(
                            get: { Double(store.settings.bitrateKbps) / 1000.0 },
                            set: { store.settings.bitrateKbps = Int($0.rounded()) * 1000 }
                        ),
                        in: 4...80,
                        step: 2
                    )
                    .frame(width: 200)
                    Text("\(Int(store.settings.bitrateMbps)) Mbps")
                        .monospacedDigit()
                        .frame(width: 64, alignment: .trailing)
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
