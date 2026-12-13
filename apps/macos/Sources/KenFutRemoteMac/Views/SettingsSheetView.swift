// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 独立设置窗口（7 页签 + macOS 26 顶部玻璃页签栏 + 圆角分组表单），遵循 docs/design/kfr-design-pages.html #settings 规范。

import AppKit
import ServiceManagement
import SwiftUI

enum SettingsTab: String, CaseIterable, Identifiable {
    case general = "常规"
    case security = "安全"
    case stream = "串流"
    case keyboard = "键盘"
    case network = "网络"
    case diagnostics = "诊断"
    case about = "关于"

    var id: String { rawValue }

    var symbolName: String {
        switch self {
        case .general: KfrIcon.settings.rawValue
        case .security: KfrIcon.secure.rawValue
        case .stream: KfrIcon.monitor.rawValue
        case .keyboard: KfrIcon.keyboard.rawValue
        case .network: "globe"
        case .diagnostics: KfrIcon.diagnostics.rawValue
        case .about: KfrIcon.info.rawValue
        }
    }
}

struct SettingsSheetView: View {
    @Bindable var store: AppStore
    @AppStorage("kfr.appearance") private var appearanceRaw: String = KfrAppearanceMode.system.rawValue

    @State private var launchStatus: String?
    @State private var launchAtLogin = false
    @State private var changingLaunchAtLogin = false
    @State private var autoLockOnDisconnect: Bool?
    @State private var changingAutoLock = false
    @State private var autoLockError: String?
    @State private var serverConfig = RustDeskServerConfig()
    @State private var serverUrl = ""
    @State private var showManualServerConfig = false
    @State private var showAdvancedStream = false
    @State private var streamStatus: (isError: Bool, text: String)?
    @State private var networkStatus: (isError: Bool, text: String)?
    @State private var networkBusy = false
    @State private var exportingDiagnostics = false
    @State private var copiedVersion = false
    @State private var showThirdPartyNotices = false

    var body: some View {
        VStack(spacing: 0) {
            settingsHeader
            Rectangle().fill(CcPalette.macRowLine).frame(height: 0.5)

            ScrollView {
                VStack(alignment: .leading, spacing: CcSpace.s4) {
                    switch store.settingsTab {
                    case .general:
                        generalTab
                    case .security:
                        securityTab
                    case .stream:
                        streamTab
                    case .keyboard:
                        keyboardTab
                    case .network:
                        networkTab
                    case .diagnostics:
                        diagnosticsTab
                    case .about:
                        aboutTab
                    }
                }
                .padding(.horizontal, CcSpace.s5)
                .padding(.top, 18)
                .padding(.bottom, 22)
            }
        }
        .ignoresSafeArea(.container, edges: .top)
        .frame(width: 680, height: 560)
        .background(CcPalette.bgContent)
        .task {
            await updateLaunchAtLogin()
            await store.diagnostics.refreshHardwareProfile(engineAbiVersion: store.engineAbiVersion)
        }
        .onExitCommand {
            NSApp.keyWindow?.performClose(nil)
        }
        .sheet(isPresented: $showThirdPartyNotices) {
            thirdPartyNoticesSheet
        }
    }

    // MARK: - macOS Glass Toolbar Header + 7 Compact Tabs

    private var settingsHeader: some View {
        VStack(spacing: 4) {
            ZStack {
                Text(store.settingsTab.rawValue)
                    .font(CcType.bodySemibold)
                    .foregroundStyle(CcPalette.textPrimary)
            }
            .frame(maxWidth: .infinity)
            .frame(height: 36)

            HStack(spacing: 2) {
                ForEach(SettingsTab.allCases) { tab in
                    let isSelected = store.settingsTab == tab
                    Button {
                        store.settingsTab = tab
                    } label: {
                        VStack(spacing: 3) {
                            ZStack(alignment: .topTrailing) {
                                Image(systemName: tab.symbolName)
                                    .font(.system(size: 18, weight: .regular))
                                if tab == .security && store.permissions.missingHostPermissionsCount > 0 {
                                    CcStatusDot(color: CcPalette.warning)
                                        .offset(x: 4, y: -2)
                                }
                            }
                            Text(tab.rawValue)
                                .font(.system(size: 11, weight: isSelected ? .medium : .regular))
                        }
                        .foregroundStyle(isSelected ? CcPalette.accentText : CcPalette.textSecondary)
                        .frame(width: 68, height: 50)
                        .background(
                            isSelected ? CcPalette.macTabSelectedBg : Color.clear,
                            in: .rect(cornerRadius: 10)
                        )
                        .overlay {
                            if isSelected {
                                RoundedRectangle(cornerRadius: 10)
                                    .strokeBorder(CcPalette.macTabSelectedBorder, lineWidth: 0.5)
                            }
                        }
                        .shadow(
                            color: isSelected ? CcPalette.shadow1Opacity : .clear,
                            radius: 3,
                            y: 1
                        )
                        .contentShape(.rect(cornerRadius: 10))
                    }
                    .buttonStyle(.plain)
                    .focusEffectDisabled()
                }
            }
            .padding(.bottom, 10)
        }
        .padding(.horizontal, 10)
        .background(.ultraThinMaterial)
    }

