// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Real macOS TCC permission preflight, deep-links, and host-control hard interlock.

import AppKit
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation
import IOKit.hid
import Observation
import Security

public enum MacPermissionKind: String, CaseIterable, Identifiable, Sendable {
    case screenCapture
    case accessibility
    case inputMonitoring
    case fullDiskAccess
    case localNetwork

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .screenCapture: "录屏与系统录音"
        case .accessibility: "辅助功能（键鼠控制）"
        case .inputMonitoring: "输入监控（系统快捷键）"
        case .fullDiskAccess: "完全磁盘访问（文件传输）"
        case .localNetwork: "本地网络（局域网发现与直连）"
        }
    }

    public var subtitle: String {
        switch self {
        case .screenCapture: "被控端采集桌面画面与系统音频必需；未开启时禁止启用「允许本设备被控」。"
        case .accessibility:
            "被控端注入鼠标移动、点击与键盘事件必需。macOS 的辅助功能弹窗不能自定义文案，本应用的说明以此处为准：未授权时对方只能看到画面，鼠标与键盘操作不会生效。"
        case .inputMonitoring: "主控端捕获全局快捷键并透传到远端时使用；macOS 授予「辅助功能」后会自动放行事件监听，此时系统「输入监控」列表为空属正常现象。"
        case .fullDiskAccess: "文件传输与剪贴板同步免逐目录弹窗授权时使用（可选）。"
        case .localNetwork: "局域网自动发现与免中转直连时使用；未授权时日志会出现 HostUnreachable (code 65)。"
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
        case .localNetwork: "Privacy_LocalNetwork"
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
        case .grantedViaAccessibility: "辅助功能已覆盖"
        case .denied: "未开启"
        case .unknown: "无法探测"
        }
    }
}

public struct RuntimeSigningDiagnostics: Sendable, Equatable {
    public let isAppBundle: Bool
    public let isAdHocSigned: Bool
    public let signingSummary: String
    public let bundlePath: String
    public let processId: Int32
}

public enum HostPermissionReadiness: Sendable, Equatable {
    case ready
    case missingScreenCapture
    case missingAccessibility
}

@MainActor
@Observable
public final class MacPermissionsManager {
    public private(set) var states: [MacPermissionKind: PermissionGrantState] = [
        .screenCapture: .unknown,
        .accessibility: .unknown,
        .inputMonitoring: .unknown,
        .fullDiskAccess: .unknown,
        .localNetwork: .unknown,
    ]

    /// True when launched as a `.app` bundle instead of a bare CLI binary (which inherits parent terminal TCC).
    public let isAppBundle: Bool = Bundle.main.bundleURL.pathExtension == "app"

    /// Runtime signing and launch-mode diagnostics to immediately surface ad-hoc CDHash churn.
    public let diagnostics: RuntimeSigningDiagnostics

    /// Hard interlock: host remote control toggle cannot stay ON without Screen Recording permission.
    public var allowHostControl: Bool = false {
        didSet {
            if allowHostControl && !isScreenCaptureGranted {
                allowHostControl = false
            }
        }
    }

    @ObservationIgnored
    private nonisolated(unsafe) var accessibilityObserver: NSObjectProtocol?
    @ObservationIgnored
    private nonisolated(unsafe) var appActiveObserver: NSObjectProtocol?

    public init() {
        self.diagnostics = Self.inspectRuntimeSigning()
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

    /// 纯决策函数：根据录屏与辅助功能两项 TCC 授权状态返回被控就绪等级。
    public static func evaluateHostReadiness(
        screenCaptureGranted: Bool,
        accessibilityGranted: Bool
    ) -> HostPermissionReadiness {
        if !screenCaptureGranted { return .missingScreenCapture }
        if !accessibilityGranted { return .missingAccessibility }
        return .ready
    }

    /// 实时刷新并评估当前进程作为被控端的 TCC 权限就绪状态（无阻塞）。
    public func liveHostReadiness() -> HostPermissionReadiness {
        refreshAllNoPrompt()
        return Self.evaluateHostReadiness(
            screenCaptureGranted: isScreenCaptureGranted,
            accessibilityGranted: isAccessibilityGranted
        )
    }

    /// Silent real-time check without triggering any OS prompt.
    public func refreshAllNoPrompt() {
        let screenOk = CGPreflightScreenCaptureAccess()
        states[.screenCapture] = screenOk ? .granted : .denied

        let axOk = AXIsProcessTrusted()
        states[.accessibility] = axOk ? .granted : .denied

        let cgListenOk = CGPreflightListenEventAccess()
        let hidListenOk = IOHIDCheckAccess(kIOHIDRequestTypeListenEvent) == kIOHIDAccessTypeGranted
        states[.inputMonitoring] = Self.resolveInputMonitoringState(
            listenEventGranted: cgListenOk || hidListenOk,
            accessibilityGranted: axOk
        )

        states[.fullDiskAccess] = probeFullDiskAccessNoPrompt()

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
        case .fullDiskAccess, .localNetwork:
            break
        }

        if let url = kind.systemSettingsURL {
            NSWorkspace.shared.open(url)
        }
        refreshAllNoPrompt()
    }

