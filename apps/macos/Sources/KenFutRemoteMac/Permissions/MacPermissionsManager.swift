// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Real macOS TCC permission preflight, deep-links, and host-control hard interlock.

import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import Observation

public enum MacPermissionKind: String, CaseIterable, Identifiable, Sendable {
    case screenCapture
    case accessibility
    case inputMonitoring
    case fullDiskAccess

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .screenCapture: "录屏与系统录音"
        case .accessibility: "辅助功能（键鼠控制）"
        case .inputMonitoring: "输入监控（系统快捷键）"
        case .fullDiskAccess: "完全磁盘访问（文件传输）"
        }
    }

    public var subtitle: String {
        switch self {
        case .screenCapture: "被控端采集桌面画面与系统音频必需；未开启时禁止启用「允许本设备被控」。"
        case .accessibility: "被控端注入鼠标移动、点击与键盘事件必需。"
        case .inputMonitoring: "主控端捕获全局快捷键并透传到远端时使用；macOS 下开启辅助功能会自动覆盖放行此项。"
        case .fullDiskAccess: "M2 文件传输与延迟物化剪贴板免逐目录弹窗授权时使用（可选）。"
        }
    }

    public var isRequiredForHostControl: Bool {
        self == .screenCapture
    }

    public var systemSettingsURL: URL? {
        let anchor: String = switch self {
        case .screenCapture: "Privacy_ScreenCapture"
        case .accessibility: "Privacy_Accessibility"
        case .inputMonitoring: "Privacy_ListenEvent"
        case .fullDiskAccess: "Privacy_AllFiles"
        }
        return URL(string: "x-apple.systempreferences:com.apple.preference.security?\(anchor)")
    }
}

public enum PermissionGrantState: String, Sendable, Equatable {
    case granted
    /// macOS TCC treats Accessibility as a superset of ListenEvent (Input Monitoring),
    /// so `CGPreflightListenEventAccess()` returns true even when the app is not listed under Input Monitoring.
    case grantedViaAccessibility
    case denied
    case unknown

    public var isEffectivelyGranted: Bool {
        self == .granted || self == .grantedViaAccessibility
    }

    public var label: String {
        switch self {
        case .granted: "已开启"
        case .grantedViaAccessibility: "已放行（辅助功能覆盖）"
        case .denied: "未开启"
        case .unknown: "未知"
        }
    }
}

@MainActor
@Observable
public final class MacPermissionsManager {
    public private(set) var states: [MacPermissionKind: PermissionGrantState] = [
        .screenCapture: .unknown,
        .accessibility: .unknown,
        .inputMonitoring: .unknown,
        .fullDiskAccess: .unknown,
    ]

    /// True when launched as a `.app` bundle instead of a bare CLI binary (which inherits parent terminal TCC).
    public let isAppBundle: Bool = Bundle.main.bundleURL.pathExtension == "app"

    /// Hard interlock: host remote control toggle cannot stay ON without Screen Recording permission.
    public var allowHostControl: Bool = false {
        didSet {
            if allowHostControl && !isScreenCaptureGranted {
                allowHostControl = false
            }
        }
    }

    private nonisolated(unsafe) var accessibilityObserver: NSObjectProtocol?
    private nonisolated(unsafe) var appActiveObserver: NSObjectProtocol?

    public init() {
        refreshAllNoPrompt()

        accessibilityObserver = DistributedNotificationCenter.default().addObserver(
            forName: NSNotification.Name("com.apple.accessibility.api"),
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.refreshAllNoPrompt()
            }
        }

        appActiveObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didBecomeActiveNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.refreshAllNoPrompt()
            }
        }
    }

    deinit {
        if let accessibilityObserver {
            DistributedNotificationCenter.default().removeObserver(accessibilityObserver)
        }
        if let appActiveObserver {
            NotificationCenter.default.removeObserver(appActiveObserver)
        }
    }

    public var isScreenCaptureGranted: Bool {
        states[.screenCapture]?.isEffectivelyGranted == true
    }

    public var isAccessibilityGranted: Bool {
        states[.accessibility]?.isEffectivelyGranted == true
    }

    public var missingHostPermissionsCount: Int {
        [MacPermissionKind.screenCapture, .accessibility]
            .filter { states[$0]?.isEffectivelyGranted != true }
            .count
    }

    /// Silent real-time check without triggering any OS prompt.
    public func refreshAllNoPrompt() {
        let screenOk = CGPreflightScreenCaptureAccess()
        states[.screenCapture] = screenOk ? .granted : .denied

        let axOk = AXIsProcessTrusted()
        states[.accessibility] = axOk ? .granted : .denied

        let listenOk = CGPreflightListenEventAccess()
        if listenOk {
            // Avoid misleading users when Input Monitoring is empty in System Settings:
            // macOS TCC automatically grants ListenEvent whenever Accessibility is trusted.
            states[.inputMonitoring] = axOk ? .grantedViaAccessibility : .granted
        } else {
            states[.inputMonitoring] = .denied
        }

        states[.fullDiskAccess] = probeFullDiskAccessNoPrompt() ? .granted : .denied

        // Enforce hard interlock immediately if Screen Recording is not granted.
        if !screenOk && allowHostControl {
            allowHostControl = false
        }
    }

    /// Explicitly requests OS permission (where Apple API permits) and opens the matching System Settings pane.
    public func requestOrOpenSettings(for kind: MacPermissionKind) {
        switch kind {
        case .screenCapture:
            _ = CGRequestScreenCaptureAccess()
        case .accessibility:
            let options = ["AXTrustedCheckOptionPrompt": true] as CFDictionary
            _ = AXIsProcessTrustedWithOptions(options)
        case .inputMonitoring:
            _ = CGRequestListenEventAccess()
        case .fullDiskAccess:
            break
        }

        if let url = kind.systemSettingsURL {
            NSWorkspace.shared.open(url)
        }
        refreshAllNoPrompt()
    }

    public func openSystemSettings(for kind: MacPermissionKind) {
        if let url = kind.systemSettingsURL {
            NSWorkspace.shared.open(url)
        }
    }

    /// Non-prompting read-only probe against a TCC-protected path to infer Full Disk Access.
    private func probeFullDiskAccessNoPrompt() -> Bool {
        let protectedPath = NSHomeDirectory() + "/Library/Application Support/com.apple.TCC/TCC.db"
        return FileManager.default.isReadableFile(atPath: protectedPath)
    }
}
