// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 独立设置窗口（7 页签 + macOS 系统设置风格玻璃侧栏与搜索 + 圆角分组表单），遵循 docs/design/kfr-design-pages.html #settings 规范。

import AppKit
import ServiceManagement
import SwiftUI

struct SettingsSearchItem: Identifiable, Equatable, Sendable {
    let id: String
    let tab: SettingsTab
    let group: String
    let title: String
    let keywords: String

    var breadcrumb: String {
        group.isEmpty ? tab.rawValue : "\(tab.rawValue) › \(group)"
    }
}

enum SettingsSearchIndex {
    static let allItems: [SettingsSearchItem] = [
        SettingsSearchItem(id: "general.login", tab: .general, group: "启动", title: "开机自动启动", keywords: "登录 后台 自启 启动"),
        SettingsSearchItem(id: "general.appearance", tab: .general, group: "外观", title: "外观", keywords: "深色 浅色 跟随系统 主题"),
        SettingsSearchItem(id: "general.sleep", tab: .general, group: "电源", title: "防止本机休眠", keywords: "唤醒 电源 休眠 接通电源"),
        SettingsSearchItem(id: "general.privacy", tab: .general, group: "被控", title: "被控时遮挡本机屏幕并静音", keywords: "隐私屏 黑屏 静音"),
        SettingsSearchItem(id: "general.onboarding", tab: .general, group: "被控", title: "权限设置引导", keywords: "首次启动 引导 屏幕录制 辅助功能 本地网络"),
        SettingsSearchItem(id: "security.assist", tab: .security, group: "访问权限", title: "允许他人远程协助", keywords: "协助 临时连接 入站"),
        SettingsSearchItem(id: "security.sameAccount", tab: .security, group: "访问权限", title: "允许同账号设备控制本机", keywords: "账号 免密 同账号"),
        SettingsSearchItem(id: "security.approveMode", tab: .security, group: "密码", title: "密码验证方式", keywords: "一次性密码 固定密码 验证"),
        SettingsSearchItem(id: "security.permanentPassword", tab: .security, group: "密码", title: "固定密码", keywords: "密码 无人值守 清除"),
        SettingsSearchItem(id: "security.autoLock", tab: .security, group: "连接", title: "断开连接时自动锁屏", keywords: "锁屏 安全 断开"),
        SettingsSearchItem(id: "security.permissions", tab: .security, group: "系统权限", title: "屏幕录制、辅助功能与本地网络权限", keywords: "权限 授权 录屏 输入监控 完全磁盘访问 签名"),
        SettingsSearchItem(id: "stream.engine", tab: .stream, group: "连接引擎", title: "优先引擎与高清串流宿主", keywords: "引擎 高刷直连模式 智能组网 高清串流宿主 组件初始化"),
        SettingsSearchItem(id: "stream.resolution", tab: .stream, group: "画面", title: "采集分辨率", keywords: "分辨率 带宽 画面"),
        SettingsSearchItem(id: "stream.preset", tab: .stream, group: "画面", title: "帧率与画质档位", keywords: "帧率 画质 码率 60 144 240"),
        SettingsSearchItem(id: "stream.virtualDisplay", tab: .stream, group: "虚拟显示器", title: "虚拟显示器", keywords: "虚拟屏 虚拟显示器 无头 假显示器 分辨率 Retina 4K 1080p 2K"),
        SettingsSearchItem(id: "stream.codec", tab: .stream, group: "高级", title: "优先视频编码器", keywords: "编码器 H.264 H.265 HEVC AV1"),
        SettingsSearchItem(id: "stream.audio", tab: .stream, group: "音频", title: "音频设备", keywords: "声音 扬声器 麦克风 音频"),
        SettingsSearchItem(id: "stream.hardware", tab: .stream, group: "硬件", title: "硬件编解码", keywords: "VideoToolbox GPU 硬件"),
        SettingsSearchItem(id: "keyboard.smart", tab: .keyboard, group: "键盘映射", title: "智能匹配目标系统", keywords: "Ctrl Command Win Alt Option 映射"),
        SettingsSearchItem(id: "keyboard.passthrough", tab: .keyboard, group: "快捷键", title: "向远端透传系统快捷键", keywords: "快捷键 Alt+Tab Cmd+Tab 透传"),
        SettingsSearchItem(id: "network.bootstrap", tab: .network, group: "服务器", title: "服务器地址 / 接入码", keywords: "服务器 接入码 同步 kfr://"),
        SettingsSearchItem(id: "network.manual", tab: .network, group: "高级手动配置", title: "ID 服务器、中继服务器与服务端公钥", keywords: "ID 中继 API 公钥 Key 剪贴板导入"),
        SettingsSearchItem(id: "diagnostics.networkDoctor", tab: .diagnostics, group: "网络与链路体检", title: "网络与链路体检", keywords: "体检 网络 链路 延迟 中继 直连 IPv6 USB 虚拟组网"),
        SettingsSearchItem(id: "diagnostics.logs", tab: .diagnostics, group: "记录", title: "详细诊断日志与串流性能记录", keywords: "日志 性能 采样 卡顿"),
        SettingsSearchItem(id: "diagnostics.export", tab: .diagnostics, group: "导出", title: "导出脱敏诊断包", keywords: "诊断包 导出 清空缓冲"),
        SettingsSearchItem(id: "about.update", tab: .about, group: "软件更新", title: "检查软件更新", keywords: "更新 新版本 下载 升级 Release"),
        SettingsSearchItem(id: "about.version", tab: .about, group: "关于", title: "KenFutRemote 版本与第三方许可", keywords: "版本 许可 开源 AGPL"),
    ]

