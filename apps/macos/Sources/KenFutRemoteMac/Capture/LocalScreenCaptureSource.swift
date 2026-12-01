// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// High-FPS ScreenCaptureKit zero-copy NV12 (420f BT.709) IOSurface capture for local macOS loop validation.

import CoreGraphics
import CoreMedia
import CoreVideo
import Foundation
@preconcurrency import ScreenCaptureKit

public enum LocalCaptureError: Error, LocalizedError, Sendable {
    case permissionDenied
    case noDisplayFound
    case streamStartFailed(String)

    public var errorDescription: String? {
        switch self {
        case .permissionDenied:
            "缺少「录屏与系统录音」权限，请在系统设置授权后完全重启应用，或点击下方「强制重试」。"
        case .noDisplayFound:
            "未检测到可采集的 macOS 显示器。"
        case .streamStartFailed(let reason):
            "ScreenCaptureKit 启动失败：\(reason)"
        }
    }
}

public struct CaptureSourceTelemetry: Sendable, Equatable {
    public let deliveredFps: Double
    public let idleCallbacksPerSec: Double
}

/// Captures the main macOS display via `ScreenCaptureKit` in zero-copy NV12 (`420f` BT.709)
/// while excluding our own windows (preventing infinite hall-of-mirrors during local loopback).
final class LocalScreenCaptureSource: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    private let sampleQueue = DispatchQueue(
        label: "org.kenfutremote.capture.sck",
        qos: .userInteractive
    )
    private let onFrame: @Sendable (CVPixelBuffer) -> Void
    private let onTelemetry: (@Sendable (CaptureSourceTelemetry) -> Void)?
    private let onError: @Sendable (String) -> Void

    private var stream: SCStream?
    private var activeDisplay: SCDisplay?

    // Accessed strictly on `sampleQueue`.
    private var activeFramesInWindow = 0
    private var idleFramesInWindow = 0
    private var telemetryWindowStart = CFAbsoluteTimeGetCurrent()

    init(
        onFrame: @escaping @Sendable (CVPixelBuffer) -> Void,
        onTelemetry: (@Sendable (CaptureSourceTelemetry) -> Void)? = nil,
        onError: @escaping @Sendable (String) -> Void
    ) {
        self.onFrame = onFrame
        self.onTelemetry = onTelemetry
        self.onError = onError
        super.init()
    }

    func start(
        targetFps: Int,
        resolutionPreset: CaptureResolutionPreset,
        bypassPreflight: Bool = false
    ) async throws {
        if !bypassPreflight && !CGPreflightScreenCaptureAccess() {
            throw LocalCaptureError.permissionDenied
        }

        let content: SCShareableContent
        do {
            content = try await SCShareableContent.excludingDesktopWindows(
                false,
                onScreenWindowsOnly: true
            )
        } catch {
            throw Self.mapCaptureError(error)
        }

        let mainDisplayId = CGMainDisplayID()
        guard let display = content.displays.first(where: { $0.displayID == mainDisplayId })
            ?? content.displays.first
        else {
            throw LocalCaptureError.noDisplayFound
        }
        self.activeDisplay = display

        // Exclude only KenFutRemoteMac's own windows so WindowServer keeps compositing overhead minimal.
        let ownPid = ProcessInfo.processInfo.processIdentifier
        let ownWindows = content.windows.filter { $0.owningApplication?.processID == ownPid }
        let filter: SCContentFilter
        if !ownWindows.isEmpty {
            filter = SCContentFilter(display: display, excludingWindows: ownWindows)
        } else {
            let excludedApps = content.applications.filter { $0.processID == ownPid }
            filter = SCContentFilter(
                display: display,
                excludingApplications: excludedApps,
                exceptingWindows: []
            )
        }

        let cfg = Self.makeStreamConfiguration(
            for: display,
            targetFps: targetFps,
            resolutionPreset: resolutionPreset
        )

        let scStream = SCStream(filter: filter, configuration: cfg, delegate: self)
        try scStream.addStreamOutput(self, type: .screen, sampleHandlerQueue: sampleQueue)
        do {
            try await scStream.startCapture()
        } catch {
            throw Self.mapCaptureError(error)
        }
        self.stream = scStream
    }

    /// Dynamically updates resolution and target frame rate on the live `SCStream` without restarting.
    func update(targetFps: Int, resolutionPreset: CaptureResolutionPreset) async {
        guard let scStream = stream, let display = activeDisplay else { return }
        let cfg = Self.makeStreamConfiguration(
            for: display,
            targetFps: targetFps,
            resolutionPreset: resolutionPreset
        )
        do {
            try await scStream.updateConfiguration(cfg)
        } catch {
            onError(Self.mapCaptureError(error).localizedDescription)
        }
    }

    func stop() async {
        guard let scStream = stream else { return }
        stream = nil
        activeDisplay = nil
        try? await scStream.stopCapture()
    }

    func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        guard type == .screen, sampleBuffer.isValid else { return }

        var isIdle = false
        if let attachmentsArray = CMSampleBufferGetSampleAttachmentsArray(
            sampleBuffer,
            createIfNecessary: false
        ) as? [[SCStreamFrameInfo: Any]],
            let statusRaw = attachmentsArray.first?[.status] as? Int,
            let status = SCFrameStatus(rawValue: statusRaw)
        {
            if status == .idle || status == .blank || status == .suspended {
                isIdle = true
            } else if status != .complete && status != .started {
                return
            }
        }

        if isIdle {
            idleFramesInWindow += 1
        } else if let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) {
            activeFramesInWindow += 1
            onFrame(pixelBuffer)
        } else {
            idleFramesInWindow += 1
        }

        let now = CFAbsoluteTimeGetCurrent()
        let elapsed = now - telemetryWindowStart
        if elapsed >= 0.5 {
            let delivered = Double(activeFramesInWindow) / elapsed
            let idle = Double(idleFramesInWindow) / elapsed
            activeFramesInWindow = 0
            idleFramesInWindow = 0
            telemetryWindowStart = now
            onTelemetry?(CaptureSourceTelemetry(deliveredFps: delivered, idleCallbacksPerSec: idle))
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: any Error) {
        onError(Self.mapCaptureError(error).localizedDescription)
    }

    private static func makeStreamConfiguration(
        for display: SCDisplay,
        targetFps: Int,
        resolutionPreset: CaptureResolutionPreset
    ) -> SCStreamConfiguration {
        let captureSize = recommendedCaptureDimensions(for: display, preset: resolutionPreset)
        let cfg = SCStreamConfiguration()
        cfg.width = captureSize.width
        cfg.height = captureSize.height

        // Zero-copy NV12 Full-Range BT.709: 12 bpp (2.67x less memory bandwidth than 32-bit BGRA)
        // and native input format for Apple VideoToolbox HEVC/H.264/AV1 encoders.
        cfg.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        cfg.colorMatrix = CGDisplayStream.yCbCrMatrix_ITU_R_709_2
        cfg.colorSpaceName = CGColorSpace.sRGB

        let clampedFps = max(30, min(240, targetFps))
        cfg.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(clampedFps))
        cfg.queueDepth = 8
        cfg.showsCursor = true
        cfg.capturesAudio = false
        cfg.scalesToFit = false
        cfg.preservesAspectRatio = true
        cfg.shouldBeOpaque = true
        cfg.ignoreShadowsDisplay = true
        cfg.captureResolution = resolutionPreset == .nativeHiDPI ? .best : .nominal
        return cfg
    }

    /// Computes even-aligned dimensions tailored to the selected capture preset.
    static func recommendedCaptureDimensions(
        for display: SCDisplay,
        preset: CaptureResolutionPreset
    ) -> (width: Int, height: Int) {
        let logicalW = max(2, display.width)
        let logicalH = max(2, display.height)
        var pixelW = logicalW
        var pixelH = logicalH
        if let mode = CGDisplayCopyDisplayMode(display.displayID),
           mode.pixelWidth > 0, mode.pixelHeight > 0
        {
            pixelW = mode.pixelWidth
            pixelH = mode.pixelHeight
        }

        let targetRaw: (Double, Double)
        switch preset {
        case .nativeHiDPI:
            let scale = min(1.0, min(3840.0 / Double(pixelW), 2160.0 / Double(pixelH)))
            targetRaw = (Double(pixelW) * scale, Double(pixelH) * scale)
        case .balancedLogical:
            // Logical HiDPI points (e.g. 2048x1152 or 2560x1440) capped at 2560x1440 for high-FPS headroom.
            let scale = min(1.0, min(2560.0 / Double(logicalW), 1440.0 / Double(logicalH)))
            targetRaw = (Double(logicalW) * scale, Double(logicalH) * scale)
        case .esports1080p:
            let scale = min(1.0, min(1920.0 / Double(logicalW), 1080.0 / Double(logicalH)))
            targetRaw = (Double(logicalW) * scale, Double(logicalH) * scale)
        }

        let evenW = max(2, (Int(targetRaw.0.rounded()) / 2) * 2)
        let evenH = max(2, (Int(targetRaw.1.rounded()) / 2) * 2)
        return (evenW, evenH)
    }

    private static func mapCaptureError(_ error: any Error) -> LocalCaptureError {
        let nsError = error as NSError
        if nsError.domain == SCStreamErrorDomain && nsError.code == SCStreamError.userDeclined.rawValue {
            return .streamStartFailed(
                "macOS 拒绝了录屏采集（SCStreamError -3801）。请确认系统设置「录屏与系统录音」已移除旧签名条目、重新勾选当前 KenFutRemote 并完全退出重开。"
            )
        }
        return .streamStartFailed("\(nsError.localizedDescription) (code \(nsError.code))")
    }
}
