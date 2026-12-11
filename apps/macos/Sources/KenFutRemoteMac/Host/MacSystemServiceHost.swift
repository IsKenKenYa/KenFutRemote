// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 防休眠电源断言（IOPMAssertion）与后台系统守护服务（kfr-service）启停管理。

import AppKit
import Foundation
import IOKit.pwr_mgt

@MainActor
final class MacSystemServiceHost {
    private var sleepAssertionId: IOPMAssertionID = 0
    private var hasSleepAssertion = false

    func beginPreventSleep() {
        guard !hasSleepAssertion else { return }
        let reason = "KenFutRemote 远程控制待命中" as CFString
        var assertionId: IOPMAssertionID = 0
        let status = IOPMAssertionCreateWithName(
            kIOPMAssertionTypePreventUserIdleSystemSleep as CFString,
            IOPMAssertionLevel(kIOPMAssertionLevelOn),
            reason,
            &assertionId
        )
        if status == kIOReturnSuccess {
            sleepAssertionId = assertionId
            hasSleepAssertion = true
        }
    }

    func endPreventSleep() {
        guard hasSleepAssertion else { return }
        IOPMAssertionRelease(sleepAssertionId)
        sleepAssertionId = 0
        hasSleepAssertion = false
    }

    var bundledServicePath: String? {
        let candidate = Bundle.main.bundleURL
            .appendingPathComponent("Contents/MacOS/kfr-service")
            .path
        return FileManager.default.isExecutableFile(atPath: candidate) ? candidate : nil
    }

    var isBackgroundDaemonInstalled: Bool {
        let paths = [
            "/Library/LaunchDaemons/com.iskenkenya.kfremote.service.plist",
            "/Library/LaunchDaemons/com.carriez.RustDesk_service.plist",
        ]
        return paths.contains { FileManager.default.fileExists(atPath: $0) }
    }

    func runServiceAction(install: Bool) {
        guard let binary = bundledServicePath else { return }
        let flag = install ? "--install-service" : "--uninstall-service"
        // 使用 POSIX 单引号转义，彻底隔绝 $()、反引号等 shell 元字符解析，再转义为 AppleScript 字符串。
        let shellQuoted = "'" + binary.replacingOccurrences(of: "'", with: "'\\''") + "'"
        let shellCmd = "\(shellQuoted) \(flag)"
        let appleScriptEscaped = shellCmd
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
        let script = "do shell script \"\(appleScriptEscaped)\" with administrator privileges"
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        task.arguments = ["-e", script]
        try? task.run()
    }
}
