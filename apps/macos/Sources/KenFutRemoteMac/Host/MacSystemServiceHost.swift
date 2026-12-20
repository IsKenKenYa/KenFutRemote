// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 防休眠电源断言（IOPMAssertion）与后台系统守护服务（kfr-service）启停管理。

import CryptoKit
import Foundation
import IOKit.ps
import IOKit.pwr_mgt
import Observation
import os

enum SleepPreventionMode: String, CaseIterable, Codable, Sendable {
    case off, always, acPowerOnly

    var title: String {
        switch self {
        case .off: "关闭"
        case .always: "始终保持唤醒"
        case .acPowerOnly: "仅接通电源时唤醒"
        }
    }

    func shouldPreventSleep(hasActiveSession: Bool, isOnACPower: Bool) -> Bool {
        switch self {
        case .off: hasActiveSession
        case .always: true
        case .acPowerOnly: isOnACPower
        }
    }
}

@MainActor
@Observable
final class MacSystemServiceHost {
    @ObservationIgnored
    private let powerQueue = DispatchQueue(label: "com.iskenkenya.kfremote.power", qos: .userInitiated)
    @ObservationIgnored
    private let sleepAssertion = OSAllocatedUnfairLock(initialState: Optional<IOPMAssertionID>.none)
    @ObservationIgnored private var powerSource: CFRunLoopSource?
    @ObservationIgnored private var sleepMode = SleepPreventionMode.off
    @ObservationIgnored private var hasActiveSession = false
    struct ServiceStatusSnapshot: Equatable, Sendable {
        let binary: String?
        let installed: Bool
        let running: Bool
        let binaryDrifted: Bool
    }

    nonisolated static let launchDomainTarget = "system/com.iskenkenya.kfremote.service"
    nonisolated static let daemonPlistPath = "/Library/LaunchDaemons/com.iskenkenya.kfremote.service.plist"
    nonisolated static let installedHelperPath = "/Library/PrivilegedHelperTools/com.iskenkenya.kfremote.service"

    @ObservationIgnored
    private let serviceQueue = DispatchQueue(label: "com.iskenkenya.kfremote.service", qos: .userInitiated)
    private(set) var bundledServicePath: String?
    private(set) var isBackgroundDaemonInstalled = false
    private(set) var isBackgroundDaemonRunning = false
    private(set) var hasDaemonBinaryDrift = false
    private(set) var isServiceActionRunning = false

    func startPowerMonitoring() {
        guard powerSource == nil else { return }
        let context = Unmanaged.passUnretained(self).toOpaque()
        guard let source = IOPSNotificationCreateRunLoopSource({ context in
            guard let context else { return }
            let host = Unmanaged<MacSystemServiceHost>.fromOpaque(context).takeUnretainedValue()
            MainActor.assumeIsolated {
                if host.sleepMode == .acPowerOnly { host.refreshSleepAssertion() }
            }
        }, context)?.takeRetainedValue() else {
            Logger(subsystem: "com.iskenkenya.kfremote", category: "power").error("无法监听电源变化")
            return
        }
        powerSource = source
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
    }

    func updateSleepPrevention(_ mode: SleepPreventionMode, hasActiveSession: Bool) {
        sleepMode = mode
        self.hasActiveSession = hasActiveSession
        refreshSleepAssertion()
    }

    func stopPowerMonitoring() {
        if let powerSource { CFRunLoopSourceInvalidate(powerSource) }
        powerSource = nil
        updateSleepPrevention(.off, hasActiveSession: false)
    }

    private func refreshSleepAssertion() {
        let mode = sleepMode
        let hasActiveSession = hasActiveSession
        powerQueue.async { [sleepAssertion] in
            let shouldHold = mode.shouldPreventSleep(
                hasActiveSession: hasActiveSession, isOnACPower: mode == .acPowerOnly && Self.isOnACPower()
            )
            sleepAssertion.withLock { current in
                if !shouldHold {
                    guard let assertionId = current else { return }
                    let status = IOPMAssertionRelease(assertionId)
                    if status == kIOReturnSuccess {
                        current = nil
                    } else {
                        Logger(subsystem: "com.iskenkenya.kfremote", category: "power")
                            .error("无法释放休眠限制（\(status)）")
                    }
                    return
                }
                guard current == nil else { return }
                var assertionId: IOPMAssertionID = 0
                let status = IOPMAssertionCreateWithName(
                    kIOPMAssertionTypePreventUserIdleSystemSleep as CFString,
                    IOPMAssertionLevel(kIOPMAssertionLevelOn),
                    "KenFutRemote 远程控制" as CFString,
                    &assertionId
                )
                if status == kIOReturnSuccess {
                    current = assertionId
                } else {
                    Logger(subsystem: "com.iskenkenya.kfremote", category: "power")
                        .error("无法防止系统休眠（\(status)）")
                }
            }
        }
    }

    private nonisolated static func isOnACPower() -> Bool {
        guard let snapshot = IOPSCopyPowerSourcesInfo()?.takeRetainedValue(),
              let source = IOPSGetProvidingPowerSourceType(snapshot)?.takeUnretainedValue() else {
            Logger(subsystem: "com.iskenkenya.kfremote", category: "power").error("无法读取当前电源")
            return false
        }
        return source as String == kIOPSACPowerValue
    }

