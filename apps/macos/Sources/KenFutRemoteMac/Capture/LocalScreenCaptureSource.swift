// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// High-FPS ScreenCaptureKit zero-copy NV12 (420f BT.709) IOSurface capture for local macOS loop validation.
// Supports unfiltered hardware display scanout fast path (paired with NSWindow.sharingType = .none)
// as well as explicit SCK window-exclusion filtering.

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

/// Controls how local loopback prevents mirror recursion:
/// - `fastDisplayDirect`: Unfiltered display scanout (`excludingWindows: []`) paired with `NSWindow.sharingType = .none`
///   (matches Windows `WDA_EXCLUDEFROMCAPTURE` + raw DXGI duplication for maximum 120/144Hz WindowServer throughput).
/// - `sckWindowFilter`: Explicitly excludes KenFutRemote's own windows in `SCContentFilter`.
public enum CaptureFilterMode: String, CaseIterable, Identifiable, Sendable {
    case fastDisplayDirect = "fast_display_direct"
    case sckWindowFilter = "sck_window_filter"

    public var id: String { rawValue }

    public var shortLabel: String {
        switch self {
        case .fastDisplayDirect: "直通高刷"
        case .sckWindowFilter: "窗口过滤"
        }
    }
}

public struct CaptureSourceTelemetry: Sendable, Equatable {
    public let deliveredFps: Double
    public let idleCallbacksPerSec: Double
    public let displayRefreshHz: Double
}

/// 画面活动度：连续多帧内容不变时进入 `staticContent`，由被控端把采集与编码降到协商的 `static_fps`。
public enum LocalCaptureActivity: Sendable, Equatable {
    case live
    case staticContent
}

