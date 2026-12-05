// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Transactional macOS Privacy Screen overlay + CoreAudio output speaker mute with guaranteed restore
// on disconnect, sleep, session switch, screen change, or emergency local hotkey (Ctrl+Opt+Shift+P).

import AppKit
import Carbon.HIToolbox
import CoreAudio
import Foundation
import Observation

@MainActor
@Observable
public final class MacPrivacyScreenController {
    public private(set) var isActive: Bool = false
    public private(set) var isSpeakerMutedBySession: Bool = false
    public private(set) var activeOverlayWindowIDs: Set<CGWindowID> = []
    @ObservationIgnored
    public var onOverlayWindowIDsChanged: ((Set<CGWindowID>) -> Void)?

    @ObservationIgnored
    private var panels: [NSPanel] = []
    @ObservationIgnored
    private var localKeyMonitor: Any?
    @ObservationIgnored
    private var globalKeyMonitor: Any?
    @ObservationIgnored
    private var observers: [NSObjectProtocol] = []
    @ObservationIgnored
    private nonisolated(unsafe) var mutedAudioDevice: AudioDeviceID = kAudioObjectUnknown

    public init() {}

    deinit {
        // Safe teardown regardless of release thread: tear down AppKit panels on main thread,
        // and always attempt direct CoreAudio unmute if we muted the output device.
        let deviceToUnmute = mutedAudioDevice
        if Thread.isMainThread {
            MainActor.assumeIsolated {
                deactivate()
            }
        } else if deviceToUnmute != kAudioObjectUnknown {
            var muteAddr = AudioObjectPropertyAddress(
                mSelector: kAudioDevicePropertyMute,
                mScope: kAudioObjectPropertyScopeOutput,
                mElement: kAudioObjectPropertyElementMain
            )
            var unmute: UInt32 = 0
            let size = UInt32(MemoryLayout<UInt32>.size)
            _ = AudioObjectSetPropertyData(deviceToUnmute, &muteAddr, 0, nil, size, &unmute)
        }
    }

    /// Activates full-screen dark privacy masks on every attached screen and optionally mutes
    /// the local default audio output device. Always restorable via `deactivate()` or Ctrl+Opt+Shift+P.
    public func activate(muteLocalSpeaker: Bool = true) {
        guard !isActive else { return }
        let screens = NSScreen.screens
        guard !screens.isEmpty else { return }

        var createdPanels: [NSPanel] = []
        var ids: Set<CGWindowID> = []
        for screen in screens {
            let panel = NSPanel(
                contentRect: screen.frame,
                styleMask: [.borderless, .nonactivatingPanel],
                backing: .buffered,
                defer: false
            )
            panel.backgroundColor = .black
            panel.isOpaque = true
            panel.hasShadow = false
            panel.sharingType = .none
            panel.hidesOnDeactivate = false
            panel.ignoresMouseEvents = true
            // 使用 screenSaver 层级（1000）覆盖菜单栏、Dock 与悬浮窗，配合 sharingType = .none 避免进入远控采集。
            panel.level = .screenSaver
            panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .stationary]
            panel.setFrame(screen.frame, display: true)

            let label = NSTextField(labelWithString: "KenFutRemote 隐私保护已开启 · 本地按 Ctrl+Option+Shift+P 立即退出")
            label.textColor = NSColor.white.withAlphaComponent(0.35)
            label.font = NSFont.systemFont(ofSize: 13, weight: .medium)
            label.alignment = .center
            label.translatesAutoresizingMaskIntoConstraints = false
            if let content = panel.contentView {
                content.addSubview(label)
                NSLayoutConstraint.activate([
                    label.centerXAnchor.constraint(equalTo: content.centerXAnchor),
                    label.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -42),
                ])
            }