    // MARK: - Tab 1: 常规

    private var generalTab: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            MacSettingsGroup(title: "启动") {
                MacSettingsRow(
                    title: "开机自动启动",
                    subtitle: "登录系统后在后台启动，可随时被已配对设备连接"
                ) {
                    Toggle("开机自动启动", isOn: Binding(
                        get: { launchAtLogin },
                        set: { enabled in Task { await updateLaunchAtLogin(enabled) } }
                    ))
                    .labelsHidden()
                    .toggleStyle(.switch)
                    .disabled(changingLaunchAtLogin)
                }

                if let launchStatus {
                    MacFormDivider()
                    Text(launchStatus)
                        .font(.system(size: 11))
                        .foregroundStyle(CcPalette.textSecondary)
                        .padding(.horizontal, CcSpace.s3)
                        .padding(.vertical, CcSpace.s2)
                }
            }

            MacSettingsGroup(title: "外观") {
                MacSettingsRow(title: "外观") {
                    Picker("外观", selection: $appearanceRaw) {
                        ForEach(KfrAppearanceMode.allCases) { mode in
                            Text(mode.title).tag(mode.rawValue)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(width: 220)
                }
            }

            MacSettingsGroup(title: "电源") {
                MacSettingsRow(title: "防止本机休眠", subtitle: "关闭时仅在会话期间保持唤醒") {
                    Picker("防止本机休眠", selection: $store.sleepPreventionMode) {
                        ForEach(SleepPreventionMode.allCases, id: \.self) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }
                    .labelsHidden()
                    .frame(width: 180)
                }
            }

            MacSettingsGroup(title: "被控") {
                MacSettingsRow(
                    title: "被控时遮挡本机屏幕并静音",
                    subtitle: "物理显示器显示黑屏、扬声器静音；断开或锁屏后自动恢复（Ctrl+Option+Shift+P 退出）"
                ) {
                    Toggle("被控时遮挡本机屏幕并静音", isOn: $store.autoPrivacyScreenOnIncoming)
                    .labelsHidden()
                    .toggleStyle(.switch)
                }
            }
        }
    }

    // MARK: - Tab 2: 安全

    private var securityTab: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            if !store.canEnableIncomingControl { ScreenRecordingWarning(store: store) }
            PermanentPasswordSettingsView(store: store)

            MacSettingsGroup(title: "连接") {
                MacSettingsRow(title: "断开连接时自动锁屏", subtitle: autoLockError) {
                    if autoLockOnDisconnect != nil {
                        Toggle("断开连接时自动锁屏", isOn: Binding(
                            get: { autoLockOnDisconnect == true },
                            set: { enabled in Task { await updateAutoLock(enabled) } }
                        ))
                        .labelsHidden()
                        .toggleStyle(.switch)
                        .disabled(changingAutoLock)
                    } else if autoLockError == nil {
                        ProgressView().controlSize(.small)
                    }
                }
            }
            .task { await updateAutoLock() }

