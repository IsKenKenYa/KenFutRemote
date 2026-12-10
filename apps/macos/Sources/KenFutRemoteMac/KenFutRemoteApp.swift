// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import AppKit
import SwiftUI

final class AppDelegate: NSObject, NSApplicationDelegate {
    private let serviceHost = MacSystemServiceHost()

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
        serviceHost.beginPreventSleep()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            NSApp.windows.first { $0.canBecomeMain }?.makeKeyAndOrderFront(nil)
            NSApp.activate()
        }
        return true
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        serviceHost.endPreventSleep()
        onWillTerminate?()
        return .terminateNow
    }

    var onWillTerminate: (@MainActor () -> Void)?
    var systemServiceHost: MacSystemServiceHost { serviceHost }
}

@main
struct KenFutRemoteApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @State private var store: AppStore
    @AppStorage("kfr.appearance") private var appearanceRaw: String = KfrAppearanceMode.system.rawValue

    init() {
        _store = State(initialValue: AppStore())
    }

    private var preferredScheme: ColorScheme? {
        KfrAppearanceMode(rawValue: appearanceRaw)?.colorScheme
    }

    var body: some Scene {
        WindowGroup("KenFutRemote", id: "main") {
            MainSidebarView(store: store)
                .frame(minWidth: 880, minHeight: 560)
                .background(WindowChromeConfigurator())
                .preferredColorScheme(preferredScheme)
                .onAppear {
                    appDelegate.onWillTerminate = { [store] in
                        store.shutdownForExit()
                    }
                }
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1020, height: 660)
        .commands {
            CommandGroup(replacing: .appSettings) {
                Button("设置…") {
                    store.openSettings(tab: .general)
                }
                .keyboardShortcut(",", modifiers: .command)
            }
        }

        // Non-modal Preferences window so macOS System Settings' "Quit & Reopen"
        // (kAEQuitApplication / Cmd+Q) is never blocked by a window-modal sheet.
        Window("设置", id: "settings") {
            SettingsSheetView(store: store)
                .background(WindowChromeConfigurator())
                .preferredColorScheme(preferredScheme)
        }
        .windowStyle(.hiddenTitleBar)
        .windowResizability(.contentSize)

        // Independent streaming window backed by a dedicated off-main-thread CAMetalLayer.
        WindowGroup("远控画面", id: "stream-session", for: String.self) { $sessionId in
            if let id = sessionId, let session = store.activeSessionsById[id],
               let input = store.streamInputs[id] {
                StreamSessionWindowHost(session: session, input: input, store: store)
                    .frame(minWidth: 960, minHeight: 540)
                    .preferredColorScheme(preferredScheme)
            } else {
                EndedStreamWindowAutoDismissView()
            }
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1280, height: 760)

        MenuBarExtra("KenFutRemote", systemImage: "display") {
            MenuBarStatusContent(store: store, serviceHost: appDelegate.systemServiceHost)
        }
    }
}

private struct MenuBarStatusContent: View {
    let store: AppStore
    let serviceHost: MacSystemServiceHost
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        let localId = store.rdIdentity?.deviceId.isEmpty == false ? (store.rdIdentity?.deviceId ?? "") : "正在初始化…"
        Text("本机 ID：\(localId)")
        Text(store.incomingControllers.isEmpty ? "状态：后台在线待命" : "状态：正在被 \(store.incomingControllers.count) 台设备控制")
        Divider()
        Button("打开主界面") {
            if let mainWindow = NSApp.windows.first(where: { $0.canBecomeMain && $0.title != "设置" }) {
                mainWindow.makeKeyAndOrderFront(nil)
            } else {
                openWindow(id: "main")
            }
            NSApp.activate()
        }
        Button("设置…") {
            store.openSettings(tab: .general)
            openWindow(id: "settings")
            NSApp.activate()
        }
        if serviceHost.bundledServicePath != nil {
            Divider()
            if serviceHost.isBackgroundDaemonInstalled {
                Button("卸载后台系统服务") {
                    serviceHost.runServiceAction(install: false)
                }
            } else {
                Button("安装后台系统服务（支持锁屏/登录界面）") {
                    serviceHost.runServiceAction(install: true)
                }
            }
        }
        Divider()
        Button("退出 KenFutRemote") {
            NSApp.terminate(nil)
        }
        .keyboardShortcut("q")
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
            rdService: store.rdService
        ) {
            store.disconnect(sessionId: session.id)
            dismiss()
        }
    }
}

/// Narrow AppKit window configurator ensuring solid opaque rendering, standard `.normal` window
/// level, clean transparent titlebar integration, and zero unintended background-drag/click-through.
private struct WindowChromeConfigurator: NSViewRepresentable {
    var hidesWindowButtons = false

    func makeNSView(context: Context) -> ChromeHostView {
        let view = ChromeHostView()
        view.hidesWindowButtons = hidesWindowButtons
        return view
    }

    func updateNSView(_ nsView: ChromeHostView, context: Context) {
        nsView.applyWindowChrome()
    }

    final class ChromeHostView: NSView {
        var hidesWindowButtons = false

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            applyWindowChrome()
        }

        func applyWindowChrome() {
            guard let window else { return }
            if !window.styleMask.contains(.fullSizeContentView) {
                window.styleMask.insert(.fullSizeContentView)
            }
            window.titleVisibility = .hidden
            window.titlebarAppearsTransparent = true
            window.titlebarSeparatorStyle = .none
            window.isOpaque = true
            window.backgroundColor = .windowBackgroundColor
            window.isMovableByWindowBackground = false
            window.ignoresMouseEvents = false
            window.level = .normal
            window.sharingType = .readOnly
            if hidesWindowButtons {
                window.standardWindowButton(.closeButton)?.isHidden = true
                window.standardWindowButton(.miniaturizeButton)?.isHidden = true
                window.standardWindowButton(.zoomButton)?.isHidden = true
            }
        }
    }
}
