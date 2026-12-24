// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import AppKit
import SwiftUI

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    static let mainWindowIdentifier = NSUserInterfaceItemIdentifier("KenFutRemote.main")
    let store = AppStore()
    private let serviceHost = MacSystemServiceHost()
    private let incomingApproval = IncomingRequestPresenter()
    var openMainWindow: OpenWindowAction?

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
        serviceHost.startPowerMonitoring()
        store.onSleepPreventionChanged = { [weak self] mode, hasActiveSession in
            self?.serviceHost.updateSleepPrevention(mode, hasActiveSession: hasActiveSession)
        }
        serviceHost.updateSleepPrevention(store.sleepPreventionMode, hasActiveSession: store.hasActiveSession)
        incomingApproval.configureNotifications()
        store.onIncomingRequestsChanged = { [weak self] previous in
            guard let self else { return }
            incomingApproval.update(store: store, previous: previous)
        }
        Task { await store.bootstrap() }
        Task { await serviceHost.refreshServiceStatus() }
        Task { await store.updateChecker.checkIfDue() }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        guard let openMainWindow else { return true }
        showMainWindow(using: openMainWindow)
        return false
    }

    func showMainWindow(using openWindow: OpenWindowAction) {
        if let window = NSApp.windows.first(where: {
            $0.identifier == Self.mainWindowIdentifier && ($0.isVisible || $0.isMiniaturized)
        }) {
            if window.isMiniaturized { window.deminiaturize(nil) }
            window.makeKeyAndOrderFront(nil)
        } else {
            openWindow(id: "main")
        }
        NSApp.activate()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        store.onSleepPreventionChanged = nil
        store.virtualDisplay.destroy()
        serviceHost.stopPowerMonitoring()
        Task {
            await store.shutdownForExit()
            await serviceHost.waitForPowerUpdates()
            await store.privacyScreen.waitForAudioRestore()
            sender.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }

    var systemServiceHost: MacSystemServiceHost { serviceHost }
}

@main
struct KenFutRemoteApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @AppStorage("kfr.appearance") private var appearanceRaw: String = KfrAppearanceMode.system.rawValue

    private var store: AppStore { appDelegate.store }

    private var preferredScheme: ColorScheme? {
        KfrAppearanceMode(rawValue: appearanceRaw)?.colorScheme
    }

    var body: some Scene {
        Window("KenFutRemote", id: "main") {
            MainSidebarView(store: store) { appDelegate.openMainWindow = $0 }
                .frame(minWidth: 880, minHeight: 560)
                .background(WindowChromeConfigurator(identifier: AppDelegate.mainWindowIdentifier))
                .preferredColorScheme(preferredScheme)
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1020, height: 660)

        Settings {
            SettingsSheetView(store: store)
                .background(WindowChromeConfigurator())
                .preferredColorScheme(preferredScheme)
        }

        // Independent streaming window backed by a dedicated off-main-thread CAMetalLayer.
        WindowGroup("远控画面", id: "stream-session", for: String.self) { $sessionId in
            if let id = sessionId, let session = store.activeSessionsById[id],
               let input = store.streamInputs[id] {
                if let target = session.rdTarget, target.mode == .terminal {
                    TerminalSessionView(service: store.rdService, peerId: session.device.id,
                                        peerName: session.device.displayName, cachedPassword: target.password)
                        .onDisappear { store.disconnect(sessionId: id) }
                        .preferredColorScheme(preferredScheme)
                } else if let target = session.rdTarget, target.mode == .fileTransfer {
                    FileTransferSessionView(service: store.rdService, device: session.device, password: target.password)
                        .onDisappear { store.disconnect(sessionId: id) }
                        .preferredColorScheme(preferredScheme)
                } else {
                    StreamSessionWindowHost(session: session, input: input, store: store)
                        .frame(minWidth: 960, minHeight: 540)
                        .preferredColorScheme(preferredScheme)
                }
            } else {
                EndedStreamWindowAutoDismissView()
            }
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1280, height: 760)

        MenuBarExtra("KenFutRemote", systemImage: "display") {
            MenuBarStatusContent(appDelegate: appDelegate)
        }
    }
}

private struct MenuBarStatusContent: View {
    let appDelegate: AppDelegate
    @Environment(\.openWindow) private var openWindow
    @Environment(\.openSettings) private var openSettings