    public func openSystemSettings(for kind: MacPermissionKind) async throws {
        guard let url = kind.systemSettingsURL else { throw URLError(.badURL) }
        _ = try await NSWorkspace.shared.open(url, configuration: NSWorkspace.OpenConfiguration())
    }

    /// Cleanly relaunches the `.app` bundle via LaunchServices so newly granted TCC permissions take effect.
    public func relaunchApp() {
        let bundlePath = Bundle.main.bundleURL.path
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", "sleep 0.35 && /usr/bin/open -n \"$1\"", "_", bundlePath]
        try? process.run()
        NSApp.terminate(nil)
    }

    /// Pure decision helper for Input Monitoring state, distinguishing direct grant from
    /// macOS TCC's implicit ListenEvent allowance when Accessibility is enabled.
    public static func resolveInputMonitoringState(
        listenEventGranted: Bool,
        accessibilityGranted: Bool
    ) -> PermissionGrantState {
        guard listenEventGranted else { return .denied }
        return accessibilityGranted ? .grantedViaAccessibility : .granted
    }

    /// Non-prompting POSIX `open(O_RDONLY)` probe against real TCC-protected files to detect Full Disk Access.
    /// Uses `open()` instead of `FileManager.isReadableFile` because `access()` can miss TCC denials,
    /// and checks system-wide TCC.db first since per-user TCC.db may not exist on newer macOS versions.
    private func probeFullDiskAccessNoPrompt() -> PermissionGrantState {
        let home = NSHomeDirectory()
        let candidates = [
            "/Library/Application Support/com.apple.TCC/TCC.db",
            home + "/Library/Application Support/com.apple.TCC/TCC.db",
            home + "/Library/Safari/Bookmarks.plist",
            home + "/Library/Messages/chat.db",
        ]
        return Self.evaluateFullDiskAccessPaths(candidates)
    }

    public static func evaluateFullDiskAccessPaths(_ paths: [String]) -> PermissionGrantState {
        var sawDenied = false
        for path in paths {
            let fd = Darwin.open(path, O_RDONLY)
            if fd >= 0 {
                Darwin.close(fd)
                return .granted
            }
            let err = errno
            if err == EPERM || err == EACCES {
                sawDenied = true
            }
        }
        return sawDenied ? .denied : .unknown
    }

    private static func inspectRuntimeSigning() -> RuntimeSigningDiagnostics {
        let bundleURL = Bundle.main.bundleURL
        let isApp = bundleURL.pathExtension == "app"
        let pid = ProcessInfo.processInfo.processIdentifier

        var selfCode: SecCode?
        guard SecCodeCopySelf([], &selfCode) == errSecSuccess, let code = selfCode else {
            return RuntimeSigningDiagnostics(
                isAppBundle: isApp,
                isAdHocSigned: true,
                signingSummary: "无法读取签名信息",
                bundlePath: bundleURL.path,
                processId: pid
            )
        }

        var staticCode: SecStaticCode?
        guard SecCodeCopyStaticCode(code, [], &staticCode) == errSecSuccess, let sCode = staticCode else {
            return RuntimeSigningDiagnostics(
                isAppBundle: isApp,
                isAdHocSigned: true,
                signingSummary: "无法读取静态签名",
                bundlePath: bundleURL.path,
                processId: pid
            )
        }

        var infoCF: CFDictionary?
        let status = SecCodeCopySigningInformation(
            sCode,
            SecCSFlags(rawValue: kSecCSSigningInformation),
            &infoCF
        )
        guard status == errSecSuccess, let info = infoCF as? [String: Any] else {
            return RuntimeSigningDiagnostics(
                isAppBundle: isApp,
                isAdHocSigned: true,
                signingSummary: "未签名或读取失败",
                bundlePath: bundleURL.path,
                processId: pid
            )
        }

        let flags = (info[kSecCodeInfoFlags as String] as? UInt32) ?? 0
        let isAdHoc = (flags & 0x2) != 0
        let teamId = info[kSecCodeInfoTeamIdentifier as String] as? String
        let certs = info[kSecCodeInfoCertificates as String] as? [SecCertificate]
        let certSummary = certs?.first.flatMap { SecCertificateCopySubjectSummary($0) as String? }

        let summary: String
        if isAdHoc {
            summary = "Ad-hoc 临时签名（重编后 TCC 授权会失效）"
        } else if let certSummary, let teamId {
            summary = "\(certSummary) (Team \(teamId))"
        } else if let certSummary {
            summary = certSummary
        } else if let teamId {
            summary = "已签名 (Team \(teamId))"
        } else {
            summary = "已签名"
        }

        return RuntimeSigningDiagnostics(
            isAppBundle: isApp,
            isAdHocSigned: isAdHoc,
            signingSummary: summary,
            bundlePath: bundleURL.path,
            processId: pid
        )
    }
}
