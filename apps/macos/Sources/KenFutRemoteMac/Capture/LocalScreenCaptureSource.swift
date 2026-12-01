// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live ScreenCaptureKit zero-copy IOSurface/CVPixelBuffer capture for local macOS loop validation.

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
            "缺少「录屏与系统录音」权限，请在系统设置授权后重新进入远控。"
        case .noDisplayFound:
            "未检测到可采集的 macOS 显示器。"
        case .streamStartFailed(let reason):
            "ScreenCaptureKit 启动失败：\(reason)"
        }
    }
}

/// Captures the main macOS display via `ScreenCaptureKit` while excluding our own app windows
/// (preventing infinite hall-of-mirrors during local loopback testing).
final class LocalScreenCaptureSource: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    private let sampleQueue = DispatchQueue(
        label: "org.kenfutremote.capture.sck",
        qos: .userInteractive
    )
    private let onFrame: @Sendable (CVPixelBuffer) -> Void
    private let onError: @Sendable (String) -> Void
    private var stream: SCStream?

    init(
        onFrame: @escaping @Sendable (CVPixelBuffer) -> Void,
        onError: @escaping @Sendable (String) -> Void
    ) {
        self.onFrame = onFrame
        self.onError = onError
        super.init()
    }

    func start(targetFps: Int) async throws {
        guard CGPreflightScreenCaptureAccess() else {
            throw LocalCaptureError.permissionDenied
        }

        let content = try await SCShareableContent.excludingDesktopWindows(
            false,
            onScreenWindowsOnly: true
        )
        guard let display = content.displays.first else {
            throw LocalCaptureError.noDisplayFound
        }

        // Exclude KenFutRemoteMac's own windows so local loopback doesn't recurse infinitely.
        let ownPid = ProcessInfo.processInfo.processIdentifier
        let excludedApps = content.applications.filter { $0.processID == ownPid }
        let filter = SCContentFilter(
            display: display,
            excludingApplications: excludedApps,
            exceptingWindows: []
        )

        let cfg = SCStreamConfiguration()
        cfg.width = display.width
        cfg.height = display.height
        cfg.pixelFormat = kCVPixelFormatType_32BGRA
        cfg.minimumFrameInterval = CMTime(
            value: 1,
            timescale: CMTimeScale(max(30, min(144, targetFps)))
        )
        cfg.queueDepth = 3
        cfg.showsCursor = true

        let scStream = SCStream(filter: filter, configuration: cfg, delegate: self)
        try scStream.addStreamOutput(self, type: .screen, sampleHandlerQueue: sampleQueue)
        do {
            try await scStream.startCapture()
        } catch {
            throw LocalCaptureError.streamStartFailed(error.localizedDescription)
        }
        self.stream = scStream
    }

    func stop() async {
        guard let scStream = stream else { return }
        stream = nil
        try? await scStream.stopCapture()
    }

    func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        guard type == .screen, sampleBuffer.isValid else { return }
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        onFrame(pixelBuffer)
    }

    func stream(_ stream: SCStream, didStopWithError error: any Error) {
        onError(error.localizedDescription)
    }
}