    func waitForPowerUpdates() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            powerQueue.async { continuation.resume() }
        }
    }

    func refreshServiceStatus() async {
        let status: ServiceStatusSnapshot = await withCheckedContinuation { continuation in
            serviceQueue.async {
                continuation.resume(returning: Self.readServiceStatus())
            }
        }
        applyServiceStatus(status)
    }

    func runServiceAction(install: Bool) async -> String? {
        guard !isServiceActionRunning else { return nil }
        isServiceActionRunning = true
        defer { isServiceActionRunning = false }

        let result: (status: ServiceStatusSnapshot, error: String?) = await withCheckedContinuation { continuation in
            serviceQueue.async {
                let error = Self.performServiceAction(install: install)
                let status = Self.readServiceStatus()
                continuation.resume(returning: (status: status, error: error))
            }
        }
        applyServiceStatus(result.status)
        return result.error
    }

    private func applyServiceStatus(_ status: ServiceStatusSnapshot) {
        bundledServicePath = status.binary
        isBackgroundDaemonInstalled = status.installed
        isBackgroundDaemonRunning = status.running
        hasDaemonBinaryDrift = status.binaryDrifted
    }

    private nonisolated static func readServiceStatus() -> ServiceStatusSnapshot {
        let candidate = Bundle.main.bundleURL
            .appendingPathComponent("Contents/MacOS/kfr-service")
            .path
        let bundled = FileManager.default.isExecutableFile(atPath: candidate) ? candidate : nil
        let installed = FileManager.default.fileExists(atPath: daemonPlistPath)
        let running = installed ? queryLaunchctlRunning(timeoutSeconds: 1.5) : false
        let binaryDrifted: Bool = if installed, let bundled {
            detectBinaryDrift(bundledPath: bundled, installedPath: installedHelperPath)
        } else {
            false
        }
        return ServiceStatusSnapshot(
            binary: bundled,
            installed: installed,
            running: running,
            binaryDrifted: binaryDrifted
        )
    }

    /// 解析 `launchctl print system/com.iskenkenya.kfremote.service` 输出判断守护进程是否处于运行态。
    nonisolated static func parseLaunchctlPrintRunning(_ output: String) -> Bool {
        for rawLine in output.split(whereSeparator: \.isNewline) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("state =") {
                let value = line.dropFirst("state =".count).trimmingCharacters(in: .whitespaces).lowercased()
                return value == "running"
            }
        }
        return false
    }

    /// 比较应用内置 `kfr-service` 与系统已安装副本的体积和 SHA-256 摘要，识别版本漂移。
    nonisolated static func detectBinaryDrift(bundledPath: String, installedPath: String) -> Bool {
        let fm = FileManager.default
        guard fm.fileExists(atPath: installedPath) else { return true }
        guard let bundledAttrs = try? fm.attributesOfItem(atPath: bundledPath),
              let installedAttrs = try? fm.attributesOfItem(atPath: installedPath) else {
            return false
        }
        if let bundledSize = bundledAttrs[.size] as? NSNumber,
           let installedSize = installedAttrs[.size] as? NSNumber,
           bundledSize.uint64Value != installedSize.uint64Value {
            return true
        }
        guard let bundledDigest = sha256Digest(atPath: bundledPath),
              let installedDigest = sha256Digest(atPath: installedPath) else {
            return false
        }
        return bundledDigest != installedDigest
    }

    private nonisolated static func sha256Digest(atPath path: String) -> SHA256Digest? {
        guard let handle = FileHandle(forReadingAtPath: path) else { return nil }
        defer { try? handle.close() }
        var hasher = SHA256()
        while true {
            let chunk = (try? handle.read(upToCount: 65_536)) ?? nil
            guard let chunk, !chunk.isEmpty else { break }
            hasher.update(data: chunk)
        }
        return hasher.finalize()
    }

    private nonisolated static func queryLaunchctlRunning(timeoutSeconds: Double) -> Bool {
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        task.arguments = ["print", launchDomainTarget]
        let outputPipe = Pipe()
        task.standardOutput = outputPipe
        task.standardError = FileHandle.nullDevice
        let timer = DispatchSource.makeTimerSource(queue: .global(qos: .utility))
        timer.schedule(deadline: .now() + timeoutSeconds)
        timer.setEventHandler {
            if task.isRunning { task.terminate() }
        }
        do {
            try task.run()
        } catch {
            return false
        }
        timer.resume()
        let data = outputPipe.fileHandleForReading.readDataToEndOfFile()
        task.waitUntilExit()
        timer.cancel()
        guard task.terminationStatus == 0 else { return false }
        return parseLaunchctlPrintRunning(String(decoding: data, as: UTF8.self))
    }

    private nonisolated static func performServiceAction(install: Bool) -> String? {
        let action = install ? "安装" : "卸载"
        guard let binary = readServiceStatus().binary else {
            return "无法\(action)后台系统服务，请重新安装 KenFutRemote。"
        }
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
        let errors = Pipe()
        task.standardError = errors
        task.standardOutput = FileHandle.nullDevice
        do {
            try task.run()
            let output = errors.fileHandleForReading.readDataToEndOfFile()
            task.waitUntilExit()
            guard task.terminationStatus != 0 else { return nil }
            if String(decoding: output, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
                .hasSuffix("(-128)") {
                return "已取消\(action)后台系统服务。"
            }
            return "\(action)后台系统服务失败（\(task.terminationStatus)），请检查系统权限后重试。"
        } catch {
            return "无法启动后台系统服务\(action)程序。\(error.localizedDescription)"
        }
    }
}