    var body: some View {
        let store = appDelegate.store
        let serviceHost = appDelegate.systemServiceHost
        let virtualDisplay = store.virtualDisplay
        let quickDevices = store.menuBarQuickConnectDevices
        let localId = store.rdIdentity.flatMap { $0.deviceId.isEmpty ? nil : $0.displayDeviceId } ?? "正在初始化…"
        Text("本机 ID：\(localId)")
        Text(store.incomingControllers.isEmpty ? "状态：后台在线待命" : "状态：正在被 \(store.incomingControllers.count) 台设备控制")

        Divider()
        Section("快速连接") {
            if quickDevices.isEmpty {
                Text("暂无在线或收藏设备")
            } else {
                ForEach(quickDevices) { device in
                    Button(Self.quickConnectTitle(for: device)) {
                        let session = store.connect(device: device, mode: .control)
                        openWindow(id: "stream-session", value: session.id)
                        NSApp.activate()
                    }
                }
            }
        }

        if virtualDisplay.isAvailable {
            Divider()
            if virtualDisplay.isActive, let preset = virtualDisplay.activePreset {
                Button("关闭虚拟显示器（\(preset.shortLabel)）") {
                    virtualDisplay.destroy()
                }
                .disabled(virtualDisplay.isUpdating)
            } else {
                Button("开启虚拟显示器（\(virtualDisplay.preferredPreset.shortLabel)）") {
                    Task { await virtualDisplay.createOrResize(preset: virtualDisplay.preferredPreset) }
                }
                .disabled(virtualDisplay.isUpdating)
            }
        }

        Divider()
        Button("打开主界面") {
            appDelegate.showMainWindow(using: openWindow)
        }
        Button("设置…") {
            store.openSettings(tab: .general) { openSettings() }
        }
        if serviceHost.bundledServicePath != nil {
            Divider()
            if serviceHost.isBackgroundDaemonInstalled {
                let daemonState = serviceHost.hasDaemonBinaryDrift
                    ? "需更新"
                    : (serviceHost.isBackgroundDaemonRunning ? "运行中" : "已停止")
                Text("后台服务：\(daemonState)")
                if serviceHost.hasDaemonBinaryDrift {
                    Button("更新后台系统服务") {
                        Task {
                            if let message = await serviceHost.runServiceAction(install: true) {
                                appDelegate.showMainWindow(using: openWindow)
                                store.alertMessage = message
                            }
                        }
                    }
                    .disabled(serviceHost.isServiceActionRunning)
                }
                Button("卸载后台系统服务") {
                    Task {
                        if let message = await serviceHost.runServiceAction(install: false) {
                            appDelegate.showMainWindow(using: openWindow)
                            store.alertMessage = message
                        }
                    }
                }
                .disabled(serviceHost.isServiceActionRunning)
            } else {
                Button("安装后台系统服务") {
                    Task {
                        if let message = await serviceHost.runServiceAction(install: true) {
                            appDelegate.showMainWindow(using: openWindow)
                            store.alertMessage = message
                        }
                    }
                }
                .disabled(serviceHost.isServiceActionRunning)
            }
        }
        Divider()
        Button("退出 KenFutRemote") {
            NSApp.terminate(nil)
        }
        .keyboardShortcut("q")
    }

    private static func quickConnectTitle(for device: DeviceItem) -> String {
        let prefix = device.favorite == true ? "★ " : ""
        let status = device.isOnline ? "在线" : "离线"
        let rawName = device.cleanDisplayTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        let baseName = rawName.isEmpty ? (device.displayDeviceID ?? device.id) : rawName
        let limit = 18
        let displayName = baseName.count > limit ? String(baseName.prefix(limit - 1)) + "…" : baseName
        return "\(prefix)\(displayName) · \(status)"
    }
}

private struct EndedStreamWindowAutoDismissView: View {
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Color.clear
            .frame(width: 1, height: 1)
            .onAppear {
                dismiss()
            }
    }
}

private struct StreamSessionWindowHost: View {
    let session: ActiveStreamSession
    let input: StreamInputRouter
    let store: AppStore
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        @Bindable var store = store
        StreamSessionView(
            session: session,
            input: input,
            keyboardSettings: $store.streamKeyboardSettings,
            permissions: store.permissions,
            diagnostics: store.diagnostics,
            rdService: store.rdService,
            onRemoteResolution: { width, height in
                guard store.activeSessionsById[session.id] != nil else { return }
                store.updateRemoteResolution(peerId: session.device.id, width: width, height: height)
            },
            onPersistStreamPreset: { preset in
                var updated = store.settings
                updated.streamPreset = preset
                updated.targetFps = preset.targetFps
                store.settings = updated
            },
            onPersistTransportMode: { mode in
                var updated = store.settings
                updated.transportMode = mode
                store.settings = updated
            }
        ) {
            store.disconnect(sessionId: session.id)
            dismiss()
        }
    }
}

/// Narrow AppKit window configurator ensuring solid opaque rendering, standard `.normal` window
/// level, clean transparent titlebar integration, and zero unintended background-drag/click-through.
struct WindowChromeConfigurator: NSViewRepresentable {
    var identifier: NSUserInterfaceItemIdentifier?
    var onAttach: ((NSWindow) -> Void)?

    func makeNSView(context: Context) -> ChromeHostView {
        ChromeHostView(identifier: identifier, onAttach: onAttach)
    }

    func updateNSView(_ nsView: ChromeHostView, context: Context) {
        nsView.applyWindowChrome()
    }

    final class ChromeHostView: NSView {
        let windowIdentifier: NSUserInterfaceItemIdentifier?
        let onAttach: ((NSWindow) -> Void)?

        init(identifier: NSUserInterfaceItemIdentifier?, onAttach: ((NSWindow) -> Void)?) {
            windowIdentifier = identifier
            self.onAttach = onAttach
            super.init(frame: .zero)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { nil }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            applyWindowChrome()
        }

        func applyWindowChrome() {
            guard let window else { return }
            if let windowIdentifier { window.identifier = windowIdentifier }
            if !window.styleMask.contains(.fullSizeContentView) {
                window.styleMask.insert(.fullSizeContentView)
            }
            window.titleVisibility = .hidden
            window.titlebarAppearsTransparent = true
            window.titlebarSeparatorStyle = .none
            if windowIdentifier == AppDelegate.mainWindowIdentifier, window.toolbar != nil {
                // 不挂载空 NSToolbar，避免 macOS 26/27 标题栏容器遮挡自定义 52pt 顶栏按钮。
                window.toolbar = nil
            }
            window.isOpaque = true
            window.backgroundColor = .windowBackgroundColor
            window.isMovableByWindowBackground = false
            window.ignoresMouseEvents = false
            window.level = .normal
            window.sharingType = .readOnly
            onAttach?(window)
        }
    }
}

struct WindowDragRegion: NSViewRepresentable {
    func makeNSView(context: Context) -> DragView { DragView() }

    func updateNSView(_ nsView: DragView, context: Context) {}

    final class DragView: NSView {
        override var mouseDownCanMoveWindow: Bool { false }

        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

        override func mouseDown(with event: NSEvent) {
            window?.performDrag(with: event)
        }
    }
}