            panel.orderFrontRegardless()
            createdPanels.append(panel)
            if panel.windowNumber > 0 {
                ids.insert(CGWindowID(panel.windowNumber))
            }
        }

        panels = createdPanels
        activeOverlayWindowIDs = ids
        isActive = true
        onOverlayWindowIDsChanged?(ids)

        if muteLocalSpeaker {
            muteDefaultSpeakerIfUnmuted()
        }

        installSafetyEscapeMonitors()
    }

    /// Restores screen overlays, local audio mute state, and event monitors in reverse order.
    public func deactivate() {
        removeSafetyEscapeMonitors()

        if isSpeakerMutedBySession {
            restoreSpeakerMute()
        }

        for panel in panels {
            panel.orderOut(nil)
        }
        panels.removeAll()
        activeOverlayWindowIDs.removeAll()
        isActive = false
        onOverlayWindowIDsChanged?([])
    }

    // MARK: - Emergency Exit & Lifecycle Observers

    private func installSafetyEscapeMonitors() {
        let isEscapeChord: (NSEvent) -> Bool = { event in
            let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
            let required: NSEvent.ModifierFlags = [.control, .option, .shift]
            return Int(event.keyCode) == kVK_ANSI_P
                && mods.contains(required)
                && !mods.contains(.command)
        }

        localKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            if isEscapeChord(event) {
                Task { @MainActor [weak self] in self?.deactivate() }
                return nil
            }
            return event
        }

        globalKeyMonitor = NSEvent.addGlobalMonitorForEvents(matching: .keyDown) { [weak self] event in
            if isEscapeChord(event) {
                Task { @MainActor [weak self] in self?.deactivate() }
            }
        }

        let nc = NotificationCenter.default
        let ws = NSWorkspace.shared.notificationCenter
        let teardown: @Sendable (Notification) -> Void = { [weak self] _ in
            Task { @MainActor [weak self] in self?.deactivate() }
        }
        observers.append(nc.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main, using: teardown))
        observers.append(ws.addObserver(forName: NSWorkspace.willSleepNotification, object: nil, queue: .main, using: teardown))
        observers.append(ws.addObserver(forName: NSWorkspace.sessionDidResignActiveNotification, object: nil, queue: .main, using: teardown))
    }

    private func removeSafetyEscapeMonitors() {
        if let localKeyMonitor {
            NSEvent.removeMonitor(localKeyMonitor)
            self.localKeyMonitor = nil
        }
        if let globalKeyMonitor {
            NSEvent.removeMonitor(globalKeyMonitor)
            self.globalKeyMonitor = nil
        }
        for obs in observers {
            NotificationCenter.default.removeObserver(obs)
            NSWorkspace.shared.notificationCenter.removeObserver(obs)
        }
        observers.removeAll()
    }

    // MARK: - CoreAudio Default Output Mute / Restore

    private static var defaultOutputAddress = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyDefaultOutputDevice,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain
    )

    private static var muteAddress = AudioObjectPropertyAddress(
        mSelector: kAudioDevicePropertyMute,
        mScope: kAudioObjectPropertyScopeOutput,
        mElement: kAudioObjectPropertyElementMain
    )

    private func muteDefaultSpeakerIfUnmuted() {
        var device = AudioDeviceID(kAudioObjectUnknown)
        var size = UInt32(MemoryLayout<AudioDeviceID>.size)
        guard AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &Self.defaultOutputAddress,
            0, nil, &size, &device
        ) == noErr, device != kAudioObjectUnknown else { return }

        var settable: DarwinBoolean = false
        guard AudioObjectIsPropertySettable(device, &Self.muteAddress, &settable) == noErr,
              settable.boolValue else { return }

        var currentMute: UInt32 = 0
        var muteSize = UInt32(MemoryLayout<UInt32>.size)
        guard AudioObjectGetPropertyData(device, &Self.muteAddress, 0, nil, &muteSize, &currentMute) == noErr,
              currentMute == 0 else { return }

        var enableMute: UInt32 = 1
        if AudioObjectSetPropertyData(device, &Self.muteAddress, 0, nil, muteSize, &enableMute) == noErr {
            mutedAudioDevice = device
            isSpeakerMutedBySession = true
        }
    }

    private func restoreSpeakerMute() {
        guard mutedAudioDevice != kAudioObjectUnknown else {
            isSpeakerMutedBySession = false
            return
        }
        var unmute: UInt32 = 0
        let size = UInt32(MemoryLayout<UInt32>.size)
        if AudioObjectSetPropertyData(mutedAudioDevice, &Self.muteAddress, 0, nil, size, &unmute) == noErr {
            mutedAudioDevice = kAudioObjectUnknown
            isSpeakerMutedBySession = false
        }
    }
}
