// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Opt-in structured diagnostics, rotating JSONL file logger, real Metal/VideoToolbox hardware prober,
// and one-click redacted diagnostic bundle exporter for field troubleshooting across unseen GPUs.

import AppKit
import CoreMedia
import Darwin
import Foundation
import Metal
import Observation
import os
import VideoToolbox

public struct VideoToolboxCodecSupport: Codable, Sendable, Equatable {
    public let h264HwDecode: Bool
    public let hevcHwDecode: Bool
    public let av1HwDecode: Bool
    public let h264HwEncode: Bool
    public let hevcHwEncode: Bool
    public let av1HwEncode: Bool
}

public struct DisplayDiagnosticInfo: Codable, Sendable, Equatable {
    public let name: String
    public let logicalWidth: Int
    public let logicalHeight: Int
    public let backingScale: Double
    public let maxRefreshHz: Int
}

public struct HardwareProfileSnapshot: Codable, Sendable, Equatable {
    public let capturedAtISO8601: String
    public let osVersion: String
    public let cpuCores: Int
    public let memoryGiB: Double
    public let processFootprintMiB: Double
    public let gpuName: String
    public let gpuUnifiedMemory: Bool
    public let gpuRecommendedMaxWorkingSetMiB: Double
    public let videoToolbox: VideoToolboxCodecSupport
    public let rustCoreLoaded: Bool
    public let rustCoreAbiVersion: UInt32
    public let rustClientPolicyRule: String?
    public let rustClientMaxFps: UInt16
    public let rustClientDisabledCodecs: [String]
    public let rustHostPolicyRule: String?
    public let rustHostMaxFps: UInt16
    public let rustHostDisabledCodecs: [String]
    public let displays: [DisplayDiagnosticInfo]
}

public struct PerfSampleRecord: Codable, Sendable, Equatable {
    public let timestampISO8601: String
    public let renderFps: Double
    public let captureFps: Double
    public let gpuMs: Double
    public let encodeMs: Double
    public let width: Int
    public let height: Int
    public let pixelFormat: String
    public let jankCause: String
    public let footprintMiB: Double
}

public struct DiagnosticLogEntry: Codable, Sendable, Equatable, Identifiable {
    public let id: UUID
    public let timestampISO8601: String
    public let level: String
    public let category: String
    public let message: String

    public init(level: String, category: String, message: String) {
        self.id = UUID()
        self.timestampISO8601 = ISO8601DateFormatter().string(from: Date())
        self.level = level
        self.category = category
        self.message = message
    }
}

private struct ExportedDiagnosticBundle: Encodable {
    let schemaVersion: Int
    let appVersion: String
    let signingSummary: String
    let isAppBundle: Bool
    let permissions: [String: String]
    let hardware: HardwareProfileSnapshot
    let recentPerfSamples: [PerfSampleRecord]
    let recentLogs: [DiagnosticLogEntry]
}

@MainActor
@Observable
public final class MacDiagnosticsManager {
    private static let enabledKey = "com.iskenkenya.kfremote.diagnostics.enabled.v1"
    private static let perfEnabledKey = "com.iskenkenya.kfremote.diagnostics.perf.v1"
    private static let maxRingLogs = 250
    private static let maxPerfSamples = 240
    nonisolated private static let maxLogFileBytes: UInt64 = 4 * 1024 * 1024 // 4 MiB per file, rotated x3

    @ObservationIgnored
    private let osLog = Logger(subsystem: "com.iskenkenya.kfremote", category: "diagnostics")
    @ObservationIgnored
    private let fileQueue = DispatchQueue(label: "com.iskenkenya.kfremote.diagnostics.io", qos: .utility)

    /// Manual opt-in toggle (OFF by default so normal streaming pays zero disk I/O or CPU cost).
    public var verboseLoggingEnabled: Bool {
        didSet {
            UserDefaults.standard.set(verboseLoggingEnabled, forKey: Self.enabledKey)
            if verboseLoggingEnabled {
                log(level: "INFO", category: "diagnostics", "用户已手动开启详细诊断日志记录")
            }
        }
    }