    static func search(_ rawQuery: String) -> [SettingsSearchItem] {
        let query = rawQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return [] }
        let terms = query.lowercased().split(whereSeparator: \.isWhitespace).map(String.init)
        return allItems.filter { item in
            let haystack = "\(item.tab.rawValue) \(item.group) \(item.title) \(item.keywords)".lowercased()
            return terms.allSatisfy { haystack.contains($0) }
        }
    }
}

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
    @AppStorage("kfr.onboardingCompleted") private var onboardingCompleted = false

    @State private var searchQuery = ""
    @State private var showPermissionOnboarding = false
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

    private var trimmedSearchQuery: String {
        searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var searchResults: [SettingsSearchItem] {
        SettingsSearchIndex.search(trimmedSearchQuery)
    }

    private var sidebarSelection: Binding<SettingsTab?> {
        Binding(
            get: { store.settingsTab },
            set: { tab in
                guard let tab else { return }
                store.settingsTab = tab
                if !searchQuery.isEmpty { searchQuery = "" }
            }
        )
    }

    var body: some View {
        NavigationSplitView {
            List(SettingsTab.allCases, selection: sidebarSelection) { tab in
                settingsSidebarRow(tab)
                    .tag(tab)
            }
            .listStyle(.sidebar)
            .navigationSplitViewColumnWidth(min: 185, ideal: 205, max: 230)
        } detail: {
            ScrollView {
                VStack(alignment: .leading, spacing: CcSpace.s4) {
                    Text(trimmedSearchQuery.isEmpty ? store.settingsTab.rawValue : "搜索结果 · \(searchResults.count) 项")
                        .font(CcType.title2)
                        .foregroundStyle(CcPalette.textPrimary)

                    if !trimmedSearchQuery.isEmpty {
                        searchResultsView
                    } else {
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
                }
                .padding(.horizontal, CcSpace.s5)
                .padding(.top, 18)
                .padding(.bottom, 22)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(CcPalette.bgContent)
        }
        .navigationSplitViewStyle(.balanced)
        .searchable(text: $searchQuery, placement: .sidebar, prompt: "搜索设置项")
        .frame(width: 780, height: 580)
        .task {
            await updateLaunchAtLogin()
            await store.diagnostics.refreshHardwareProfile(engineAbiVersion: store.engineAbiVersion)
        }
        .onExitCommand {
            if !searchQuery.isEmpty {
                searchQuery = ""
            } else {
                NSApp.keyWindow?.performClose(nil)
            }
        }
        .sheet(isPresented: $showThirdPartyNotices) {
            thirdPartyNoticesSheet
        }
        .sheet(isPresented: $showPermissionOnboarding) {
            PermissionOnboardingView(permissions: store.permissions) {
                onboardingCompleted = true
                showPermissionOnboarding = false
            }
        }
    }

    // MARK: - macOS System Settings Sidebar & Search Results

    private func settingsSidebarRow(_ tab: SettingsTab) -> some View {
        let isSelected = store.settingsTab == tab && trimmedSearchQuery.isEmpty
        return HStack(spacing: 8) {
            Image(systemName: tab.symbolName)
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(isSelected ? .white : CcPalette.textSecondary)
                .frame(width: 22, height: 22)
                .background(
                    isSelected ? CcPalette.accent : CcPalette.bgSubtle,
                    in: .rect(cornerRadius: 6)
                )
                .accessibilityHidden(true)

            Text(tab.rawValue)
                .font(CcType.body)
                .foregroundStyle(CcPalette.textPrimary)

            Spacer(minLength: 4)

            if tab == .security && store.permissions.missingHostPermissionsCount > 0 {
                CcStatusDot(color: CcPalette.warning)
            }
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private var searchResultsView: some View {
        if searchResults.isEmpty {
            VStack(spacing: CcSpace.s2) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 24, weight: .light))
                    .foregroundStyle(CcPalette.textTertiary)
                Text("没有找到与「\(trimmedSearchQuery)」相关的设置")
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.textSecondary)
            }
            .frame(maxWidth: .infinity)
            .padding(.top, 64)
        } else {
            MacSettingsGroup {
                ForEach(Array(searchResults.enumerated()), id: \.element.id) { index, item in
                    if index > 0 { MacFormDivider() }
                    Button {
                        store.settingsTab = item.tab
                        searchQuery = ""
                    } label: {
                        HStack(spacing: CcSpace.s3) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(item.title)
                                    .font(CcType.body)
                                    .foregroundStyle(CcPalette.textPrimary)
                                Text(item.breadcrumb)
                                    .font(.system(size: 11))
                                    .foregroundStyle(CcPalette.textSecondary)
                            }
                            Spacer(minLength: CcSpace.s2)
                            Image(systemName: KfrIcon.chevronRight.rawValue)
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(CcPalette.textTertiary)
                        }
                        .padding(.horizontal, CcSpace.s3)
                        .padding(.vertical, CcSpace.s2)
                        .frame(minHeight: 42)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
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
                    .frame(width: 200)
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

                MacFormDivider()

                MacSettingsRow(
                    title: "权限设置引导",
                    subtitle: "检查屏幕录制、辅助功能与本地网络授权状态"
                ) {
                    Button("打开引导") {
                        showPermissionOnboarding = true
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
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

            VirtualDisplaySettingsGroup(controller: store.virtualDisplay)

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
                        TextField("服务端公钥", text: $serverConfig.key)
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
            NetworkDoctorSettingsGroup(service: store.rdService)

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
            AppUpdateSettingsGroup(checker: store.updateChecker)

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
                • ClawTank (Apache-2.0) 与 DeskPad (MIT) — macOS 虚拟显示器适配参考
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

private struct VirtualDisplaySettingsGroup: View {
    @Bindable var controller: MacVirtualDisplayController

    private var statusSubtitle: String {
        if !controller.isAvailable {
            return "当前 macOS 版本不支持原生虚拟显示器"
        }
        if controller.isUpdating {
            return "正在调整虚拟显示器…"
        }
        if controller.isActive, let preset = controller.activePreset {
            return "已启用 · \(preset.displayName)"
        }
        return "无外接显示器或锁屏时提供独立虚拟桌面"
    }

    var body: some View {
        MacSettingsGroup(title: "虚拟显示器") {
            MacSettingsRow(title: "启用虚拟显示器", subtitle: statusSubtitle) {
                HStack(spacing: CcSpace.s2) {
                    if controller.isUpdating {
                        ProgressView().controlSize(.small)
                    }
                    Toggle("启用虚拟显示器", isOn: Binding(
                        get: { controller.isActive },
                        set: { enabled in
                            if enabled {
                                Task { await controller.createOrResize(preset: controller.preferredPreset) }
                            } else {
                                controller.destroy()
                            }
                        }
                    ))
                    .labelsHidden()
                    .toggleStyle(.switch)
                    .disabled(!controller.isAvailable || controller.isUpdating)
                }
            }

            MacFormDivider()

            MacSettingsRow(title: "分辨率预设", subtitle: "开启状态下切换预设会立即生效") {
                Picker("分辨率预设", selection: Binding(
                    get: { controller.activePreset ?? controller.preferredPreset },
                    set: { preset in
                        controller.preferredPreset = preset
                        if controller.isActive {
                            Task { await controller.createOrResize(preset: preset) }
                        }
                    }
                )) {
                    ForEach(VirtualDisplayPreset.allCases) { preset in
                        Text(preset.displayName).monospacedDigit().tag(preset)
                    }
                }
                .labelsHidden()
                .frame(width: 205)
                .disabled(!controller.isAvailable || controller.isUpdating)
            }

            if let error = controller.lastError {
                MacFormDivider()
                Label(error, systemImage: KfrIcon.warning.rawValue)
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.danger)
                    .padding(.horizontal, CcSpace.s3)
                    .padding(.vertical, CcSpace.s2)
            }
        }
    }
}

private struct NetworkDoctorSettingsGroup: View {
    let service: KfrRdService
    @State private var report: NetworkDiagnosisReport?
    @State private var running = false
    @State private var errorMessage: String?

    private var headerSubtitle: String {
        if running { return "正在检测控制服务、穿透链路与中继延迟…" }
        if let report, report.checkedAtUnixMs > 0 {
            let date = Date(timeIntervalSince1970: Double(report.checkedAtUnixMs) / 1000.0)
            let formatted = date.formatted(date: .omitted, time: .shortened)
            return "最近体检：\(formatted)"
        }
        return "一键检查控制服务、网络穿透、中继延迟与可用直连路径"
    }

    var body: some View {
        MacSettingsGroup(title: "网络与链路体检") {
            MacSettingsRow(title: "一键网络体检", subtitle: headerSubtitle) {
                HStack(spacing: CcSpace.s2) {
                    if running {
                        ProgressView().controlSize(.small)
                    }
                    Button(running ? "体检中…" : (report == nil ? "开始体检" : "重新体检")) {
                        Task { await runDoctor() }
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .primary))
                    .disabled(running)
                }
            }

            if let errorMessage {
                MacFormDivider()
                Label(errorMessage, systemImage: KfrIcon.warning.rawValue)
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.danger)
                    .padding(.horizontal, CcSpace.s3)
                    .padding(.vertical, CcSpace.s2)
            }

            if let report {
                MacFormDivider()
                probeRow(title: "控制服务", probe: report.api)
                MacFormDivider()
                probeRow(title: "网络穿透", probe: report.stun)
                MacFormDivider()
                probeRow(title: "高速中继", probe: report.udpRelay)
                MacFormDivider()
                probeRow(title: "HTTPS 隧道中继", probe: report.wsRelay)
                MacFormDivider()
                directPathsRow(report.directPaths, hostReady: report.hostReady)

                if !report.summary.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    MacFormDivider()
                    HStack(alignment: .top, spacing: CcSpace.s2) {
                        Image(systemName: KfrIcon.info.rawValue)
                            .font(.system(size: 13))
                            .foregroundStyle(CcPalette.accentText)
                            .accessibilityHidden(true)
                        Text(report.summary)
                            .font(CcType.footnote)
                            .foregroundStyle(CcPalette.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, CcSpace.s3)
                    .padding(.vertical, CcSpace.s2)
                }
            }
        }
    }

    private func probeRow(title: String, probe: NetworkDiagnosisReport.ProbeResult) -> some View {
        let dotColor: Color = if !probe.configured {
            CcPalette.textTertiary
        } else if probe.reachable {
            probe.isShallowProbeOnly ? CcPalette.warning : CcPalette.success
        } else {
            CcPalette.danger
        }
        let statusColor: Color = if !probe.configured {
            CcPalette.textSecondary
        } else if probe.reachable {
            probe.isShallowProbeOnly ? CcPalette.warning : CcPalette.successText
        } else {
            CcPalette.danger
        }
        let subtitleParts: [String] = [
            probe.reflexiveAddr.map { "公网映射：\($0)" },
            probe.detail.isEmpty ? nil : probe.detail,
        ].compactMap { $0 }

        return MacSettingsRow(title: title, subtitle: subtitleParts.isEmpty ? nil : subtitleParts.joined(separator: " · ")) {
            HStack(spacing: 6) {
                CcStatusDot(color: dotColor)
                Text(probe.statusLabel)
                    .font(CcType.footnoteMedium.monospacedDigit())
                    .foregroundStyle(statusColor)
            }
        }
    }

    private func directPathsRow(
        _ paths: NetworkDiagnosisReport.DirectPaths,
        hostReady: NetworkDiagnosisReport.HostReady
    ) -> some View {
        let meshActive = paths.tailscaleVip > 0 || hostReady.easytierRunning
        return MacSettingsRow(title: "可用直连路径") {
            HStack(spacing: 6) {
                pathBadge(label: "USB", count: paths.usbWired, active: paths.usbWired > 0)
                pathBadge(label: "LAN", count: paths.lanV4, active: paths.lanV4 > 0)
                pathBadge(label: "IPv6", count: paths.globalIpv6, active: paths.globalIpv6 > 0)
                pathBadge(label: "虚拟组网", count: paths.tailscaleVip, active: meshActive)
            }
        }
    }

    private func pathBadge(label: String, count: Int, active: Bool) -> some View {
        let text = count > 0 ? "\(label) \(count)" : label
        return HStack(spacing: 4) {
            CcStatusDot(color: active ? CcPalette.success : CcPalette.textTertiary)
            Text(text)
                .font(CcType.caption.monospacedDigit())
                .foregroundStyle(active ? CcPalette.successText : CcPalette.textTertiary)
        }
        .padding(.horizontal, 8)
        .frame(height: 22)
        .background(active ? CcPalette.successBg : CcPalette.bgSubtle, in: Capsule())
    }

    private func runDoctor() async {
        guard !running else { return }
        running = true
        errorMessage = nil
        defer { running = false }
        do {
            report = try await service.diagnoseNetwork()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

private struct AppUpdateSettingsGroup: View {
    let checker: AppUpdateChecker

    private var formattedCurrentVersion: String {
        checker.currentVersion.hasPrefix("v") || checker.currentVersion.hasPrefix("V")
            ? checker.currentVersion
            : "v\(checker.currentVersion)"
    }

    private var statusSubtitle: String {
        switch checker.status {
        case .idle:
            if let last = checker.lastCheckedAt {
                return "当前版本 \(formattedCurrentVersion) · 上次检查：\(last.formatted(date: .abbreviated, time: .shortened))"
            }
            return "当前版本 \(formattedCurrentVersion) · 每 24 小时自动静默检查"
        case .checking:
            return "正在检查最新版本…"
        case .upToDate(let latest):
            return "当前版本 \(formattedCurrentVersion) 已是最新（最新：\(latest)）"
        case .updateAvailable(let info):
            return "当前版本 \(formattedCurrentVersion) → 发现新版本 \(info.version)"
        case .failed:
            return "当前版本 \(formattedCurrentVersion)"
        }
    }

    var body: some View {
        MacSettingsGroup(title: "软件更新") {
            MacSettingsRow(title: "版本更新", subtitle: statusSubtitle) {
                HStack(spacing: CcSpace.s2) {
                    if checker.isChecking {
                        ProgressView().controlSize(.small)
                    }
                    Button(checker.isChecking ? "检查中…" : "检查更新") {
                        Task { await checker.checkNow() }
                    }
                    .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                    .disabled(checker.isChecking)
                }
            }

            if case .updateAvailable(let info) = checker.status {
                MacFormDivider()
                VStack(alignment: .leading, spacing: CcSpace.s2) {
                    HStack {
                        Label("新版本 \(info.version) 可用", systemImage: KfrIcon.checkCircle.rawValue)
                            .font(CcType.bodyMedium)
                            .foregroundStyle(CcPalette.successText)
                        Spacer()
                        Button("前往下载") {
                            checker.openDownloadPage()
                        }
                        .buttonStyle(KfrActionButtonStyle(variant: .primary))
                    }

                    if !info.releaseNotes.isEmpty {
                        ScrollView {
                            Text(info.releaseNotes)
                                .font(CcType.footnote)
                                .foregroundStyle(CcPalette.textSecondary)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .textSelection(.enabled)
                        }
                        .frame(maxHeight: 110)
                    }
                }
                .padding(.horizontal, CcSpace.s3)
                .padding(.vertical, CcSpace.s2)
            } else if case .failed(let message) = checker.status {
                MacFormDivider()
                Label(message, systemImage: KfrIcon.warning.rawValue)
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.danger)
                    .padding(.horizontal, CcSpace.s3)
                    .padding(.vertical, CcSpace.s2)
            }
        }
    }
}
