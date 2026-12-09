// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 独立设置窗口（常规 / 权限与安全 / 串流 / 网络 / 诊断与日志），统一引用 CcPalette / CcType / KfrIcon。

import ServiceManagement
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
        case .general: KfrIcon.settings.rawValue
        case .permissions: KfrIcon.secure.rawValue
        case .stream: KfrIcon.monitor.rawValue
        case .network: "globe"
        case .diagnostics: KfrIcon.activity.rawValue
        }
    }
}

struct SettingsSheetView: View {
    @Bindable var store: AppStore
    @Environment(\.dismissWindow) private var dismissWindow
    @State private var selectedTab: SettingsTab

    @State private var launchStatus: String?
    @State private var launchAtLogin = false
    @State private var changingLaunchAtLogin = false
    @State private var serverConfig = RustDeskServerConfig()
    @State private var networkStatus: (isError: Bool, text: String)?
    @State private var networkBusy = false
    @State private var username = ""
    @State private var password = ""
    @State private var totpCode = ""
    @State private var accountStatus: (isError: Bool, text: String)?
    @State private var accountBusy = false

    init(store: AppStore) {
        self.store = store
        _selectedTab = State(initialValue: store.settingsInitialTab)
    }

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            tabStrip
            Rectangle().fill(CcPalette.borderHairline).frame(height: 1)