    /// Manual opt-in toggle for periodic stream performance telemetry recording (OFF by default).
    public var perfRecordingEnabled: Bool {
        didSet {
            UserDefaults.standard.set(perfRecordingEnabled, forKey: Self.perfEnabledKey)
            if perfRecordingEnabled {
                log(level: "INFO", category: "perf", "用户已手动开启串流性能指标记录（2Hz 低频采样）")
            }
        }
    }

    public private(set) var hardwareProfile: HardwareProfileSnapshot?
    public private(set) var recentLogs: [DiagnosticLogEntry] = []
    public private(set) var recentPerfSamples: [PerfSampleRecord] = []
    public private(set) var lastExportedURL: URL?

    public let logDirectoryURL: URL

    public init() {
        self.verboseLoggingEnabled = UserDefaults.standard.bool(forKey: Self.enabledKey)
        self.perfRecordingEnabled = UserDefaults.standard.bool(forKey: Self.perfEnabledKey)
        let libraryLogs = FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        self.logDirectoryURL = libraryLogs.appendingPathComponent("Logs/KenFutRemote", isDirectory: true)
    }

    public func refreshHardwareProfile(rustCore: RustCoreDynamicClient?) {
        let device = MTLCreateSystemDefaultDevice()
        let gpuName = device?.name ?? "Unknown GPU"
        let unified = device?.hasUnifiedMemory ?? false
        let workingSetMiB = Double(device?.recommendedMaxWorkingSetSize ?? 0) / (1024.0 * 1024.0)
        let vt = Self.probeVideoToolboxCapabilities()

        let clientVerdict = rustCore?.evaluateGpuPolicy(role: "client", platform: "macos", gpuName: gpuName)
        let hostVerdict = rustCore?.evaluateGpuPolicy(role: "host", platform: "macos", gpuName: gpuName)

        let displays = NSScreen.screens.map { screen in
            DisplayDiagnosticInfo(
                name: screen.localizedName,
                logicalWidth: Int(screen.frame.width.rounded()),
                logicalHeight: Int(screen.frame.height.rounded()),
                backingScale: Double(screen.backingScaleFactor),
                maxRefreshHz: screen.maximumFramesPerSecond
            )
        }

        hardwareProfile = HardwareProfileSnapshot(
            capturedAtISO8601: ISO8601DateFormatter().string(from: Date()),
            osVersion: ProcessInfo.processInfo.operatingSystemVersionString,
            cpuCores: ProcessInfo.processInfo.processorCount,
            memoryGiB: Double(ProcessInfo.processInfo.physicalMemory) / (1024.0 * 1024.0 * 1024.0),
            processFootprintMiB: Self.currentFootprintMiB(),
            gpuName: gpuName,
            gpuUnifiedMemory: unified,
            gpuRecommendedMaxWorkingSetMiB: workingSetMiB,
            videoToolbox: vt,
            rustCoreLoaded: rustCore?.isLoaded ?? false,
            rustCoreAbiVersion: rustCore?.coreAbiVersion ?? 0,
            rustClientPolicyRule: clientVerdict?.matched_rule_id,
            rustClientMaxFps: clientVerdict?.max_fps ?? 240,
            rustClientDisabledCodecs: clientVerdict?.disable_codecs ?? [],
            rustHostPolicyRule: hostVerdict?.matched_rule_id,
            rustHostMaxFps: hostVerdict?.max_fps ?? 240,
            rustHostDisabledCodecs: hostVerdict?.disable_codecs ?? [],
            displays: displays
        )
    }

    /// Always logs `ERROR`/`WARN` to `os.Logger` and memory ring; writes rotating disk JSONL only when opted-in.
    public func log(level: String = "INFO", category: String, _ rawMessage: String) {
        let isHighPriority = (level == "ERROR" || level == "WARN")
        guard verboseLoggingEnabled || isHighPriority else { return }

        let sanitized = Self.redactSecrets(rawMessage)
        let entry = DiagnosticLogEntry(level: level, category: category, message: sanitized)

        switch level {
        case "ERROR": osLog.error("[\(category, privacy: .public)] \(sanitized, privacy: .public)")
        case "WARN": osLog.warning("[\(category, privacy: .public)] \(sanitized, privacy: .public)")
        default: osLog.info("[\(category, privacy: .public)] \(sanitized, privacy: .public)")
        }

        recentLogs.append(entry)
        if recentLogs.count > Self.maxRingLogs {
            recentLogs.removeFirst(recentLogs.count - Self.maxRingLogs)
        }

        if verboseLoggingEnabled {
            appendRotatingJSONL(entry)
        }
    }