            MacSettingsGroup(title: "系统权限") {
                ForEach(Array(MacPermissionKind.allCases.enumerated()), id: \.element.id) { index, kind in
                    if index > 0 { MacFormDivider() }
                    permissionRow(kind)
                }

                MacFormDivider()

                let diag = store.permissions.diagnostics
                MacSettingsRow(
                    title: "签名与运行状态",
                    subtitle: "\(diag.signingSummary) · \(diag.isAppBundle ? ".app 应用包" : "裸二进制") · PID \(diag.processId)"
                ) {
                    HStack(spacing: CcSpace.s2) {
                        Button("刷新状态") {
                            store.permissions.refreshAllNoPrompt()
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                        if store.permissions.isAppBundle {
                            Button("重启应用") {
                                store.permissions.relaunchApp()
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                        }
                    }
                }
            }
        }
    }

    private func updateAutoLock(_ enabled: Bool? = nil) async {
        guard !changingAutoLock else { return }
        changingAutoLock = true
        autoLockError = nil
        defer { changingAutoLock = false }
        do {
            if let enabled {
                autoLockOnDisconnect = try await store.rdService.setAutoLockOnDisconnect(enabled)
            } else {
                autoLockOnDisconnect = try await store.rdService.getAutoLockOnDisconnect()
            }
        } catch {
            autoLockError = "无法使用自动锁屏，请检查连接组件是否支持此设置后重试。"
            store.diagnostics.log(level: "WARN", category: "settings", error.localizedDescription)
        }
    }

    private func permissionRow(_ kind: MacPermissionKind) -> some View {
        let state = store.permissions.states[kind] ?? .unknown
        let granted = state.isEffectivelyGranted

        return MacSettingsRow(title: kind.title, subtitle: kind.subtitle) {
            HStack(spacing: CcSpace.s2) {
                if granted {
                    Label(state == .grantedViaAccessibility ? "已覆盖" : "已授权", systemImage: KfrIcon.checkCircle.rawValue)
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.successText)
                } else {
                    Label("未授权", systemImage: KfrIcon.warning.rawValue)
                        .font(CcType.footnote)
                        .foregroundStyle(CcPalette.warning)

                    Button("前往授权") {
                        store.permissions.requestOrOpenSettings(for: kind)
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                }
            }
        }
    }

    // MARK: - Tab 3: 串流

    private var localDisplayRefreshHz: Int {
        NSScreen.main?.maximumFramesPerSecond ?? 60
    }