            ScrollView {
                VStack(spacing: CcSpace.s4) {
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
                .padding(CcSpace.s5)
            }
        }
        .frame(width: 640, height: 540)
        .background(CcPalette.bgWindow)
        .onAppear {
            selectedTab = store.settingsInitialTab
            launchAtLogin = SMAppService.mainApp.status == .enabled
            store.permissions.refreshAllNoPrompt()
            if store.unifiedCore?.isOpen == true {
                store.refreshHostPermissions()
            }
            store.diagnostics.refreshHardwareProfile(rustCore: store.rustCore)
        }
        .onChange(of: store.settingsInitialTab) { _, nextTab in
            selectedTab = nextTab
        }
    }

    private var headerBar: some View {
        ZStack {
            Text("设置")
                .font(CcType.title2)
                .foregroundStyle(CcPalette.textPrimary)
            HStack {
                Spacer()
                KfrIconButton(icon: .close, label: "关闭设置") {
                    dismissWindow(id: "settings")
                }
                .keyboardShortcut(.cancelAction)
            }
        }
        .padding(.horizontal, CcSpace.s5)
        .padding(.top, CcSpace.s4)
        .padding(.bottom, CcSpace.s2)
    }

    private var tabStrip: some View {
        HStack(spacing: CcSpace.s2) {
            ForEach(SettingsTab.allCases) { tab in
                let isSelected = selectedTab == tab
                Button {
                    selectedTab = tab
                } label: {
                    VStack(spacing: 4) {
                        ZStack(alignment: .topTrailing) {
                            Image(systemName: tab.symbolName)
                                .font(.system(size: 17, weight: .regular))
                            if tab == .permissions && store.permissions.missingHostPermissionsCount > 0 {
                                CcStatusDot(color: CcPalette.warning)
                                    .offset(x: 4, y: -2)
                            }
                        }
                        Text(tab.rawValue)
                            .font(CcType.caption)
                    }
                    .foregroundStyle(isSelected ? CcPalette.accentText : CcPalette.textSecondary)
                    .frame(width: 76, height: 52)
                    .background(
                        isSelected ? CcPalette.bgElevated : .clear,
                        in: .rect(cornerRadius: CcRadius.row)
                    )
                    .overlay {
                        if isSelected {
                            RoundedRectangle(cornerRadius: CcRadius.row)
                                .strokeBorder(CcPalette.borderHairline, lineWidth: 1)
                        }
                    }
                    .contentShape(.rect(cornerRadius: CcRadius.row))
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.bottom, CcSpace.s3)
    }

    // MARK: - Tab 1: General

    private var generalTab: some View {
        VStack(spacing: CcSpace.s4) {
            if store.unifiedCore?.isOpen == true {
                settingsCard {
                    VStack(alignment: .leading, spacing: CcSpace.s3) {
                        Toggle(
                            isOn: Binding(
                                get: { store.allowUnattendedPaired },
                                set: { store.setUnattendedPairedEnabled($0) }
                            )
                        ) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("允许已配对设备免验证码直连（无人值守）")
                                    .font(CcType.bodyMedium)
                                Text("已配对的自有设备（当前 \(store.pairedClients.count) 台）可在单端口 :52888 秒连。")
                                    .font(CcType.footnote)
                                    .foregroundStyle(CcPalette.textSecondary)
                            }
                        }
                        .toggleStyle(.switch)
                        .disabled(!store.permissions.isScreenCaptureGranted)

                        hairlineDivider

                        Toggle(
                            isOn: Binding(
                                get: { store.allowRemoteAssist },
                                set: { store.setRemoteAssistEnabled($0) }
                            )
                        ) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("允许新设备通过 6 位验证码接入")
                                    .font(CcType.bodyMedium)
                                Text("状态保存至 \(store.storeInfo?.state_path ?? "~/Library/Application Support/KenFutRemote/kfr-state.json")。")
                                    .font(CcType.footnote)
                                    .foregroundStyle(CcPalette.textSecondary)
                            }
                        }
                        .toggleStyle(.switch)
                        .disabled(!store.permissions.isScreenCaptureGranted)
                    }
                }
            }

            settingsCard {
                VStack(spacing: CcSpace.s3) {
                    HStack(spacing: CcSpace.s3) {
                        Toggle("开机自启动", isOn: Binding(
                            get: { launchAtLogin },
                            set: { enabled in
                                Task {
                                    changingLaunchAtLogin = true
                                    defer {
                                        launchAtLogin = SMAppService.mainApp.status == .enabled
                                        changingLaunchAtLogin = false
                                    }
                                    do {
                                        if enabled {
                                            try await Task.detached { try SMAppService.mainApp.register() }.value
                                        } else {
                                            try await SMAppService.mainApp.unregister()
                                        }
                                        launchStatus = SMAppService.mainApp.status == .requiresApproval
                                            ? "请在系统设置的登录项中允许 KenFutRemote。" : nil
                                    } catch {
                                        launchStatus = error.localizedDescription
                                    }
                                }
                            }
                        ))
                        .toggleStyle(.checkbox)
                        .disabled(changingLaunchAtLogin)
                        Spacer(minLength: 0)
                    }

                    if let launchStatus {
                        Text(launchStatus)
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }

                    hairlineDivider

                    Toggle(
                        isOn: Binding(
                            get: { store.keepMacAwake },
                            set: { store.keepMacAwake = $0 }
                        )
                    ) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("让这台 Mac 保持唤醒状态")
                                .font(CcType.bodyMedium)
                            Text("防止电脑休眠导致无法远程访问。")
                                .font(CcType.footnote)
                                .foregroundStyle(CcPalette.textSecondary)
                        }
                    }
                    .toggleStyle(.switch)

                    hairlineDivider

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
                            Text("本地隐私屏遮罩与静音测试（Ctrl+Option+Shift+P 退出）")
                                .font(CcType.bodyMedium)
                            Text("被控时黑屏遮罩物理显示器并静音本机扬声器，断连或锁屏后自动恢复。")
                                .font(CcType.footnote)
                                .foregroundStyle(CcPalette.textSecondary)
                        }
                    }
                    .toggleStyle(.switch)

                    hairlineDivider

                    HStack {
                        Text("关闭窗口时")
                            .font(CcType.bodyMedium)
                        Spacer()
                        Picker(
                            "",
                            selection: Binding(
                                get: { store.closeWindowBehavior },
                                set: { store.closeWindowBehavior = $0 }
                            )
                        ) {
                            Text("隐藏到菜单栏").tag("隐藏到菜单栏")
                            Text("直接退出应用").tag("直接退出应用")
                        }
                        .labelsHidden()
                        .frame(width: 150)
                    }
                }
            }
        }
    }

    // MARK: - Tab 2: Permissions & Security

    private var permissionsTab: some View {
        VStack(spacing: CcSpace.s4) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("macOS 系统隐私权限检查")
                        .font(CcType.bodySemibold)
                        .foregroundStyle(CcPalette.textPrimary)
                    Text("在系统设置勾选授权后切回本窗口将自动刷新状态（录屏权限通常需重启应用生效）。")
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.textSecondary)
                }
                Spacer()
                HStack(spacing: CcSpace.s2) {
                    Button {
                        store.permissions.refreshAllNoPrompt()
                    } label: {
                        Label("刷新状态", systemImage: KfrIcon.refresh.rawValue)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                    if store.permissions.isAppBundle {
                        Button {
                            store.permissions.relaunchApp()
                        } label: {
                            Label("重启应用", systemImage: KfrIcon.power.rawValue)
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                    }
                }
            }

            settingsCard {
                VStack(spacing: CcSpace.s3) {
                    ForEach(Array(MacPermissionKind.allCases.enumerated()), id: \.element.id) { index, kind in
                        if index > 0 { hairlineDivider }
                        permissionRow(kind)
                    }
                }
            }

            if store.unifiedCore?.isOpen == true {
                settingsCard {
                    VStack(alignment: .leading, spacing: CcSpace.s3) {
                        HStack {
                            Text("被控端权限")
                                .font(CcType.bodySemibold)
                            Spacer()
                            Button {
                                store.refreshHostPermissions()
                            } label: {
                                Label("刷新", systemImage: KfrIcon.refresh.rawValue)
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                        }

                        ForEach(HostPermission.toggleable) { permission in
                            Toggle(
                                isOn: Binding(
                                    get: { (store.hostPermissions & permission.rawValue) != 0 },
                                    set: { store.setHostPermission(permission, enabled: $0) }
                                )
                            ) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(permission.title).font(CcType.bodyMedium)
                                    Text(permission.consequence).font(CcType.footnote).foregroundStyle(CcPalette.textSecondary)
                                }
                            }
                            .toggleStyle(.switch)
                        }

                        hairlineDivider
                        Text(store.hostPermissionStatusText)
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)
                    }
                }
            }

            settingsCard {
                let diag = store.permissions.diagnostics
                VStack(alignment: .leading, spacing: 6) {
                    Text("当前进程与签名")
                        .font(CcType.bodySemibold)
                    HStack(spacing: 6) {
                        CcStatusDot(color: (diag.isAdHocSigned || !diag.isAppBundle) ? CcPalette.warning : CcPalette.success)
                        Text("签名：\(diag.signingSummary)")
                            .font(CcType.footnote)
                            .foregroundStyle(diag.isAdHocSigned ? CcPalette.warning : CcPalette.textSecondary)
                    }
                    Text("运行形态：\(diag.isAppBundle ? ".app 应用包" : "裸二进制") · PID \(diag.processId)")
                        .font(CcType.footnote.monospacedDigit())
                        .foregroundStyle(CcPalette.textSecondary)
                }
            }
        }
    }

    private func permissionRow(_ kind: MacPermissionKind) -> some View {
        let state = store.permissions.states[kind] ?? .unknown
        let granted = state.isEffectivelyGranted
        let statusColor: Color = switch state {
        case .granted: CcPalette.success
        case .grantedViaAccessibility: CcPalette.accentText
        case .denied: CcPalette.warning
        case .unknown: CcPalette.textTertiary
        }

        return HStack(alignment: .center, spacing: CcSpace.s3) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(kind.title)
                        .font(CcType.bodyMedium)
                    if kind.isRequiredForHostControl {
                        Text("必需")
                            .font(CcType.caption)
                            .foregroundStyle(CcPalette.warning)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(CcPalette.warningBg, in: Capsule())
                    }
                }
                Text(kind.subtitle)
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)
            }

            Spacer()

            HStack(spacing: CcSpace.s2) {
                HStack(spacing: 5) {
                    CcStatusDot(color: statusColor)
                    Text(state.label)
                        .font(CcType.footnoteMedium)
                        .foregroundStyle(granted ? statusColor : CcPalette.textSecondary)
                }

                if !granted {
                    Button("前往设置") {
                        store.permissions.requestOrOpenSettings(for: kind)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
                } else {
                    Button("打开设置") {
                        store.permissions.openSystemSettings(for: kind)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                }
            }
        }
    }

    // MARK: - Tab 3: Stream

    private var streamTab: some View {
        settingsCard {
            VStack(spacing: CcSpace.s4) {
                HStack {
                    Text("视频编码格式")
                        .font(CcType.bodyMedium)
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

                hairlineDivider

                HStack {
                    Text("采集分辨率档位")
                        .font(CcType.bodyMedium)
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

                hairlineDivider

                HStack {
                    Text("目标帧率")
                        .font(CcType.bodyMedium)
                    Spacer()
                    Picker("", selection: $store.settings.targetFps) {
                        ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                            Text("\(fps) FPS").monospacedDigit().tag(fps)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 280)
                }

                hairlineDivider

                VStack(alignment: .leading, spacing: CcSpace.s2) {
                    HStack {
                        Text("目标码率（最高 500 Mbps）")
                            .font(CcType.bodyMedium)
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
                            .font(CcType.footnoteMedium.monospacedDigit())
                            .frame(width: 72, alignment: .trailing)
                    }

                    HStack(spacing: 6) {
                        Spacer()
                        ForEach(StreamSettings.bitratePresetsMbps, id: \.self) { mbps in
                            Button("\(mbps)M") {
                                store.settings.bitrateKbps = mbps * 1000
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                            .monospacedDigit()
                        }
                    }
                }

                HStack {
                    Spacer()
                    Button("保存串流参数") {
                        Task { await store.saveSettings(store.settings) }
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
                }

                hairlineDivider
                StreamKeyboardControls(settings: $store.streamKeyboardSettings)
            }
        }
    }

    // MARK: - Tab 4: Network

    private var networkTab: some View {
        VStack(spacing: CcSpace.s4) {
            serverConfigCard
            accountCard
        }
        .task { await updateServerConfig(save: false) }
    }

    private var serverConfigCard: some View {
        settingsCard {
            VStack(alignment: .leading, spacing: CcSpace.s3) {
                Text("RustDesk 兼容服务器")
                    .font(CcType.title3)
                Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 10) {
                    GridRow {
                        Text("ID 服务器").font(CcType.footnoteMedium)
                        TextField("例如：id.example.test:21116", text: $serverConfig.idServer).labelsHidden()
                    }
                    GridRow {
                        Text("中继服务器").font(CcType.footnoteMedium)
                        TextField("例如：relay.example.test:21117", text: $serverConfig.relayServer).labelsHidden()
                    }
                    GridRow {
                        Text("API 服务器").font(CcType.footnoteMedium)
                        TextField("例如：https://api.example.test", text: $serverConfig.apiServer).labelsHidden()
                    }
                    GridRow {
                        Text("公钥 Key").font(CcType.footnoteMedium)
                        TextField("id_ed25519.pub 内容", text: $serverConfig.key).labelsHidden()
                    }
                }
                HStack(spacing: CcSpace.s2) {
                    Button {
                        do {
                            serverConfig = try RustDeskServerConfig.parse(
                                NSPasteboard.general.string(forType: .string) ?? ""
                            )
                            networkStatus = (false, "已填入配置，请核对后保存。")
                        } catch {
                            networkStatus = (true, error.localizedDescription)
                        }
                    } label: {
                        Label("一键粘贴配置", systemImage: KfrIcon.clipboard.rawValue)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                    Spacer()

                    Button("读取配置") { Task { await updateServerConfig(save: false) } }
                        .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                    Button("保存") { Task { await updateServerConfig(save: true) } }
                        .buttonStyle(KfrActionButtonStyle(variant: .primary))
                }
                if let networkStatus {
                    Label(networkStatus.text, systemImage: networkStatus.isError ? KfrIcon.warning.rawValue : KfrIcon.checkCircle.rawValue)
                        .font(CcType.footnote)
                        .foregroundStyle(networkStatus.isError ? CcPalette.danger : CcPalette.successText)
                }
            }
            .textFieldStyle(.roundedBorder)
            .disabled(networkBusy)
        }
    }

    private var accountCard: some View {
        settingsCard {
            VStack(alignment: .leading, spacing: CcSpace.s3) {
                Text("RustDesk 账号")
                    .font(CcType.title3)

                if let account = store.rustDeskAccount {
                    HStack {
                        LabeledContent("已登录", value: account)
                            .font(CcType.bodyMedium)
                        Spacer()
                        Button("退出登录") { Task { await updateAccount(logout: true) } }
                            .buttonStyle(KfrActionButtonStyle(variant: .danger))
                    }
                } else {
                    TextField("用户名", text: $username)
                    SecureField("密码", text: $password)
                    TextField("动态验证码（可选）", text: $totpCode)
                    HStack {
                        Spacer()
                        Button("登录") { Task { await updateAccount(logout: false) } }
                            .buttonStyle(KfrActionButtonStyle(variant: .primary))
                            .disabled(username.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || password.isEmpty)
                    }
                }
                if let accountStatus {
                    Label(accountStatus.text, systemImage: accountStatus.isError ? KfrIcon.warning.rawValue : KfrIcon.checkCircle.rawValue)
                        .font(CcType.footnote)
                        .foregroundStyle(accountStatus.isError ? CcPalette.danger : CcPalette.successText)
                }
            }
            .textFieldStyle(.roundedBorder)
            .disabled(accountBusy)
        }
    }

    // MARK: - Tab 5: Diagnostics

    private var diagnosticsTab: some View {
        @Bindable var diag = store.diagnostics
        return VStack(spacing: CcSpace.s4) {
            settingsCard {
                VStack(alignment: .leading, spacing: CcSpace.s3) {
                    Text("诊断日志与性能记录（默认关闭）")
                        .font(CcType.bodySemibold)

                    Toggle(isOn: $diag.verboseLoggingEnabled) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("开启详细诊断日志（自动脱敏 + 4MB 滚动日志）")
                                .font(CcType.bodyMedium)
                            Text("写入 ~/Library/Logs/KenFutRemote/kfr-macos.jsonl，自动隐藏口令、Token 与哈希。")
                                .font(CcType.footnote)
                                .foregroundStyle(CcPalette.textSecondary)
                        }
                    }
                    .toggleStyle(.switch)

                    hairlineDivider

                    Toggle(isOn: $diag.perfRecordingEnabled) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("开启串流性能指标记录（2Hz 低频采样）")
                                .font(CcType.bodyMedium)
                            Text("记录呈像/采集 FPS、GPU 耗时、内存占用与卡顿归因。")
                                .font(CcType.footnote)
                                .foregroundStyle(CcPalette.textSecondary)
                        }
                    }
                    .toggleStyle(.switch)

                    hairlineDivider

                    HStack(spacing: CcSpace.s2) {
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
                            Label("导出脱敏诊断包", systemImage: KfrIcon.upload.rawValue)
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .primary))

                        Button("刷新硬件探测") {
                            store.diagnostics.refreshHardwareProfile(rustCore: store.rustCore)
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                        Button("清空内存缓冲") {
                            store.diagnostics.clearInMemoryBuffers()
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .ghost))

                        Spacer()
                    }

                    if let exported = store.diagnostics.lastExportedURL {
                        Text("最近导出：\(exported.lastPathComponent)")
                            .font(CcType.captionMono)
                            .foregroundStyle(CcPalette.successText)
                    }
                }
            }

            if let hw = store.diagnostics.hardwareProfile {
                settingsCard {
                    VStack(alignment: .leading, spacing: CcSpace.s2) {
                        Text("GPU 与 VideoToolbox 硬件编解码")
                            .font(CcType.bodySemibold)
                        Text("GPU：\(hw.gpuName) · \(hw.gpuUnifiedMemory ? "统一内存" : "独立显存") · \(hw.cpuCores) 核 · 进程内存 \(String(format: "%.1f", hw.processFootprintMiB)) MiB")
                            .font(CcType.footnote.monospacedDigit())
                            .foregroundStyle(CcPalette.textSecondary)
                        Text("RustDesk 引擎：\(store.rdIdentity != nil ? "已就绪 (libkfr_rd_bridge.dylib)" : (store.rdIdentityError ?? "未初始化"))")
                            .font(CcType.footnote.monospacedDigit())
                            .foregroundStyle(store.rdIdentity != nil ? CcPalette.successText : CcPalette.warning)
                        HStack(spacing: CcSpace.s3) {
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
                    Text("最近诊断日志（\(store.diagnostics.recentLogs.count) 条 · 性能样本 \(store.diagnostics.recentPerfSamples.count) 条）")
                        .font(CcType.bodySemibold)
                    if store.diagnostics.recentLogs.isEmpty {
                        Text("暂无日志（默认关闭；如需排查显卡或网络问题请打开上方开关）。")
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textTertiary)
                    } else {
                        ForEach(store.diagnostics.recentLogs.suffix(8)) { item in
                            HStack(alignment: .firstTextBaseline, spacing: 6) {
                                CcStatusDot(color: item.level == "ERROR" ? CcPalette.danger : CcPalette.textTertiary)
                                Text("\(item.level) · \(item.category) · \(item.message)")
                                    .font(CcType.captionMono)
                                    .foregroundStyle(CcPalette.textSecondary)
                                    .lineLimit(2)
                            }
                        }
                    }
                }
            }
        }
    }

    // MARK: - Network Actions & Shared Helpers

    private func updateAccount(logout: Bool) async {
        guard !accountBusy else { return }
        accountBusy = true
        defer { accountBusy = false }
        do {
            if logout {
                try await store.signOutOfRustDesk()
                accountStatus = (false, "已退出登录。")
            } else {
                try await store.signInToRustDesk(
                    username: username.trimmingCharacters(in: .whitespacesAndNewlines),
                    password: password,
                    totpCode: totpCode.isEmpty ? nil : totpCode
                )
                password = ""
                totpCode = ""
                accountStatus = (false, "登录成功。")
            }
        } catch {
            accountStatus = (true, error.localizedDescription)
        }
    }

    private func updateServerConfig(save: Bool) async {
        guard !networkBusy else { return }
        networkBusy = true
        defer { networkBusy = false }
        do {
            if save {
                serverConfig = try await store.rdService.saveServerConfig(serverConfig)
                networkStatus = (false, "已保存服务器配置。")
            } else {
                serverConfig = try await store.rdService.serverConfig()
                networkStatus = nil
            }
        } catch {
            networkStatus = (true, error.localizedDescription)
        }
    }

    private func codecBadge(_ name: String, dec: Bool, enc: Bool) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(name)
                .font(CcType.footnoteMedium)
            Text("硬解:\(dec ? "✓" : "✗")  硬编:\(enc ? "✓" : "✗")")
                .font(CcType.captionMono)
                .foregroundStyle(dec ? CcPalette.successText : CcPalette.textSecondary)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(CcPalette.bgSubtle, in: .rect(cornerRadius: CcRadius.row))
    }

    private var hairlineDivider: some View {
        Rectangle()
            .fill(CcPalette.borderHairline)
            .frame(height: 1)
    }

    private func settingsCard<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        content()
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(CcSpace.s4)
            .modifier(CcCardModifier(radius: CcRadius.panel))
    }
}

struct StreamKeyboardControls: View {
    @Binding var settings: StreamKeyboardSettings

    var body: some View {
        VStack(alignment: .leading, spacing: CcSpace.s2) {
            Toggle("智能匹配目标系统", isOn: $settings.smartMatch)
            if !settings.smartMatch {
                mappingPicker("Ctrl 映射到", selection: $settings.control)
                mappingPicker("Cmd / Win 映射到", selection: $settings.command)
                mappingPicker("Alt / Opt 映射到", selection: $settings.alt)
            }
            Toggle("向远端透传系统快捷键", isOn: $settings.systemShortcutPassthrough)
        }
    }

    private func mappingPicker(_ title: String, selection: Binding<StreamModifier>) -> some View {
        Picker(title, selection: selection) {
            ForEach(StreamModifier.allCases) { modifier in
                Text(modifier.rawValue).tag(modifier)
            }
        }
    }
}