    public func recordPerfSample(
        renderFps: Double,
        captureFps: Double,
        gpuMs: Double,
        encodeMs: Double,
        width: Int,
        height: Int,
        pixelFormat: String,
        jankCause: String
    ) {
        guard perfRecordingEnabled else { return }
        let sample = PerfSampleRecord(
            timestampISO8601: ISO8601DateFormatter().string(from: Date()),
            renderFps: renderFps,
            captureFps: captureFps,
            gpuMs: gpuMs,
            encodeMs: encodeMs,
            width: width,
            height: height,
            pixelFormat: pixelFormat,
            jankCause: jankCause,
            footprintMiB: Self.currentFootprintMiB()
        )
        recentPerfSamples.append(sample)
        if recentPerfSamples.count > Self.maxPerfSamples {
            recentPerfSamples.removeFirst(recentPerfSamples.count - Self.maxPerfSamples)
        }
        if verboseLoggingEnabled {
            appendRotatingJSONL(
                DiagnosticLogEntry(
                    level: "PERF",
                    category: "stream",
                    message: String(
                        format: "render=%.1f capture=%.1f gpu=%.2fms enc=%.2fms %dx%d %@ cause=%@ ram=%.1fMiB",
                        renderFps, captureFps, gpuMs, encodeMs, width, height, pixelFormat, jankCause, sample.footprintMiB
                    )
                )
            )
        }
    }

    public func clearInMemoryBuffers() {
        recentLogs.removeAll()
        recentPerfSamples.removeAll()
    }

    /// Exports a single redacted JSON diagnostic bundle for issue reporting on diverse GPUs.
    public func exportDiagnosticBundle(
        permissions: MacPermissionsManager,
        rustCore: RustCoreDynamicClient?
    ) throws -> URL {
        refreshHardwareProfile(rustCore: rustCore)
        guard let hw = hardwareProfile else {
            throw NSError(domain: "KenFutRemote.Diagnostics", code: 1, userInfo: [
                NSLocalizedDescriptionKey: "无法采集硬件配置快照",
            ])
        }

        let fm = FileManager.default
        try fm.createDirectory(at: logDirectoryURL, withIntermediateDirectories: true)

        let formatter = DateFormatter()
        formatter.dateFormat = "yyyyMMdd-HHmmss"
        let filename = "kfr-diagnostic-\(formatter.string(from: Date())).json"
        let outURL = logDirectoryURL.appendingPathComponent(filename)

        var permDict: [String: String] = [:]
        for kind in MacPermissionKind.allCases {
            permDict[kind.rawValue] = (permissions.states[kind] ?? .unknown).rawValue
        }

        let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let bundle = ExportedDiagnosticBundle(
            schemaVersion: 1,
            appVersion: version,
            signingSummary: permissions.diagnostics.signingSummary,
            isAppBundle: permissions.diagnostics.isAppBundle,
            permissions: permDict,
            hardware: hw,
            recentPerfSamples: recentPerfSamples,
            recentLogs: recentLogs
        )

        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try encoder.encode(bundle)
        try data.write(to: outURL, options: .atomic)
        lastExportedURL = outURL
        return outURL
    }

