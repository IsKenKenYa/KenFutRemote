// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Floating native macOS Preferences sheet with segmented icon tabs (General / Permissions / Stream / Network).

import SwiftUI

enum SettingsTab: String, CaseIterable, Identifiable {
    case general = "常规"
    case permissions = "权限与安全"
    case stream = "串流"
    case network = "网络"
    case diagnostics = "诊断与日志"

    var id: String { rawValue }

    var symbolName: String {
        switch self {
        case .general: "gearshape"
        case .permissions: "lock.shield"
        case .stream: "display"
        case .network: "globe"
        case .diagnostics: "waveform.path.ecg"
        }
    }
}

struct SettingsSheetView: View {
    @Bindable var store: AppStore
    @Environment(\.dismiss) private var dismiss
    @State private var selectedTab: SettingsTab = .general

    @State private var launchAtLogin = false
    @State private var authUsername = ""
    @State private var authPassword = ""
    @State private var authTotpCode = ""
    @State private var authInviteCode = ""
    @State private var authBusy = false
    @State private var totpSetupSecret = ""
    @State private var totpSetupUri = ""
    @State private var totpManageCode = ""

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
                        Image(systemName: "xmark")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(.secondary)
                            .frame(width: 26, height: 26)
                            .background(.quaternary, in: Circle())
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .focusEffectDisabled()
                    .accessibilityLabel("关闭设置")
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
                            RoundedRectangle(cornerRadius: CcRadius.inner)
                                .fill(selectedTab == tab ? Color(nsColor: .controlBackgroundColor) : Color.clear)
                                .shadow(color: selectedTab == tab ? .black.opacity(0.06) : .clear, radius: 4, y: 1)
                        )
                        .contentShape(RoundedRectangle(cornerRadius: CcRadius.inner))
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
                    case .diagnostics:
                        diagnosticsTab
                    }
                }
                .padding(20)
            }
        }
        .frame(width: 640, height: 520)
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear {
            selectedTab = store.settingsInitialTab
            store.permissions.refreshAllNoPrompt()
            store.refreshHostPermissions()
            store.diagnostics.refreshHardwareProfile(rustCore: store.rustCore)
        }
        .onChange(of: store.settingsInitialTab) { _, nextTab in
            selectedTab = nextTab
        }
    }

    // MARK: - Tab 1: General

    private var generalTab: some View {
        return VStack(spacing: 14) {
            settingsCard {
                VStack(alignment: .leading, spacing: 10) {
                    Toggle(
                        isOn: Binding(
                            get: { store.allowUnattendedPaired },
                            set: { store.setUnattendedPairedEnabled($0) }
                        )
                    ) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("允许已配对设备免验证码直连（无人值守）")
                                .font(.system(size: 13.5, weight: .medium))
                            Text("已通过 6 位码交换 Ed25519 公钥的自有设备（当前 \(store.pairedClients.count) 台）可在单端口 :52888 零弹窗秒连。")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .toggleStyle(.switch)
                    .disabled(!store.permissions.isScreenCaptureGranted)

                    Divider().opacity(0.4)

                    Toggle(
                        isOn: Binding(
                            get: { store.allowRemoteAssist },
                            set: { store.setRemoteAssistEnabled($0) }
                        )
                    ) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("允许新设备通过 6 位验证码接入（临时协助 / 首次配对）")
                                .font(.system(size: 13.5, weight: .medium))
                            Text("状态统一保存至 \(store.storeInfo?.state_path ?? "~/Library/Application Support/KenFutRemote/kfr-state.json")。")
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
                    HStack {
                        Text("开机自启动")
                            .font(.system(size: 13.5))
                        Spacer()
                        Toggle("开机自启动", isOn: $launchAtLogin)
                            .labelsHidden()
                            .toggleStyle(.switch)
                            .disabled(true)
                    }

                    Divider().opacity(0.4)

                    Toggle(
                        isOn: Binding(
                            get: { store.keepMacAwake },
                            set: { val in
                                store.keepMacAwake = val
                            }
                        )
                    ) {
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

                    Toggle(
                        isOn: Binding(
                            get: { store.privacyScreen.isActive },
                            set: { enabled in
                                if enabled {
                                    store.privacyScreen.activate(muteLocalSpeaker: true)
                                } else {
                                    store.privacyScreen.deactivate()
                                }
                            }
                        )
                    ) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("本地隐私屏遮罩与静音测试（Ctrl+Option+Shift+P 立即退出）")
                                .font(.system(size: 13.5))
                            Text("被控时黑屏遮罩物理显示器并静音本机扬声器，断连/休眠/锁屏/快捷键自动恢复。")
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
                        Picker(
                            "",
                            selection: Binding(
                                get: { store.closeWindowBehavior },
                                set: { val in
                                    store.closeWindowBehavior = val
                                }
                            )
                        ) {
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
                VStack(alignment: .leading, spacing: 12) {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("被控端权限（本机被远控时对方能做什么）")
                                .font(.system(size: 13.5, weight: .semibold))
                            Text("开关通过 kfr_core_host_set_permissions 实时写入 Rust 宿主；关闭某项后对方正在使用的该能力会立刻被切断。")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button {
                            store.refreshHostPermissions()
                        } label: {
                            Label("读取生效值", systemImage: "arrow.clockwise")
                        }
                        .controlSize(.small)
                    }

                    ForEach(HostPermission.toggleable) { permission in
                        Toggle(
                            isOn: Binding(
                                get: { (store.hostPermissions & permission.rawValue) != 0 },
                                set: { enabled in
                                    store.setHostPermission(permission, enabled: enabled)
                                }
                            )
                        ) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(permission.title)
                                    .font(.system(size: 13.5, weight: .medium))
                                Text(permission.consequence)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .toggleStyle(.switch)
                    }

                    Divider().opacity(0.4)

                    Text(store.hostPermissionStatusText)
                        .font(.caption)
                        .foregroundStyle(.secondary)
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
                            Text("\(fps) FPS").monospacedDigit().tag(fps)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 260)
                }

                Divider().opacity(0.4)

                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("目标码率（最高 500 Mbps）").monospacedDigit()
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
                            .monospacedDigit()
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

                Divider().opacity(0.4)
                StreamKeyboardControls(settings: $store.streamKeyboardSettings)
            }
        }
    }

    // MARK: - Tab 4: Network / kfr-server (Milestone C Keychain Auth + Legacy Sync)

    private var networkTab: some View {
        VStack(spacing: 14) {
            settingsCard {
                VStack(alignment: .leading, spacing: 12) {
                    HStack {
                        Text("账号登录与自助注册（macOS Keychain 零明文加密）")
                            .font(.system(size: 13.5, weight: .semibold))
                        Spacer()
                        Text(store.signedInUser != nil ? "已登录" : "离线模式")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(store.signedInUser != nil ? .green : .secondary)
                    }

                    Text("非本机地址强制要求 https://；令牌由 macOS Keychain 硬件加密保存，退出时自动远端吊销。")
                        .font(.caption)
                        .foregroundStyle(.secondary)

                    TextField("kfr-server 地址（本机可用 http://127.0.0.1:4432，公网需 https://）", text: $store.settings.serverUrl)
                        .textFieldStyle(.roundedBorder)

                    Toggle(
                        isOn: Binding(
                            get: { store.forceRelay },
                            set: { store.setForceRelay($0) }
                        )
                    ) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("强制走中转调试（Force Relay）")
                                .font(.system(size: 12.5, weight: .medium))
                            Text("跳过局域网 2.5s 直连探测，直接向 kfr-server 申请 RelayTicket 并启用内层 E2EE 中转。")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .toggleStyle(.switch)

                    if let user = store.signedInUser {
                        HStack(spacing: 10) {
                            Image(systemName: "person.crop.circle.badge.checkmark")
                                .foregroundStyle(.green)
                            Text("\(user.username) · Tenant: \(user.tenant_id) · Role: \(user.role)")
                                .font(.caption.monospaced())
                            Spacer()
                            Button("同步我的设备") {
                                Task {
                                    authBusy = true
                                    defer { authBusy = false }
                                    do {
                                        let list = try await store.accountAuth.listMyDevices()
                                        store.accountAuthStatus = "已同步 \(list.count) 台账号设备"
                                        for d in list { store.upsertInMemoryDevice(d) }
                                        store.ownedDevices.sort { lhs, rhs in
                                            let lf = lhs.displayName.hasPrefix("★ ")
                                            let rf = rhs.displayName.hasPrefix("★ ")
                                            if lf != rf { return lf }
                                            return lhs.displayName.localizedStandardCompare(rhs.displayName) == .orderedAscending
                                        }
                                    } catch {
                                        store.accountAuthStatus = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(authBusy)

                            Button("退出登录", role: .destructive) {
                                Task {
                                    authBusy = true
                                    store.stopSignalRelayPoller()
                                    defer { authBusy = false }
                                    do {
                                        try await store.accountAuth.logout()
                                        store.signedInUser = nil
                                        store.accountAuthStatus = "已退出并吊销刷新令牌"
                                    } catch {
                                        store.signedInUser = await store.accountAuth.loadStoredSession()?.user
                                        store.accountAuthStatus = error.localizedDescription
                                    }
                                    totpSetupSecret = ""
                                    totpSetupUri = ""
                                    totpManageCode = ""
                                }
                            }
                            .controlSize(.small)
                            .disabled(authBusy)
                        }

                        Divider().opacity(0.4)

                        VStack(alignment: .leading, spacing: 8) {
                            Text("两步验证（2FA / TOTP）")
                                .font(.system(size: 12.5, weight: .semibold))
                            HStack(spacing: 8) {
                                Button("生成 2FA 密钥") {
                                    Task {
                                        authBusy = true
                                        defer { authBusy = false }
                                        do {
                                            let setup = try await store.accountAuth.setupTotp()
                                            totpSetupSecret = setup.secret_base32
                                            totpSetupUri = setup.otpauth_uri
                                            store.accountAuthStatus = "已生成 2FA 密钥，请添加到验证器后输入 6 位码启用"
                                        } catch {
                                            store.accountAuthStatus = error.localizedDescription
                                        }
                                    }
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                                .disabled(authBusy)

                                TextField("6 位动态码", text: $totpManageCode)
                                    .textFieldStyle(.roundedBorder)
                                    .frame(width: 110)

                                Button("启用 2FA") {
                                    Task {
                                        authBusy = true
                                        defer { authBusy = false }
                                        do {
                                            try await store.accountAuth.enableTotp(code: totpManageCode)
                                            totpManageCode = ""
                                            totpSetupSecret = ""
                                            totpSetupUri = ""
                                            store.accountAuthStatus = "已启用 2FA 两步验证"
                                        } catch {
                                            store.accountAuthStatus = error.localizedDescription
                                        }
                                    }
                                }
                                .buttonStyle(.borderedProminent)
                                .controlSize(.small)
                                .disabled(authBusy || totpManageCode.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

                                Button("关闭 2FA", role: .destructive) {
                                    Task {
                                        authBusy = true
                                        defer { authBusy = false }
                                        do {
                                            try await store.accountAuth.disableTotp(code: totpManageCode)
                                            totpManageCode = ""
                                            store.accountAuthStatus = "已关闭 2FA 两步验证"
                                        } catch {
                                            store.accountAuthStatus = error.localizedDescription
                                        }
                                    }
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                                .disabled(authBusy || totpManageCode.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                            }
                            if !totpSetupSecret.isEmpty {
                                HStack(spacing: 8) {
                                    Text("密钥：\(totpSetupSecret)")
                                        .font(.caption.monospaced())
                                        .textSelection(.enabled)
                                    Button("复制 URI") {
                                        NSPasteboard.general.clearContents()
                                        NSPasteboard.general.setString(totpSetupUri, forType: .string)
                                    }
                                    .controlSize(.mini)
                                }
                            }
                        }
                    } else {
                        HStack(spacing: 8) {
                            TextField("用户名", text: $authUsername)
                                .textFieldStyle(.roundedBorder)
                            SecureField("密码", text: $authPassword)
                                .textFieldStyle(.roundedBorder)
                            TextField("2FA 动态码（可选）", text: $authTotpCode)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 156)
                            TextField("邀请码（注册可选）", text: $authInviteCode)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 130)
                        }

                        HStack(spacing: 8) {
                            Button("登录") {
                                Task {
                                    authBusy = true
                                    defer { authBusy = false }
                                    do {
                                        let pair = try await store.accountAuth.login(
                                            serverUrl: store.settings.serverUrl,
                                            username: authUsername,
                                            password: authPassword,
                                            totpCode: authTotpCode
                                        )
                                        store.signedInUser = pair.user
                                        store.startSignalRelayPollerIfSignedIn()
                                        authPassword = ""
                                        authTotpCode = ""
                                        store.accountAuthStatus = "登录成功：\(pair.user.username)（Refresh Token 已写入 Keychain）"
                                    } catch {
                                        store.accountAuthStatus = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                            .disabled(authBusy || authUsername.isEmpty || authPassword.isEmpty)

                            Button(authInviteCode.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                ? "注册新账号" : "使用邀请码注册") {
                                Task {
                                    authBusy = true
                                    defer { authBusy = false }
                                    do {
                                        let pair = try await store.accountAuth.register(
                                            serverUrl: store.settings.serverUrl,
                                            username: authUsername,
                                            password: authPassword,
                                            inviteCode: authInviteCode
                                        )
                                        store.signedInUser = pair.user
                                        store.startSignalRelayPollerIfSignedIn()
                                        authPassword = ""
                                        store.accountAuthStatus = "注册并登录成功：\(pair.user.username)"
                                    } catch {
                                        store.accountAuthStatus = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(authBusy || authUsername.isEmpty || authPassword.isEmpty)

                            Spacer()
                        }
                    }

                    Text(store.accountAuthStatus)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            settingsCard {
                VStack(alignment: .leading, spacing: 12) {
                    Text("管理员模式设备同步（可选）")
                        .font(.system(size: 12.5, weight: .semibold))
                    HStack(spacing: 8) {
                        TextField("用户 ID（如 user-alice）", text: $store.serverUserId)
                            .textFieldStyle(.roundedBorder)
                        SecureField("Operator Admin Token", text: $store.serverAdminToken)
                            .textFieldStyle(.roundedBorder)
                    }
                    HStack {
                        Button("保存并同步设备") {
                            Task {
                                await store.saveSettings(store.settings)
                                await store.syncFromServer()
                            }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .disabled(store.isSyncing)

                        Spacer()
                        Text(store.serverSyncStatus)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
    }

    // MARK: - Tab 5: Diagnostics & Opt-In Logging

    private var diagnosticsTab: some View {
        @Bindable var diag = store.diagnostics
        return VStack(spacing: 14) {
            settingsCard {
                VStack(alignment: .leading, spacing: 12) {
                    Text("手动诊断日志与性能记录（默认关闭，零额外开销）")
                        .font(.system(size: 13.5, weight: .semibold))

                    Toggle(isOn: $diag.verboseLoggingEnabled) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("开启详细诊断日志（自动脱敏 + 4MB 滚动日志）")
                                .font(.system(size: 13))
                            Text("写入 ~/Library/Logs/KenFutRemote/kfr-macos.jsonl，自动隐藏口令、Token 与密码哈希。")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .toggleStyle(.switch)

                    Divider().opacity(0.4)

                    Toggle(isOn: $diag.perfRecordingEnabled) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("开启串流性能指标记录（2Hz 低频采样）")
                                .font(.system(size: 13))
                            Text("记录呈像/采集 FPS、GPU 耗时、内存占用与卡顿归因，便于排查未覆盖显卡兼容性问题。")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .toggleStyle(.switch)

                    Divider().opacity(0.4)

                    HStack(spacing: 8) {
                        Button {
                            do {
                                let url = try store.diagnostics.exportDiagnosticBundle(
                                    permissions: store.permissions,
                                    rustCore: store.rustCore
                                )
                                NSWorkspace.shared.activateFileViewerSelecting([url])
                            } catch {
                                store.alertMessage = "导出诊断包失败：\(error.localizedDescription)"
                            }
                        } label: {
                            Label("一键导出脱敏诊断包", systemImage: "square.and.arrow.up")
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)

                        Button("刷新硬件探测") {
                            store.diagnostics.refreshHardwareProfile(rustCore: store.rustCore)
                        }
                        .controlSize(.small)

                        Button("清空内存缓冲") {
                            store.diagnostics.clearInMemoryBuffers()
                        }
                        .controlSize(.small)

                        Spacer()
                    }

                    if let exported = store.diagnostics.lastExportedURL {
                        Text("最近导出：\(exported.lastPathComponent)")
                            .font(.caption.monospaced())
                            .foregroundStyle(.green)
                    }
                }
            }

            if let hw = store.diagnostics.hardwareProfile {
                settingsCard {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("GPU、VideoToolbox 硬件编解码与 Rust 策略实测")
                            .font(.system(size: 13, weight: .semibold))
                        Text("GPU：\(hw.gpuName) · \(hw.gpuUnifiedMemory ? "统一内存" : "独立显存") · \(hw.cpuCores) 核 · 进程内存 \(String(format: "%.1f", hw.processFootprintMiB)) MiB")
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                        Text("Rust Core：\(hw.rustCoreLoaded ? "已加载 libkfr_core.dylib (ABI v\(hw.rustCoreAbiVersion))" : "未加载") · 客户端策略：\(hw.rustClientPolicyRule ?? "Default")（上限 \(hw.rustClientMaxFps) FPS）")
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(hw.rustCoreLoaded ? .green : .orange)
                        HStack(spacing: 12) {
                            codecBadge("H.264", dec: hw.videoToolbox.h264HwDecode, enc: hw.videoToolbox.h264HwEncode)
                            codecBadge("HEVC", dec: hw.videoToolbox.hevcHwDecode, enc: hw.videoToolbox.hevcHwEncode)
                            codecBadge("AV1", dec: hw.videoToolbox.av1HwDecode, enc: hw.videoToolbox.av1HwEncode)
                        }
                        .padding(.top, 2)
                    }
                }
            }

            settingsCard {
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text("最近诊断日志（\(store.diagnostics.recentLogs.count) 条 · 性能样本 \(store.diagnostics.recentPerfSamples.count) 条）")
                            .font(.system(size: 12.5, weight: .semibold))
                        Spacer()
                    }
                    if store.diagnostics.recentLogs.isEmpty {
                        Text("暂无日志（默认关闭以零损耗运行；如需排查显卡或网络问题请打开上方开关）。")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    } else {
                        ForEach(store.diagnostics.recentLogs.suffix(8)) { item in
                            HStack(alignment: .firstTextBaseline, spacing: 5) {
                                CcStatusDot(color: item.level == "ERROR" ? .red : .secondary)
                                Label("\(item.level) · \(item.category) · \(item.message)",
                                      systemImage: item.level == "ERROR" ? "exclamationmark.circle" : "info.circle")
                                    .font(.caption2.monospacedDigit())
                                    .lineLimit(2)
                            }
                        }
                    }
                }
            }
        }
    }

    private func codecBadge(_ name: String, dec: Bool, enc: Bool) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(name)
                .font(.caption.weight(.semibold))
            Text("硬解:\(dec ? "✓" : "✗")  硬编:\(enc ? "✓" : "✗")")
                .font(.caption2.monospaced())
                .foregroundStyle(dec ? .green : .secondary)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(Color.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }

    private func settingsCard<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        content()
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(16)
            .modifier(CcCardModifier(pureBackground: true, radius: CcRadius.outer))
    }
}

struct StreamKeyboardControls: View {
    @Binding var settings: StreamKeyboardSettings

    var body: some View {
        Toggle("智能匹配目标系统", isOn: $settings.smartMatch)
        if !settings.smartMatch {
            mappingPicker("Ctrl 映射到", selection: $settings.control)
            mappingPicker("Cmd / Win 映射到", selection: $settings.command)
            mappingPicker("Alt / Opt 映射到", selection: $settings.alt)
        }
        Toggle("向远端透传系统快捷键", isOn: $settings.systemShortcutPassthrough)
    }

    private func mappingPicker(_ title: String, selection: Binding<StreamModifier>) -> some View {
        Picker(title, selection: selection) {
            ForEach(StreamModifier.allCases) { modifier in
                Text(modifier.rawValue).tag(modifier)
            }
        }
    }
}