    private var streamTab: some View {
        let loadWarning = StreamPreset.highLoadWarning(
            preset: store.settings.streamPreset,
            activeDisplay: nil,
            localPhysicalHz: localDisplayRefreshHz
        )

        return VStack(alignment: .leading, spacing: CcSpace.s4) {
            AssemblySettingsGroup(store: store)

            MacSettingsGroup(title: "画面") {
                MacSettingsRow(
                    title: "采集分辨率",
                    subtitle: "降低分辨率可减少带宽占用"
                ) {
                    Picker("采集分辨率", selection: $store.settings.captureResolution) {
                        ForEach(CaptureResolutionPreset.allCases) { preset in
                            Text(preset.displayName).tag(preset)
                        }
                    }
                    .labelsHidden()
                    .frame(width: 150)
                }

                MacFormDivider()

                MacSettingsRow(
                    title: "帧率与画质档位",
                    subtitle: "本机屏幕原生刷新率：\(localDisplayRefreshHz) Hz"
                ) {
                    Picker("帧率与画质档位", selection: Binding(
                        get: { store.settings.streamPreset },
                        set: { preset in selectStreamPreset(preset) }
                    )) {
                        ForEach(StreamPreset.allCases) { preset in
                            Text(preset.displayName).monospacedDigit().tag(preset)
                        }
                    }
                    .labelsHidden()
                    .frame(width: 190)
                }

                if let loadWarning {
                    MacFormDivider()
                    HStack(alignment: .top, spacing: CcSpace.s2) {
                        Image(systemName: KfrIcon.warning.rawValue)
                            .font(.system(size: 13))
                            .foregroundStyle(CcPalette.warning)
                        Text(loadWarning)
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, CcSpace.s3)
                    .padding(.vertical, CcSpace.s2)
                    .background(CcPalette.warningBg)
                }

                if let streamStatus {
                    MacFormDivider()
                    Label(
                        streamStatus.text,
                        systemImage: streamStatus.isError ? KfrIcon.warning.rawValue : KfrIcon.checkCircle.rawValue
                    )
                    .font(CcType.footnote)
                    .foregroundStyle(streamStatus.isError ? CcPalette.danger : CcPalette.successText)
                    .padding(.horizontal, CcSpace.s3)
                    .padding(.vertical, CcSpace.s2)
                }
            }

            MacSettingsGroup {
                DisclosureGroup(isExpanded: $showAdvancedStream) {
                    MacFormDivider()
                    MacSettingsRow(
                        title: "优先视频编码器",
                        subtitle: "默认自动选择可用硬件编码器"
                    ) {
                        Picker("优先视频编码器", selection: Binding(
                            get: { store.settings.preferredCodec },
                            set: { codec in selectPreferredCodec(codec) }
                        )) {
                            ForEach(PreferredVideoCodec.allCases) { codec in
                                Text(codec.displayName).tag(codec)
                            }
                        }
                        .labelsHidden()
                        .frame(width: 170)
                    }
                } label: {
                    Text("高级")
                        .font(CcType.bodyMedium)
                        .foregroundStyle(CcPalette.textPrimary)
                }
                .padding(.horizontal, CcSpace.s3)
                .padding(.vertical, CcSpace.s2)
            }

            AudioDeviceSettingsView(service: store.rdService)

            MacSettingsGroup(title: "硬件") {
                if let hw = store.diagnostics.hardwareProfile {
                    let codecs = [
                        hw.videoToolbox.h264HwDecode ? "H.264" : nil,
                        hw.videoToolbox.hevcHwDecode ? "H.265" : nil,
                        hw.videoToolbox.av1HwDecode ? "AV1" : nil,
                    ].compactMap { $0 }.joined(separator: " · ")

                    MacSettingsRow(
                        title: "硬件编解码",
                        subtitle: "\(codecs.isEmpty ? "软件回退" : "\(codecs) 可用") · \(hw.gpuName)"
                    ) {
                        Label("VideoToolbox", systemImage: KfrIcon.checkCircle.rawValue)
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.successText)
                    }
                } else {
                    MacSettingsRow(title: "硬件编解码", subtitle: "正在探测 VideoToolbox 支持情况") {
                        Button("刷新探测") {
                            Task { await store.diagnostics.refreshHardwareProfile(engineAbiVersion: store.engineAbiVersion) }
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                    }
                }
            }
        }
    }

    // MARK: - Tab 4: 键盘

    private var keyboardTab: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            MacSettingsGroup(title: "键盘映射") {
                MacSettingsRow(
                    title: "智能匹配目标系统",
                    subtitle: "按远端系统自动交换 Ctrl 与 ⌘ / Win"
                ) {
                    Toggle("智能匹配目标系统", isOn: $store.streamKeyboardSettings.smartMatch)
                        .labelsHidden()
                        .toggleStyle(.switch)
                }

                MacFormDivider()

                MacSettingsRow(title: "Ctrl 映射到") {
                    modifierPicker(selection: $store.streamKeyboardSettings.control)
                }
                .disabled(store.streamKeyboardSettings.smartMatch)
                .opacity(store.streamKeyboardSettings.smartMatch ? 0.5 : 1)

                MacFormDivider()

                MacSettingsRow(title: "⌘ / Win 映射到") {
                    modifierPicker(selection: $store.streamKeyboardSettings.command)
                }
                .disabled(store.streamKeyboardSettings.smartMatch)
                .opacity(store.streamKeyboardSettings.smartMatch ? 0.5 : 1)

                MacFormDivider()

                MacSettingsRow(title: "Alt / Option 映射到") {
                    modifierPicker(selection: $store.streamKeyboardSettings.alt)
                }
                .disabled(store.streamKeyboardSettings.smartMatch)
                .opacity(store.streamKeyboardSettings.smartMatch ? 0.5 : 1)
            }

