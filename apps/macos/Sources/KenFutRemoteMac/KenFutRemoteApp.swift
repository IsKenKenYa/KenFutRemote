// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import AppKit
import SwiftUI

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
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
                .background(WindowChromeConfigurator())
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
                .background(WindowChromeConfigurator(hidesWindowButtons: true))
        }
        .windowStyle(.hiddenTitleBar)
        .windowResizability(.contentSize)

        // Independent streaming window backed by a dedicated off-main-thread CAMetalLayer.
        WindowGroup("远控画面", id: "stream-session", for: String.self) { $sessionId in
            if let id = sessionId, let session = store.activeSessionsById[id],
               let input = store.streamInputs[id] {
                StreamSessionWindowHost(session: session, input: input, store: store)
                    .frame(minWidth: 960, minHeight: 540)
            } else {
                EndedStreamWindowAutoDismissView()
            }
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1280, height: 760)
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
            rustCore: store.rustCore,
            unifiedCore: store.unifiedCore,
            forceRelay: store.forceRelay,
            hasRelayAccount: store.signedInUser != nil,
            onRefreshSessionId: {
                await store.refreshRemoteSessionId(for: session.device)
            },
            onRequestRelayTicket: { sid in
                try await store.requestRelayFallbackTicket(for: session.device, sessionId: sid)
            }
        ) {
            Task {
                await store.disconnect(sessionId: session.id)
                dismiss()
            }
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