/// Captures the main macOS display via `ScreenCaptureKit` in zero-copy NV12 (`420f` BT.709).
final class LocalScreenCaptureSource: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    /// 连续多少帧内容不变才降帧；按 120Hz 计约 25ms 迟滞，避免轻微抖动在满帧与静止帧率之间反复切换。
    static let staticFrameThreshold = 3
    /// 内容签名网格：单帧只读 16×9=144 个亮度字节，避免整帧比对占用 WindowServer 带宽。
    static let signatureColumns = 16
    static let signatureRows = 9

    private let sampleQueue = DispatchQueue(
        label: "com.iskenkenya.kfremote.capture.sck",
        qos: .userInteractive
    )
    private let onFrame: @Sendable (CVPixelBuffer) -> Void
    private let onTelemetry: (@Sendable (CaptureSourceTelemetry) -> Void)?
    private let onAudioPcm16: (@Sendable ([Int16], UInt64) -> Void)?
    private let onActivityChange: (@Sendable (LocalCaptureActivity) -> Void)?
    private let onError: @Sendable (String) -> Void
    private let audioQueue = DispatchQueue(label: "com.iskenkenya.kfremote.sck-audio", qos: .userInteractive)

    private var stream: SCStream?
    private var activeDisplay: SCDisplay?
    private var activeDisplayRefreshHz: Double = 60.0
    private var audioCaptureEnabled: Bool = false
    private var currentFilterMode: CaptureFilterMode = .fastDisplayDirect
    private var excludedWindowIDs: Set<CGWindowID> = []

    // Accessed strictly on `sampleQueue` / `audioQueue`.
    private var activeFramesInWindow = 0
    private var idleFramesInWindow = 0
    private var telemetryWindowStart = CFAbsoluteTimeGetCurrent()
    private var audioAccumulator: [Int16] = []

    /// 活动度状态需要同时被采集队列与远端输入回调读到（输入会立即恢复满帧），因此单独加锁。
    private let activityLock = NSLock()
    private var activity: LocalCaptureActivity = .live
    private var consecutiveStaticFrames = 0
    /// 上一帧内容签名，只在 `sampleQueue` 上读写。
    private var lastSignature: [UInt8]?

    init(
        onFrame: @escaping @Sendable (CVPixelBuffer) -> Void,
        onTelemetry: (@Sendable (CaptureSourceTelemetry) -> Void)? = nil,
        onAudioPcm16: (@Sendable ([Int16], UInt64) -> Void)? = nil,
        onActivityChange: (@Sendable (LocalCaptureActivity) -> Void)? = nil,
        onError: @escaping @Sendable (String) -> Void
    ) {
        self.onFrame = onFrame
        self.onTelemetry = onTelemetry
        self.onAudioPcm16 = onAudioPcm16
        self.onActivityChange = onActivityChange
        self.onError = onError
        super.init()
    }

    func start(
        targetFps: Int,
        resolutionPreset: CaptureResolutionPreset,
        filterMode: CaptureFilterMode = .fastDisplayDirect,
        displayIndex: Int = 0,
        capturesAudio: Bool = false,
        excludedWindowIDs: Set<CGWindowID> = [],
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
        let orderedDisplays = content.displays.sorted { lhs, rhs in
            if lhs.displayID == mainDisplayId { return true }
            if rhs.displayID == mainDisplayId { return false }
            return lhs.displayID < rhs.displayID
        }
        guard !orderedDisplays.isEmpty else {
            throw LocalCaptureError.noDisplayFound
        }
        let clampedIndex = max(0, min(displayIndex, orderedDisplays.count - 1))
        let display = orderedDisplays[clampedIndex]
        self.activeDisplay = display
        self.audioCaptureEnabled = capturesAudio && (onAudioPcm16 != nil)
        self.currentFilterMode = filterMode
        self.excludedWindowIDs = excludedWindowIDs
        let refreshHz = Self.detectDisplayRefreshRate(displayID: display.displayID)
        self.activeDisplayRefreshHz = refreshHz

        let filter = Self.makeContentFilter(
            display: display,
            content: content,
            mode: filterMode,
            excludedWindowIDs: excludedWindowIDs
        )
        let cfg = Self.makeStreamConfiguration(
            for: display,
            displayRefreshHz: refreshHz,
            targetFps: targetFps,
            resolutionPreset: resolutionPreset,
            capturesAudio: self.audioCaptureEnabled
        )

        let scStream = SCStream(filter: filter, configuration: cfg, delegate: self)
        try scStream.addStreamOutput(self, type: .screen, sampleHandlerQueue: sampleQueue)
        if self.audioCaptureEnabled {
            try scStream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
        }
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
            displayRefreshHz: activeDisplayRefreshHz,
            targetFps: targetFps,
            resolutionPreset: resolutionPreset,
            capturesAudio: audioCaptureEnabled
        )
        do {
            try await scStream.updateConfiguration(cfg)
        } catch {
            onError(Self.mapCaptureError(error).localizedDescription)
        }
    }

    /// Dynamically switches between unfiltered hardware scanout and SCK window-exclusion filtering.
    func updateFilterMode(_ mode: CaptureFilterMode) async {
        self.currentFilterMode = mode
        guard let scStream = stream, let display = activeDisplay else { return }
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(
                false,
                onScreenWindowsOnly: true
            )
            let filter = Self.makeContentFilter(
                display: display,
                content: content,
                mode: mode,
                excludedWindowIDs: excludedWindowIDs
            )
            try await scStream.updateContentFilter(filter)
        } catch {
            onError(Self.mapCaptureError(error).localizedDescription)
        }
    }

    /// 实时同步隐私屏黑幕窗口 ID，通过 `SCContentFilter(display:excludingWindows:)` 在硬件合成层剔除黑幕。
    func updateExcludedWindowIDs(_ ids: Set<CGWindowID>) async {
        self.excludedWindowIDs = ids
        guard let scStream = stream, let display = activeDisplay else { return }
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(
                false,
                onScreenWindowsOnly: true
            )
            let filter = Self.makeContentFilter(
                display: display,
                content: content,
                mode: currentFilterMode,
                excludedWindowIDs: ids
            )
            try await scStream.updateContentFilter(filter)
        } catch {
            onError(Self.mapCaptureError(error).localizedDescription)
        }
    }

    func stop() async {
        guard let scStream = stream else { return }
        stream = nil
        activeDisplay = nil
        let hadAudio = audioCaptureEnabled
        audioCaptureEnabled = false
        activityLock.withLock {
            activity = .live
            consecutiveStaticFrames = 0
        }
        do {
            try await scStream.stopCapture()
        } catch {
            // SCStreamError.attemptToStopStreamState (-3808) 表示流已停止或尚未进入运行态，属于幂等收尾，不弹窗报错。
            let nsErr = error as NSError
            if nsErr.code != SCStreamError.attemptToStopStreamState.rawValue {
                onError("停止 ScreenCaptureKit 采集失败：\(Self.mapCaptureError(error).localizedDescription)")
            }
        }
        try? scStream.removeStreamOutput(self, type: .screen)
        if hadAudio {
            try? scStream.removeStreamOutput(self, type: .audio)
        }
    }

    /// 远端按键/鼠标或本机输入事件立即打断静止节流，恢复满帧，不等待下一帧画面变化。
    func notifyActivity() {
        var transition: LocalCaptureActivity?
        activityLock.lock()
        consecutiveStaticFrames = 0
        if activity == .staticContent {
            activity = .live
            transition = .live
        }
        activityLock.unlock()
        if let transition {
            onActivityChange?(transition)
        }
    }

    func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        if type == .audio {
            handleAudioSampleBuffer(sampleBuffer)
            return
        }
        guard type == .screen, sampleBuffer.isValid else { return }

        let attachments = CMSampleBufferGetSampleAttachmentsArray(
            sampleBuffer,
            createIfNecessary: false
        ) as? [[SCStreamFrameInfo: Any]]

        var isIdle = false
        if let statusRaw = attachments?.first?[.status] as? Int,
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
            noteContentChange(pixelBuffer: pixelBuffer, attachments: attachments)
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
            onTelemetry?(
                CaptureSourceTelemetry(
                    deliveredFps: delivered,
                    idleCallbacksPerSec: idle,
                    displayRefreshHz: activeDisplayRefreshHz
                )
            )
        }
    }

    /// 依据 `SCStreamFrameInfo.dirtyRects` 与本机 16×9 亮度签名判定画面是否真的变化：
    /// 两者都表示“无变化”才累计静止帧，任一表示有变化都按活动帧处理，宁可多编码也不漏画面。
    private func noteContentChange(
        pixelBuffer: CVPixelBuffer,
        attachments: [[SCStreamFrameInfo: Any]]?
    ) {
        let dirtyRects = Self.dirtyRects(from: attachments)
        let signature = Self.lumaSignature(of: pixelBuffer)
        let signatureChanged = if let signature, let lastSignature {
            signature != lastSignature
        } else {
            // 首次取样或亮度面无法读取时按“有变化”处理，避免误判静止后停止出帧。
            true
        }
        if let signature {
            lastSignature = signature
        }
        let changed = if let dirtyRects {
            !dirtyRects.isEmpty || signatureChanged
        } else {
            signatureChanged
        }

        var transition: LocalCaptureActivity?
        activityLock.lock()
        if changed {
            consecutiveStaticFrames = 0
            if activity == .staticContent {
                activity = .live
                transition = .live
            }
        } else {
            consecutiveStaticFrames += 1
            if activity == .live && consecutiveStaticFrames >= Self.staticFrameThreshold {
                activity = .staticContent
                transition = .staticContent
            }
        }
        activityLock.unlock()

        if let transition {
            onActivityChange?(transition)
        }
    }

    /// `dirtyRects` 缺失时返回 nil（交给亮度签名判定），存在但为空表示这一帧没有任何像素被重绘。
    static func dirtyRects(from attachments: [[SCStreamFrameInfo: Any]]?) -> [CGRect]? {
        guard let raw = attachments?.first?[.dirtyRects] else { return nil }
        if let values = raw as? [NSValue] {
            return values.map(\.rectValue)
        }
        if let rects = raw as? [CGRect] {
            return rects
        }
        return nil
    }

    /// 低成本内容签名：在亮度平面上按固定网格取样，单帧只读 `signatureColumns × signatureRows` 个字节。
    static func lumaSignature(
        baseAddress: UnsafeRawPointer,
        bytesPerRow: Int,
        width: Int,
        height: Int
    ) -> [UInt8] {
        guard width > 0, height > 0, bytesPerRow > 0 else { return [] }
        let columns = min(signatureColumns, width)
        let rows = min(signatureRows, height)
        var signature = [UInt8](repeating: 0, count: columns * rows)
        for row in 0..<rows {
            let y = min(height - 1, (row * height) / rows)
            let rowPointer = baseAddress.advanced(by: y * bytesPerRow).assumingMemoryBound(to: UInt8.self)
            for column in 0..<columns {
                let x = min(width - 1, (column * width) / columns)
                signature[row * columns + column] = rowPointer[x]
            }
        }
        return signature
    }

    private static func lumaSignature(of pixelBuffer: CVPixelBuffer) -> [UInt8]? {
        guard CVPixelBufferGetPlaneCount(pixelBuffer) >= 1 else { return nil }
        guard CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly) == kCVReturnSuccess else { return nil }
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0) else { return nil }
        return lumaSignature(
            baseAddress: UnsafeRawPointer(base),
            bytesPerRow: CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0),
            width: CVPixelBufferGetWidthOfPlane(pixelBuffer, 0),
            height: CVPixelBufferGetHeightOfPlane(pixelBuffer, 0)
        )
    }

    func stream(_ stream: SCStream, didStopWithError error: any Error) {
        onError(Self.mapCaptureError(error).localizedDescription)
    }

    private static func makeContentFilter(
        display: SCDisplay,
        content: SCShareableContent,
        mode: CaptureFilterMode,
        excludedWindowIDs: Set<CGWindowID> = []
    ) -> SCContentFilter {
        switch mode {
        case .fastDisplayDirect:
            if !excludedWindowIDs.isEmpty {
                let excluded = content.windows.filter { excludedWindowIDs.contains($0.windowID) }
                if !excluded.isEmpty {
                    return SCContentFilter(display: display, excludingWindows: excluded)
                }
            }
            // Unfiltered full-display scanout fast path (matches Osmium AppleHost.mm normal capture).
            // The local preview NSWindow and privacy panels use `sharingType = .none`.
            return SCContentFilter(display: display, excludingWindows: [])
        case .sckWindowFilter:
            let ownPid = ProcessInfo.processInfo.processIdentifier
            let ownWindows = content.windows.filter {
                $0.owningApplication?.processID == ownPid || excludedWindowIDs.contains($0.windowID)
            }
            if !ownWindows.isEmpty {
                return SCContentFilter(display: display, excludingWindows: ownWindows)
            }
            let excludedApps = content.applications.filter { $0.processID == ownPid }
            return SCContentFilter(
                display: display,
                excludingApplications: excludedApps,
                exceptingWindows: []
            )
        }
    }

    private func handleAudioSampleBuffer(_ sampleBuffer: CMSampleBuffer) {
        guard sampleBuffer.isValid, let onAudioPcm16 else { return }
        guard let fmtDesc = CMSampleBufferGetFormatDescription(sampleBuffer),
              let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(fmtDesc)
        else { return }
        let asbd = asbdPtr.pointee
        let numFrames = CMSampleBufferGetNumSamples(sampleBuffer)
        guard numFrames > 0, asbd.mFormatID == kAudioFormatLinearPCM else { return }

        var blockBuffer: CMBlockBuffer?
        // ScreenCaptureKit delivers non-interleaved float32 stereo (2 AudioBuffers) or interleaved float32.
        let listSize = MemoryLayout<AudioBufferList>.size + MemoryLayout<AudioBuffer>.size
        let rawList = UnsafeMutableRawPointer.allocate(byteCount: listSize, alignment: MemoryLayout<AudioBufferList>.alignment)
        defer { rawList.deallocate() }
        let ablPtr = rawList.assumingMemoryBound(to: AudioBufferList.self)
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: nil,
            bufferListOut: ablPtr,
            bufferListSize: listSize,
            blockBufferAllocator: nil,
            blockBufferMemoryAllocator: nil,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: &blockBuffer
        )
        guard status == noErr else { return }

        let buffers = UnsafeMutableAudioBufferListPointer(ablPtr)
        let isFloat = (asbd.mFormatFlags & kAudioFormatFlagIsFloat) != 0
        guard isFloat, !buffers.isEmpty else { return }

        audioAccumulator.reserveCapacity(audioAccumulator.count + numFrames * 2)
        if buffers.count >= 2,
           let leftRaw = buffers[0].mData?.assumingMemoryBound(to: Float.self),
           let rightRaw = buffers[1].mData?.assumingMemoryBound(to: Float.self)
        {
            let count = min(numFrames, Int(buffers[0].mDataByteSize) / MemoryLayout<Float>.size)
            for i in 0..<count {
                let l = Int16(max(-32768.0, min(32767.0, (leftRaw[i] * 32767.0).rounded())))
                let r = Int16(max(-32768.0, min(32767.0, (rightRaw[i] * 32767.0).rounded())))
                audioAccumulator.append(l)
                audioAccumulator.append(r)
            }
        } else if let raw = buffers[0].mData?.assumingMemoryBound(to: Float.self) {
            let channels = max(1, Int(asbd.mChannelsPerFrame))
            let totalFloats = Int(buffers[0].mDataByteSize) / MemoryLayout<Float>.size
            let count = min(numFrames, totalFloats / channels)
            for i in 0..<count {
                let l = Int16(max(-32768.0, min(32767.0, (raw[i * channels] * 32767.0).rounded())))
                let rVal = channels >= 2 ? raw[i * channels + 1] : raw[i * channels]
                let r = Int16(max(-32768.0, min(32767.0, (rVal * 32767.0).rounded())))
                audioAccumulator.append(l)
                audioAccumulator.append(r)
            }
        }

        // Emit crisp 10 ms chunks (480 stereo frames = 960 Int16 samples -> 486-byte ADPCM datagram).
        let chunkSamples = 960
        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let ptsUs = UInt64(max(0, (pts.seconds.isFinite ? pts.seconds : 0) * 1_000_000.0))
        while audioAccumulator.count >= chunkSamples {
            let chunk = Array(audioAccumulator.prefix(chunkSamples))
            audioAccumulator.removeFirst(chunkSamples)
            onAudioPcm16(chunk, ptsUs)
        }
    }

    private static func makeStreamConfiguration(
        for display: SCDisplay,
        displayRefreshHz: Double,
        targetFps: Int,
        resolutionPreset: CaptureResolutionPreset,
        capturesAudio: Bool = false
    ) -> SCStreamConfiguration {
        let captureSize = recommendedCaptureDimensions(for: display, preset: resolutionPreset)
        let cfg = SCStreamConfiguration()
        cfg.width = captureSize.width
        cfg.height = captureSize.height

        // Zero-copy NV12 VideoRange (`420v`) BT.709: 12 bpp (2.67x less memory bandwidth than 32-bit BGRA)
        // and native zero-copy format for VideoToolbox HEVC/H.264/AV1 encoders (matching crossdesk/Osmium).
        cfg.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        cfg.colorMatrix = CGDisplayStream.yCbCrMatrix_ITU_R_709_2
        cfg.colorSpaceName = CGColorSpace.sRGB

        // Explicitly pass `1 / effectiveFps` (e.g. 1/144) rather than `.zero`, which is more
        // consistent at unlocking 120/144Hz delivery across macOS ScreenCaptureKit releases.
        // 下限放到 1 FPS：静止画面节流会按协商的 static_fps（1..15）主动降到这里。
        let screenMax = max(30, Int(displayRefreshHz.rounded()))
        let effectiveFps = max(1, min(240, min(targetFps, screenMax)))
        cfg.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(effectiveFps))

        cfg.queueDepth = 8
        // Local loopback already displays the hardware cursor; avoid double cursor compositing overhead.
        cfg.showsCursor = false
        cfg.capturesAudio = capturesAudio
        if capturesAudio {
            cfg.sampleRate = 48_000
            cfg.channelCount = 2
            cfg.excludesCurrentProcessAudio = true
        }
        cfg.scalesToFit = false
        cfg.preservesAspectRatio = true
        cfg.shouldBeOpaque = true
        cfg.ignoreShadowsDisplay = true
        cfg.captureResolution = resolutionPreset == .nativeHiDPI ? .best : .nominal
        return cfg
    }

    private static func detectDisplayRefreshRate(displayID: CGDirectDisplayID) -> Double {
        if let mode = CGDisplayCopyDisplayMode(displayID), mode.refreshRate > 0 {
            return mode.refreshRate
        }
        return 60.0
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