            MacSettingsGroup(title: "快捷键") {
                MacSettingsRow(
                    title: "向远端透传系统快捷键",
                    subtitle: "例如 ⌘Tab / Alt+Tab、Win 键；关闭后由本机系统处理"
                ) {
                    Toggle("向远端透传系统快捷键", isOn: $store.streamKeyboardSettings.systemShortcutPassthrough)
                        .labelsHidden()
                        .toggleStyle(.switch)
                }
            }
        }
    }

    private func modifierPicker(selection: Binding<StreamModifier>) -> some View {
        Picker("", selection: selection) {
            ForEach(StreamModifier.allCases) { modifier in
                Text(modifier.rawValue).tag(modifier)
            }
        }
        .labelsHidden()
        .frame(width: 120)
    }

    // MARK: - Tab 5: 网络

    private var networkTab: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            MacSettingsGroup(title: "服务器") {
                MacSettingsRow(
                    title: "服务器地址 / 接入码",
                    subtitle: "输入服务器网址或单行 kfr:// 接入码，自动同步全部连接与打洞配置"
                ) {
                    HStack(spacing: CcSpace.s2) {
                        TextField("https://remote.example.test 或 kfr://...", text: $serverUrl)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 220)
                            .onSubmit { Task { await syncServerConfig() } }

                        Button("同步配置") {
                            Task { await syncServerConfig() }
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .primary))
                        .fixedSize(horizontal: true, vertical: false)
                        .disabled(networkBusy || serverUrl.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }

                if let networkStatus {
                    MacFormDivider()
                    Label(
                        networkStatus.text,
                        systemImage: networkStatus.isError ? KfrIcon.warning.rawValue : KfrIcon.checkCircle.rawValue
                    )
                    .font(CcType.footnote)
                    .foregroundStyle(networkStatus.isError ? CcPalette.danger : CcPalette.successText)
                    .padding(.horizontal, CcSpace.s3)
                    .padding(.vertical, CcSpace.s2)
                }
            }
            .disabled(networkBusy)

            MacSettingsGroup {
                DisclosureGroup(isExpanded: $showManualServerConfig) {
                    MacFormDivider()
                    MacSettingsRow(title: "ID 服务器") {
                        TextField("例如：id.example.test:21116", text: $serverConfig.idServer)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 240)
                    }
                    MacFormDivider()
                    MacSettingsRow(title: "中继服务器") {
                        TextField("例如：relay.example.test:21117", text: $serverConfig.relayServer)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 240)
                    }
                    MacFormDivider()
                    MacSettingsRow(title: "API 服务器") {
                        TextField("例如：https://api.example.test", text: $serverConfig.apiServer)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 240)
                    }
                    MacFormDivider()
                    MacSettingsRow(title: "公钥 Key") {
                        TextField("id_ed25519.pub 内容", text: $serverConfig.key)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 240)
                    }
                    MacFormDivider()
                    MacSettingsRow(
                        title: "从剪贴板导入配置",
                        subtitle: "粘贴四项服务器配置后自动填入，请核对后保存"
                    ) {
                        HStack(spacing: CcSpace.s2) {
                            Button("一键粘贴") {
                                do {
                                    serverConfig = try RustDeskServerConfig.parse(
                                        NSPasteboard.general.string(forType: .string) ?? ""
                                    )
                                    networkStatus = (false, "已填入配置，请核对后保存。")
                                } catch {
                                    networkStatus = (true, error.localizedDescription)
                                }
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                            Button("保存") {
                                Task { await updateServerConfig(save: true) }
                            }
                            .buttonStyle(KfrActionButtonStyle(variant: .primary))
                        }
                    }
                } label: {
                    Text("高级手动配置（可选）")
                        .font(CcType.bodyMedium)
                        .foregroundStyle(CcPalette.textPrimary)
                }
                .padding(.horizontal, CcSpace.s3)
                .padding(.vertical, CcSpace.s2)
            }
            .disabled(networkBusy)
        }
        .task { await updateServerConfig(save: false) }
    }

    // MARK: - Tab 6: 诊断

    private var diagnosticsTab: some View {
        @Bindable var diag = store.diagnostics
        return VStack(alignment: .leading, spacing: CcSpace.s4) {
            MacSettingsGroup(title: "记录（默认关闭）") {
                MacSettingsRow(
                    title: "详细诊断日志",
                    subtitle: "自动隐藏密码、Token 与哈希；4 MB 滚动保存至 ~/Library/Logs/KenFutRemote/"
                ) {
                    Toggle("详细诊断日志", isOn: $diag.verboseLoggingEnabled)
                        .labelsHidden()
                        .toggleStyle(.switch)
                }

                MacFormDivider()

                MacSettingsRow(
                    title: "串流性能记录",
                    subtitle: "每秒 2 次采样：帧率、GPU 耗时、内存与卡顿原因"
                ) {
                    Toggle("串流性能记录", isOn: $diag.perfRecordingEnabled)
                        .labelsHidden()
                        .toggleStyle(.switch)
                }
            }

            MacSettingsGroup(title: "导出") {
                MacSettingsRow(
                    title: "导出脱敏诊断包",
                    subtitle: "包含日志、性能样本与硬件信息，不含任何凭据"
                ) {
                    HStack(spacing: CcSpace.s2) {
                        Button("清空缓冲") {
                            store.diagnostics.clearInMemoryBuffers()
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .secondary))

                        Button("导出…") {
                            Task { await exportDiagnostics() }
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .primary))
                        .disabled(exportingDiagnostics)
                    }
                }

                if let exported = store.diagnostics.lastExportedURL {
                    MacFormDivider()
                    Text("最近导出：\(exported.lastPathComponent)")
                        .font(CcType.captionMono)
                        .foregroundStyle(CcPalette.successText)
                        .padding(.horizontal, CcSpace.s3)
                        .padding(.vertical, CcSpace.s2)
                }
            }

            if !store.diagnostics.recentLogs.isEmpty {
                MacSettingsGroup(title: "最近日志（\(store.diagnostics.recentLogs.count) 条 · 性能样本 \(store.diagnostics.recentPerfSamples.count) 条）") {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(store.diagnostics.recentLogs.suffix(6)) { item in
                            HStack(alignment: .firstTextBaseline, spacing: 6) {
                                CcStatusDot(color: item.level == "ERROR" ? CcPalette.danger : CcPalette.textTertiary)
                                Text("\(item.level) · \(item.category) · \(item.message)")
                                    .font(CcType.captionMono)
                                    .foregroundStyle(CcPalette.textSecondary)
                                    .lineLimit(2)
                            }
                        }
                    }
                    .padding(CcSpace.s3)
                }
            }
        }
    }

    // MARK: - Tab 7: 关于

    private var aboutTab: some View {
        VStack(alignment: .leading, spacing: CcSpace.s4) {
            MacSettingsGroup {
                MacSettingsRow(
                    title: "KenFutRemote",
                    subtitle: "版本 \(appVersionString) · AGPL-3.0-only"
                ) {
                    Button(copiedVersion ? "已复制" : "复制版本信息") {
                        copyVersionInfo()
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                }

                MacFormDivider()

                MacSettingsRow(
                    title: "第三方许可",
                    subtitle: "Font Awesome Free、Lucide、RustDesk 协议组件等"
                ) {
                    Button("查看") {
                        showThirdPartyNotices = true
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                }
            }
        }
    }

    private var thirdPartyNoticesSheet: some View {
        VStack(alignment: .leading, spacing: CcSpace.s3) {
            Text("第三方开源许可说明")
                .font(CcType.title3)
                .foregroundStyle(CcPalette.textPrimary)

            ScrollView {
                Text("""
                KenFutRemote 以 GNU Affero General Public License v3.0 (AGPL-3.0-only) 许可发布。

                本应用使用了以下开源组件与图标资源：
                • Font Awesome Free (CC BY 4.0 / MIT) — 平台品牌矢量图标
                • Lucide Icons (ISC License) — 界面语义图标参考
                • RustDesk 核心协议桥接组件 (AGPL-3.0-only)
                • Apple SwiftUI / Metal / VideoToolbox 系统框架

                完整清单与许可证全文请参阅仓库根目录 THIRD_PARTY_NOTICES.md 与 LICENSE 文件。
                """)
                .font(CcType.footnote)
                .foregroundStyle(CcPalette.textSecondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
            }
            .frame(height: 180)

            HStack {
                Spacer()
                Button("关闭") { showThirdPartyNotices = false }
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(CcSpace.s5)
        .frame(width: 440)
    }

    // MARK: - Helpers

    private var appVersionString: String {
        let short = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let build = Bundle.main.infoDictionary?["CFBundleVersion"] as? String
        if let build, !build.isEmpty, build != short {
            return "\(short) (\(build))"
        }
        return short
    }

    private func copyVersionInfo() {
        let os = ProcessInfo.processInfo.operatingSystemVersionString
        let abi = store.engineAbiVersion.map { "ABI v\($0)" } ?? "未加载"
        let info = "KenFutRemote \(appVersionString) (AGPL-3.0-only)\nmacOS \(os)\nEngine: \(abi)"
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(info, forType: .string)
        copiedVersion = true
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.5))
            copiedVersion = false
        }
    }

    private func syncServerConfig() async {
        let trimmed = serverUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !networkBusy, !trimmed.isEmpty else { return }
        networkBusy = true
        defer { networkBusy = false }
        do {
            let reply = try await store.bootstrapServer(trimmed)
            serverConfig = reply.serverConfig
            if let version = reply.serverVersion, !version.isEmpty {
                networkStatus = (false, "已同步服务器配置（\(version)）。")
            } else {
                networkStatus = (false, "已同步服务器配置。")
            }
        } catch {
            networkStatus = (true, error.localizedDescription)
        }
    }

    private func selectStreamPreset(_ preset: StreamPreset) {
        streamStatus = nil
        Task {
            do {
                _ = try await store.applyStreamPreset(preset)
            } catch {
                streamStatus = (true, error.localizedDescription)
            }
        }
    }

    private func selectPreferredCodec(_ codec: PreferredVideoCodec) {
        streamStatus = nil
        Task {
            do {
                _ = try await store.applyPreferredCodec(codec)
            } catch {
                streamStatus = (true, error.localizedDescription)
            }
        }
    }

    private func updateLaunchAtLogin(_ requestedValue: Bool? = nil) async {
        guard !changingLaunchAtLogin else { return }
        changingLaunchAtLogin = true
        let (enabled, message): (Bool, String?) = await Task.detached(priority: .userInitiated) {
            let service = SMAppService.mainApp
            var message: String?
            do {
                if let requestedValue {
                    if requestedValue {
                        try service.register()
                    } else {
                        try service.unregister()
                    }
                }
            } catch {
                message = error.localizedDescription
            }
            let status = service.status
            if message == nil, status == .requiresApproval {
                message = "请在系统设置的登录项中允许 KenFutRemote。"
            }
            return (status == .enabled, message)
        }.value
        launchAtLogin = enabled
        launchStatus = message
        changingLaunchAtLogin = false
    }

    private func exportDiagnostics() async {
        guard !exportingDiagnostics else { return }
        exportingDiagnostics = true
        defer { exportingDiagnostics = false }
        do {
            let url = try await store.diagnostics.exportDiagnosticBundle(
                permissions: store.permissions, engineAbiVersion: store.engineAbiVersion
            )
            NSWorkspace.shared.activateFileViewerSelecting([url])
        } catch {
            store.alertMessage = "导出诊断包失败：\(error.localizedDescription)"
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
                if serverUrl.isEmpty && !serverConfig.apiServer.isEmpty {
                    serverUrl = serverConfig.apiServer
                }
                networkStatus = nil
            }
        } catch {
            networkStatus = (true, error.localizedDescription)
        }
    }
}