    /// Strips sensitive credentials (Bearer tokens, passcodes, Argon2id PHC strings, passwords)
    /// before logs leave process memory or get exported.
    public nonisolated static func redactSecrets(_ input: String) -> String {
        var text = input
        let patterns: [(String, String)] = [
            (#"(?i)(bearer\s+)[A-Za-z0-9._\-~+/=]+"#, "$1<REDACTED>"),
            (#"\$argon2id\$[^\s"']+"#, "<REDACTED_ARGON2ID>"),
            (#"(?i)("?(?:passcode|password|admin_token|ticket_id|token|otp|secret)"?\s*[:=]\s*)"[^"]*""#, "$1\"<REDACTED>\""),
            (#"(?i)("?(?:passcode|password|admin_token|ticket_id|token|otp|secret)"?\s*[:=]\s*)'[^']*'"#, "$1'<REDACTED>'"),
            (#"(?i)("?(?:passcode|password|admin_token|ticket_id|token|otp|secret)"?\s*[:=]\s*)[^\s"',;]+"#, "$1<REDACTED>"),
        ]
        for (pattern, template) in patterns {
            if let regex = try? NSRegularExpression(pattern: pattern) {
                let range = NSRange(text.startIndex..<text.endIndex, in: text)
                text = regex.stringByReplacingMatches(in: text, range: range, withTemplate: template)
            }
        }
        return text
    }

    private func appendRotatingJSONL(_ entry: DiagnosticLogEntry) {
        let dir = logDirectoryURL
        fileQueue.async {
            let fm = FileManager.default
            try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
            let activeURL = dir.appendingPathComponent("kfr-macos.jsonl")

            if let attrs = try? fm.attributesOfItem(atPath: activeURL.path),
               let size = attrs[.size] as? UInt64,
               size >= Self.maxLogFileBytes
            {
                let old2 = dir.appendingPathComponent("kfr-macos.2.jsonl")
                let old1 = dir.appendingPathComponent("kfr-macos.1.jsonl")
                try? fm.removeItem(at: old2)
                if fm.fileExists(atPath: old1.path) {
                    try? fm.moveItem(at: old1, to: old2)
                }
                try? fm.moveItem(at: activeURL, to: old1)
            }

            guard var lineData = try? JSONEncoder().encode(entry) else { return }
            lineData.append(0x0A)
            if fm.fileExists(atPath: activeURL.path),
               let handle = try? FileHandle(forWritingTo: activeURL)
            {
                defer { try? handle.close() }
                _ = try? handle.seekToEnd()
                try? handle.write(contentsOf: lineData)
            } else {
                try? lineData.write(to: activeURL, options: .atomic)
            }
        }
    }

    private static func probeVideoToolboxCapabilities() -> VideoToolboxCodecSupport {
        let h264Dec = VTIsHardwareDecodeSupported(kCMVideoCodecType_H264)
        let hevcDec = VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC)
        let av1Dec = VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1)

        var h264Enc = false
        var hevcEnc = false
        var av1Enc = false
        var encoderListCF: CFArray?
        if VTCopyVideoEncoderList(nil, &encoderListCF) == noErr,
           let list = encoderListCF as? [[String: Any]]
        {
            for item in list {
                let isHw = (item[kVTVideoEncoderList_IsHardwareAccelerated as String] as? Bool) ?? false
                guard isHw else { continue }
                if let codecNum = item[kVTVideoEncoderList_CodecType as String] as? NSNumber {
                    let codec = CMVideoCodecType(codecNum.uint32Value)
                    if codec == kCMVideoCodecType_H264 { h264Enc = true }
                    if codec == kCMVideoCodecType_HEVC { hevcEnc = true }
                    if codec == kCMVideoCodecType_AV1 { av1Enc = true }
                }
            }
        }

        return VideoToolboxCodecSupport(
            h264HwDecode: h264Dec,
            hevcHwDecode: hevcDec,
            av1HwDecode: av1Dec,
            h264HwEncode: h264Enc,
            hevcHwEncode: hevcEnc,
            av1HwEncode: av1Enc
        )
    }

    private static func currentFootprintMiB() -> Double {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(
            MemoryLayout<task_vm_info_data_t>.stride / MemoryLayout<natural_t>.stride
        )
        let kr: kern_return_t = withUnsafeMutablePointer(to: &info) { ptr in
            ptr.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { intPtr in
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), intPtr, &count)
            }
        }
        guard kr == KERN_SUCCESS else { return 0 }
        return Double(info.phys_footprint) / (1024.0 * 1024.0)
    }
}
