// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import AppKit
import SwiftUI

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        onWillTerminate?()
        return .terminateNow
    }

    var onWillTerminate: (@MainActor () -> Void)?
}

@main
struct KenFutRemoteApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @State private var store: AppStore

    init() {
        let localMac = detectLocalMacDevice()
        let bridge = LocalKfrCoreBridge(localDevice: localMac)
        let initializedStore = AppStore(client: bridge)
        _store = State(initialValue: initializedStore)
    }

    var body: some Scene {
        WindowGroup("KenFutRemote") {
            MainSidebarView(store: store)
                .frame(minWidth: 880, minHeight: 560)
                .onAppear {
                    appDelegate.onWillTerminate = { [store] in
                        store.privacyScreen.deactivate()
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
        }
        .windowStyle(.hiddenTitleBar)
        .windowResizability(.contentSize)

        // Independent streaming window backed by a dedicated off-main-thread CAMetalLayer.
        WindowGroup("远控画面", id: "stream-session", for: String.self) { $sessionId in
            if let id = sessionId, let session = store.activeSessionsById[id] {
                StreamSessionWindowHost(session: session, store: store)
                    .frame(minWidth: 960, minHeight: 540)
            } else {
                ContentUnavailableView(
                    "会话已结束",
                    systemImage: "wifi.slash",
                    description: Text("请从主界面重新发起远控连接。")
                )
                .frame(width: 480, height: 300)
            }
        }
        .defaultSize(width: 1280, height: 760)
    }
}

private struct StreamSessionWindowHost: View {
    let session: ActiveStreamSession
    let store: AppStore
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        StreamSessionView(
            session: session,
            permissions: store.permissions,
            diagnostics: store.diagnostics,
            rustCore: store.rustCore
        ) {
            Task {
                await store.disconnect(sessionId: session.id)
                dismiss()
            }
        }
    }
}