private struct AudioDeviceSettingsView: View {
    let service: KfrRdService
    @State private var devices: KfrRdAudioDeviceList?
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        Group {
            if let devices, !devices.devices.isEmpty {
                MacSettingsGroup(title: "音频") {
                    MacSettingsRow(title: "音频设备", subtitle: errorMessage) {
                        Picker("音频设备", selection: Binding(
                            get: { self.devices?.selected ?? devices.selected },
                            set: { id in Task { await selectDevice(id) } }
                        )) {
                            if !devices.devices.contains(where: { $0.id == devices.selected }) {
                                Text("当前设备不可用").tag(devices.selected)
                            }
                            ForEach(devices.devices) { device in
                                Text(device.name).tag(device.id)
                            }
                        }
                        .labelsHidden()
                        .frame(width: 220)
                        .disabled(saving)
                    }
                }
            }
        }
        .task {
            do {
                devices = try await service.perform { try $0.listAudioDevices() }
            } catch {
                // 连接组件尚未就绪时，隐藏音频设备选择。
                devices = nil
            }
        }
    }

    private func selectDevice(_ id: String) async {
        guard !saving, id != devices?.selected else { return }
        saving = true
        errorMessage = nil
        defer { saving = false }
        do {
            let selected = try await service.perform { try $0.setAudioDevice(id) }
            devices?.selected = selected
        } catch {
            errorMessage = error.localizedDescription
        }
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
