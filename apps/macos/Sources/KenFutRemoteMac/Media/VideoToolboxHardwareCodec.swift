// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Hardware zero-copy VideoToolbox Annex-B H.264 / HEVC / AV1 encoder & decoder for cross-machine `kfr-media-v1`.

import CoreMedia
import CoreVideo
import Foundation
import os
import VideoToolbox

private let kAnnexBStartCode: [UInt8] = [0x00, 0x00, 0x00, 0x01]

/// 编码/解码能力探测与配置失败。全部带可操作的中文说明，直接展示到界面。
public enum VideoToolboxCodecError: LocalizedError, Sendable, Equatable {
    case encoderUnavailable(codec: VideoCodec, osStatus: Int32)
    case encoderPrepareFailed(codec: VideoCodec, osStatus: Int32)
    case profileLevelRejected(codec: VideoCodec, osStatus: Int32)
    case bitrateRejected(codec: VideoCodec, property: String, osStatus: Int32)
    case decoderUnavailable(codec: VideoCodec, pixelFormat: String, osStatus: Int32)

    public var errorDescription: String? {
        switch self {
        case .encoderUnavailable(let codec, let status):
            "VideoToolbox 无法创建 \(codec.displayName) 硬件编码器（OSStatus \(status)）。请在对端把视频编码格式改为 H.264 或 HEVC 后重新发起串流。"
        case .encoderPrepareFailed(let codec, let status):
            "VideoToolbox \(codec.displayName) 编码器初始化失败（OSStatus \(status)）。请结束串流后重试，仍失败请在对端改选 H.264。"
        case .profileLevelRejected(let codec, let status):
            "VideoToolbox \(codec.displayName) 编码器不接受协商出的 Profile Level（OSStatus \(status)）。请在对端关闭 HDR10 / 4:4:4 后重新连接。"
        case .bitrateRejected(let codec, let property, let status):
            "VideoToolbox \(codec.displayName) 无法设置 \(property)（OSStatus \(status)）。请调整码率后重试。"
        case .decoderUnavailable(let codec, let pixelFormat, let status):
            "VideoToolbox 无法创建 \(codec.displayName) 解码器（输出格式 \(pixelFormat)，OSStatus \(status)）。请在对端把视频编码格式改为 H.264 或 HEVC。"
        }
    }
}

/// `kfr_stream.h` 的 `KFR_STREAM_CODEC_*` 取值，host/client 帧头共用。
enum KfrStreamCodecCode {
    static let h264: UInt8 = 1
    static let hevc: UInt8 = 2
    static let av1: UInt8 = 3

    static func code(for codec: VideoCodec) -> UInt8 {
        switch codec {
        case .h264: h264
        case .hevc: hevc
        case .av1: av1
        }
    }

    /// 把宿主会话回调里的 codec 码换回本地 codec；未知码返回 nil，由调用方显式报错。
    static func codec(fromFrameCode code: UInt8) -> VideoCodec? {
        switch code {
        case h264: .h264
        case hevc: .hevc
        case av1: .av1
        default: nil
        }
    }
}

/// Annex-B 编码器：把 `ScreenCaptureKit` 的 IOSurface NV12 `CVPixelBuffer` 编成零拷贝 Annex-B 码流。
///
/// 低延迟约束：`RealTime` + `AllowFrameReordering = false` + `MaxFrameDelayCount = 0` 保证不做任何
/// B 帧重排；`PrioritizeEncodingSpeedOverQuality` 在 240 FPS 下优先保证出帧时延。
/// codec 选择完全跟随协商结果，AV1 不可用时抛错交由上层能力掩码降级，绝不静默替换成别的 codec。
public final class VideoToolboxAnnexBEncoder: @unchecked Sendable {
    public typealias EncodedCallback = @Sendable (
        _ frameId: UInt64,
        _ ptsUs: UInt64,
        _ codecCode: UInt8,
        _ isIdr: Bool,
        _ width: UInt16,
        _ height: UInt16,
        _ annexB: Data,
        _ captureStartUs: UInt64,
        _ captureDoneUs: UInt64,
        _ encodeStartUs: UInt64,
        _ encodeDoneUs: UInt64
    ) -> Void

    private let lock = NSLock()
    private var session: VTCompressionSession?
    private let codec: VideoCodec
    private let width: Int
    private let height: Int
    private let targetFps: Int
    private var bitrateKbps: Int
    private let chroma444: Bool
    private let hdr10: Bool
    private var nextFrameId: UInt64 = 1
    private var forceNextKeyframe = true
    private var lastAutoResetAt: CFAbsoluteTime = 0
    private let onEncoded: EncodedCallback
    private let onEncodeError: (@Sendable (String) -> Void)?

    /// 判断 VideoToolbox 返回的状态码是否意味着硬件编码会话失效（例如休眠唤醒或 WindowServer 重置），
    /// 命中时需要重建 `VTCompressionSession` 并强制输出 IDR 关键帧。
    public static func shouldResetEncoderSession(for status: OSStatus) -> Bool {
        status == kVTVideoEncoderMalfunctionErr || status == kVTInvalidSessionErr
    }

    /// 探测硬件编码器能否真正为 `codec` 建立会话，host 只把探测通过的 codec 写进能力掩码。
    /// 明确要求硬件编码器，避免把软件编码器当成“已证明可用”的能力上报。
    public static func isHardwareEncoderAvailable(codec: VideoCodec, width: Int, height: Int) -> Bool {
        let spec: [String: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder as String: true,
            kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder as String: true,
        ]
        var session: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            width: Int32(max(2, (width / 2) * 2)),
            height: Int32(max(2, (height / 2) * 2)),
            codecType: cmCodecType(for: codec),
            encoderSpecification: spec as CFDictionary,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: nil,
            refcon: nil,
            compressionSessionOut: &session
        )
        guard status == noErr, let session else { return false }
        VTCompressionSessionInvalidate(session)
        return true
    }

    static func cmCodecType(for codec: VideoCodec) -> CMVideoCodecType {
        switch codec {
        case .h264: kCMVideoCodecType_H264
        case .hevc: kCMVideoCodecType_HEVC
        case .av1: kCMVideoCodecType_AV1
        }
    }

    /// Profile Level 必须与协商出的 codec / 位深一致：HDR10 走 HEVC Main10，SDR 走 HEVC Main。
    /// AV1 与 4:4:4 HEVC 在 VideoToolbox 没有可用的公开常量，保持编码器默认值。
    private static func profileLevel(
        for codec: VideoCodec,
        chroma444: Bool,
        hdr10: Bool
    ) -> CFString? {
        switch codec {
        case .h264:
            return kVTProfileLevel_H264_High_AutoLevel
        case .hevc:
            if hdr10 { return kVTProfileLevel_HEVC_Main10_AutoLevel }
            if chroma444 { return nil }
            return kVTProfileLevel_HEVC_Main_AutoLevel
        case .av1:
            return nil
        }
    }

    public init(
        codec: VideoCodec = .hevc,
        width: Int,
        height: Int,
        targetFps: Int,
        bitrateKbps: Int,
        chroma444: Bool = false,
        hdr10: Bool = false,
        onEncodeError: (@Sendable (String) -> Void)? = nil,
        onEncoded: @escaping EncodedCallback
    ) throws {
        self.codec = codec
        self.width = max(2, (width / 2) * 2)
        self.height = max(2, (height / 2) * 2)
        self.targetFps = max(1, min(240, targetFps))
        self.bitrateKbps = min(max(bitrateKbps, 1_000), 500_000)
        self.chroma444 = chroma444
        self.hdr10 = hdr10
        self.onEncoded = onEncoded
        self.onEncodeError = onEncodeError
        self.session = try Self.createConfiguredSession(
            codec: codec,
            width: self.width,
            height: self.height,
            targetFps: self.targetFps,
            bitrateKbps: self.bitrateKbps,
            chroma444: chroma444,
            hdr10: hdr10
        )
    }

    private static func createConfiguredSession(
        codec: VideoCodec,
        width: Int,
        height: Int,
        targetFps: Int,
        bitrateKbps: Int,
        chroma444: Bool,
        hdr10: Bool
    ) throws -> VTCompressionSession {
        let cmCodec = Self.cmCodecType(for: codec)
        let hardwareSpec: [String: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder as String: true,
        ]
        var specs = [hardwareSpec, [:]]
        // Apple 的低延迟码控模式使用 H.264 High Profile。HEVC 通过会话属性关闭帧重排。
        if codec == .h264 {
            var lowLatencySpec = hardwareSpec
            lowLatencySpec[kVTVideoEncoderSpecification_EnableLowLatencyRateControl as String] = true
            specs.insert(lowLatencySpec, at: 0)
        }

        var sessOpt: VTCompressionSession?
        var lastStatus: OSStatus = noErr
        for spec in specs {
            var candidate: VTCompressionSession?
            let st = VTCompressionSessionCreate(
                allocator: kCFAllocatorDefault,
                width: Int32(width),
                height: Int32(height),
                codecType: cmCodec,
                encoderSpecification: spec.isEmpty ? nil : (spec as CFDictionary),
                imageBufferAttributes: nil,
                compressedDataAllocator: nil,
                outputCallback: nil,
                refcon: nil,
                compressionSessionOut: &candidate
            )
            lastStatus = st
            if st == noErr, let candidate {
                sessOpt = candidate
                break
            }
        }
        guard let sess = sessOpt else {
            throw VideoToolboxCodecError.encoderUnavailable(codec: codec, osStatus: lastStatus)
        }

        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_MaxFrameDelayCount, value: NSNumber(value: 0))
        VTSessionSetProperty(
            sess,
            key: kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
            value: kCFBooleanTrue
        )
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: NSNumber(value: targetFps))
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: NSNumber(value: targetFps * 2))
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, value: NSNumber(value: 2.0))

        if let profile = Self.profileLevel(for: codec, chroma444: chroma444, hdr10: hdr10) {
            let profileStatus = VTSessionSetProperty(
                sess,
                key: kVTCompressionPropertyKey_ProfileLevel,
                value: profile
            )
            guard profileStatus == noErr else {
                VTCompressionSessionInvalidate(sess)
                throw VideoToolboxCodecError.profileLevelRejected(codec: codec, osStatus: profileStatus)
            }
        }

        let averageStatus = Self.setAverageBitRate(sess, kbps: bitrateKbps)
        guard averageStatus == noErr else {
            VTCompressionSessionInvalidate(sess)
            throw VideoToolboxCodecError.bitrateRejected(
                codec: codec, property: "AverageBitRate", osStatus: averageStatus
            )
        }
        let limitStatus = Self.setDataRateLimit(sess, kbps: bitrateKbps)
        guard limitStatus == noErr || limitStatus == kVTPropertyNotSupportedErr else {
            VTCompressionSessionInvalidate(sess)
            throw VideoToolboxCodecError.bitrateRejected(
                codec: codec, property: "DataRateLimits", osStatus: limitStatus
            )
        }

        let prepareStatus = VTCompressionSessionPrepareToEncodeFrames(sess)
        guard prepareStatus == noErr else {
            VTCompressionSessionInvalidate(sess)
            throw VideoToolboxCodecError.encoderPrepareFailed(codec: codec, osStatus: prepareStatus)
        }
        return sess
    }

    /// 硬件编码会话失效后原地重建并强制下一帧发送 IDR 关键帧（1 秒内防抖避免死循环）。
    @discardableResult
    public func resetSessionIfNeeded(for status: OSStatus) -> Bool {
        resetSessionIfNeeded(for: status, failedSessionID: nil)
    }

    private func resetSessionIfNeeded(for status: OSStatus, failedSessionID: ObjectIdentifier?) -> Bool {
        guard Self.shouldResetEncoderSession(for: status) else { return false }
        let now = CFAbsoluteTimeGetCurrent()
        lock.lock()
        guard let oldSession = session,
              failedSessionID == nil || failedSessionID == ObjectIdentifier(oldSession),
              now - lastAutoResetAt >= 1.0 else {
            lock.unlock()
            return false
        }
        lastAutoResetAt = now
        let bitrateKbps = self.bitrateKbps
        session = nil
        lock.unlock()

        VTCompressionSessionInvalidate(oldSession)
        do {
            let rebuilt = try Self.createConfiguredSession(
                codec: codec,
                width: width,
                height: height,
                targetFps: targetFps,
                bitrateKbps: bitrateKbps,
                chroma444: chroma444,
                hdr10: hdr10
            )
            lock.lock()
            session = rebuilt
            forceNextKeyframe = true
            lock.unlock()
            return true
        } catch {
            onEncodeError?("VideoToolbox 硬件会话自动重建失败：\(error.localizedDescription)")
            return false
        }
    }

    deinit {
        invalidate()
    }

    public func setBitrate(kbps: Int) {
        let target = min(max(kbps, 1_000), 500_000)
        lock.lock()
        guard let oldSession = session, target != bitrateKbps else {
            lock.unlock()
            return
        }
        do {
            session = try Self.createConfiguredSession(
                codec: codec, width: width, height: height, targetFps: targetFps,
                bitrateKbps: target, chroma444: chroma444, hdr10: hdr10
            )
            bitrateKbps = target
            forceNextKeyframe = true
            lock.unlock()
        } catch {
            lock.unlock()
            onEncodeError?(error.localizedDescription)
            return
        }
        let status = VTCompressionSessionCompleteFrames(oldSession, untilPresentationTimeStamp: .invalid)
        VTCompressionSessionInvalidate(oldSession)
        if status != noErr {
            onEncodeError?("VideoToolbox 切换码率时未能完成旧会话的编码帧（OSStatus \(status)）。")
        }
    }

    private static func setAverageBitRate(_ session: VTCompressionSession, kbps: Int) -> OSStatus {
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AverageBitRate, value: NSNumber(value: kbps * 1_000))
    }

    private static func setDataRateLimit(_ session: VTCompressionSession, kbps: Int) -> OSStatus {
        let limits = [NSNumber(value: kbps * 125), NSNumber(value: 1.0)]
        return VTSessionSetProperty(session, key: kVTCompressionPropertyKey_DataRateLimits, value: limits as CFArray)
    }

    public func requestKeyframe() {
        lock.lock()
        forceNextKeyframe = true
        lock.unlock()
    }

    public func encode(
        pixelBuffer: CVPixelBuffer,
        ptsUs: UInt64,
        captureStartUs: UInt64 = 0,
        captureDoneUs: UInt64 = 0,
        timingNowUs: (@Sendable () -> UInt64)? = nil
    ) {
        lock.lock()
        guard let sess = session else {
            lock.unlock()
            return
        }
        let frameId = nextFrameId
        nextFrameId &+= 1
        let needIdr = forceNextKeyframe
        forceNextKeyframe = false
        lock.unlock()

        let pts = CMTime(value: CMTimeValue(ptsUs), timescale: 1_000_000)
        var props: CFDictionary?
        if needIdr {
            props = [kVTEncodeFrameOptionKey_ForceKeyFrame as String: true] as CFDictionary
        }
        let codecLocal = self.codec
        let w16 = UInt16(min(Int(UInt16.max), width))
        let h16 = UInt16(min(Int(UInt16.max), height))
        let code = KfrStreamCodecCode.code(for: codecLocal)
        let cb = self.onEncoded
        let errCb = onEncodeError
        let encodeStartUs = timingNowUs?() ?? 0
        let sessionID = ObjectIdentifier(sess)

        let submitStatus = VTCompressionSessionEncodeFrame(
            sess,
            imageBuffer: pixelBuffer,
            presentationTimeStamp: pts,
            duration: CMTime(value: 1, timescale: Int32(targetFps)),
            frameProperties: props,
            infoFlagsOut: nil
        ) { [weak self] status, flags, sampleBuffer in
            guard status == noErr else {
                if self?.resetSessionIfNeeded(for: status, failedSessionID: sessionID) == true {
                    errCb?("VideoToolbox \(codecLocal.displayName) 遇到会话失效（OSStatus \(status)），已自动重建硬件编码器并请求关键帧。")
                } else {
                    errCb?("VideoToolbox \(codecLocal.displayName) 编码回调失败（OSStatus \(status)），已跳过该帧。")
                }
                return
            }
            guard !flags.contains(.frameDropped), let sampleBuffer else { return }
            guard let (annexB, isIdr) = Self.extractAnnexB(from: sampleBuffer, codec: codecLocal) else {
                errCb?("VideoToolbox \(codecLocal.displayName) 编码输出无法转换为 Annex-B，已跳过该帧。")
                return
            }
            let encodeDoneUs = timingNowUs?() ?? 0
            cb(
                frameId, ptsUs, code, isIdr, w16, h16, annexB,
                captureStartUs, captureDoneUs, encodeStartUs, encodeDoneUs
            )
        }
        if submitStatus != noErr {
            if resetSessionIfNeeded(for: submitStatus, failedSessionID: sessionID) {
                errCb?("VideoToolbox \(codecLocal.displayName) 提交编码帧触发硬件重置（OSStatus \(submitStatus)），已自动重建编码器。")
            } else {
                errCb?("VideoToolbox \(codecLocal.displayName) 提交编码帧失败（OSStatus \(submitStatus)），请在对端降低分辨率或帧率后重试。")
            }
        }
    }

    public func flush() {
        lock.lock()
        let sess = session
        lock.unlock()
        if let sess {
            VTCompressionSessionCompleteFrames(sess, untilPresentationTimeStamp: .invalid)
        }
    }

    public func invalidate() {
        lock.lock()
        let sess = session
        session = nil
        lock.unlock()
        if let sess {
            VTCompressionSessionInvalidate(sess)
        }
    }

    /// Converts VideoToolbox length-prefixed HVCC/AVCC `CMSampleBuffer` into Annex-B (`00 00 00 01`)
    /// with VPS/SPS/PPS parameter sets prepended on every IDR frame.
    private static func extractAnnexB(from sampleBuffer: CMSampleBuffer, codec: VideoCodec) -> (Data, Bool)? {
        guard let dataBuf = CMSampleBufferGetDataBuffer(sampleBuffer) else { return nil }
        var isIdr = true
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[CFString: Any]],
           let first = attachments.first,
           let notSync = first[kCMSampleAttachmentKey_NotSync] as? Bool
        {
            isIdr = !notSync
        }

        var out = Data()
        out.reserveCapacity(CMBlockBufferGetDataLength(dataBuf) + 128)

        // AV1 没有 VPS/SPS/PPS 形式的外带参数集：序列头 OBU 就在首个关键帧负载内，无需前置拼接。
        if isIdr, codec != .av1, let fmtDesc = CMSampleBufferGetFormatDescription(sampleBuffer) {
            if codec == .hevc {
                var paramCount = 0
                if CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    fmtDesc, parameterSetIndex: 0, parameterSetPointerOut: nil, parameterSetSizeOut: nil,
                    parameterSetCountOut: &paramCount, nalUnitHeaderLengthOut: nil
                ) == noErr {
                    for i in 0..<paramCount {
                        var ptr: UnsafePointer<UInt8>?
                        var size = 0
                        if CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                            fmtDesc, parameterSetIndex: i, parameterSetPointerOut: &ptr, parameterSetSizeOut: &size,
                            parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil
                        ) == noErr, let ptr, size > 0 {
                            out.append(contentsOf: kAnnexBStartCode)
                            out.append(ptr, count: size)
                        }
                    }
                }
            } else {
                var paramCount = 0
                if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    fmtDesc, parameterSetIndex: 0, parameterSetPointerOut: nil, parameterSetSizeOut: nil,
                    parameterSetCountOut: &paramCount, nalUnitHeaderLengthOut: nil
                ) == noErr {
                    for i in 0..<paramCount {
                        var ptr: UnsafePointer<UInt8>?
                        var size = 0
                        if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                            fmtDesc, parameterSetIndex: i, parameterSetPointerOut: &ptr, parameterSetSizeOut: &size,
                            parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil
                        ) == noErr, let ptr, size > 0 {
                            out.append(contentsOf: kAnnexBStartCode)
                            out.append(ptr, count: size)
                        }
                    }
                }
            }
        }

        let payloadSize = CMBlockBufferGetDataLength(dataBuf)
        guard payloadSize > 0 else { return nil }
        let prefixSize = out.count
        out.count += payloadSize
        let valid = out.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) in
            guard let dest = bytes.baseAddress?.advanced(by: prefixSize),
                  CMBlockBufferCopyDataBytes(dataBuf, atOffset: 0, dataLength: payloadSize, destination: dest) == noErr
            else { return false }
            if codec == .av1 { return true }
            var offset = 0
            while offset < payloadSize {
                guard payloadSize - offset >= 4 else { return false }
                let size = Int(UInt32(bigEndian: dest.loadUnaligned(fromByteOffset: offset, as: UInt32.self)))
                guard size > 0, size <= payloadSize - offset - 4 else { return false }
                dest.storeBytes(of: UInt32(1).bigEndian, toByteOffset: offset, as: UInt32.self)
                offset += 4 + size
            }
            return true
        }
        return valid ? (out, isIdr) : nil
    }
}

/// Decodes incoming Annex-B H.264 / HEVC bitstreams into zero-copy IOSurface `CVPixelBuffer`s
/// (8-bit NV12 for SDR, 10-bit P010 / `x420` when the stream negotiated HDR10) for direct
/// presentation on `CAMetalDisplayLink`.
public final class VideoToolboxAnnexBDecoder: @unchecked Sendable {
    public typealias DecodedFrameCallback = @Sendable (
        _ pixelBuffer: CVPixelBuffer,
        _ ptsUs: UInt64,
        _ frameId: UInt64,
        _ decodeStartUs: UInt64,
        _ decodeDoneUs: UInt64
    ) -> Void

    private let lock = NSLock()
    private var session: VTDecompressionSession?
    private var formatDesc: CMVideoFormatDescription?
    private var activeCodecCode: UInt8 = 0
    private var activeAv1Width: Int32 = 0
    private var activeAv1Height: Int32 = 0
    private var vps: Data?
    private var sps: Data?
    private var pps: Data?
    private var hdr10Output = false
    private var didReportUnsupportedAV1 = false
    private let onDecoded: DecodedFrameCallback
    private let onDecodeError: (@Sendable () -> Void)?
    private let onSetupError: (@Sendable (String) -> Void)?

    /// `hdr10 == true` 时向 VideoToolbox 申请 10-bit 4:2:0（P010 / `x420`）输出；
    /// 否则用 8-bit NV12，避免 SDR 会话无谓扩到 16 位通道。
    public init(
        hdr10: Bool = false,
        onSetupError: (@Sendable (String) -> Void)? = nil,
        onDecoded: @escaping DecodedFrameCallback,
        onDecodeError: (@Sendable () -> Void)? = nil
    ) {
        self.hdr10Output = hdr10
        self.onDecoded = onDecoded
        self.onDecodeError = onDecodeError
        self.onSetupError = onSetupError
    }

    deinit {
        invalidate()
    }

    /// 依据对端帧头协商结果切换 8-bit / 10-bit 输出；切换后由下一个关键帧重建解码会话。
    public func setHdr10Output(_ enabled: Bool) {
        lock.lock()
        let changed = hdr10Output != enabled
        hdr10Output = enabled
        if changed {
            resetSessionLocked()
        }
        lock.unlock()
    }

    public func decode(
        annexB: UnsafeBufferPointer<UInt8>,
        codecCode: UInt8,
        ptsUs: UInt64,
        frameId: UInt64 = 0,
        decodeStartUs: UInt64 = 0,
        timingNowUs: (@Sendable () -> UInt64)? = nil,
        frameWidth: UInt32 = 0,
        frameHeight: UInt32 = 0
    ) {
        // AV1 传输原始 OBU 流，不包含 H.264/HEVC 的 Annex-B 起始码，必须在 splitAnnexBNalus 之前分流。
        if codecCode == KfrStreamCodecCode.av1 {
            guard VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1) else {
                lock.lock()
                let firstReport = !didReportUnsupportedAV1
                didReportUnsupportedAV1 = true
                let report = onSetupError
                lock.unlock()
                if firstReport {
                    report?("当前 Mac 硬件不支持 AV1 硬解（需要 Apple M3/M4 或支持 AV1 的芯片），请在对端切换为 HEVC 或 H.264。")
                }
                return
            }
            decodeAV1Sample(
                annexB: annexB,
                ptsUs: ptsUs,
                frameId: frameId,
                decodeStartUs: decodeStartUs,
                timingNowUs: timingNowUs,
                frameWidth: frameWidth,
                frameHeight: frameHeight
            )
            return
        }

        let nalus = Self.splitAnnexBNalus(annexB)
        guard !nalus.isEmpty else { return }

        lock.lock()
        if activeCodecCode != codecCode {
            resetSessionLocked()
            activeCodecCode = codecCode
        }

        var paramsChanged = false
        var frameNalus: [Range<Int>] = []

        for range in nalus {
            let nalu = annexB[range]
            let firstByte = annexB[range.lowerBound]
            if codecCode == 2 { // HEVC
                let nalType = (firstByte >> 1) & 0x3F
                if nalType == 32 {
                    let d = Data(nalu)
                    if vps != d { vps = d; paramsChanged = true }
                } else if nalType == 33 {
                    let d = Data(nalu)
                    if sps != d { sps = d; paramsChanged = true }
                } else if nalType == 34 {
                    let d = Data(nalu)
                    if pps != d { pps = d; paramsChanged = true }
                } else if nalType <= 31 {
                    frameNalus.append(range)
                }
            } else if codecCode == 1 { // H.264
                let nalType = firstByte & 0x1F
                if nalType == 7 {
                    let d = Data(nalu)
                    if sps != d { sps = d; paramsChanged = true }
                } else if nalType == 8 {
                    let d = Data(nalu)
                    if pps != d { pps = d; paramsChanged = true }
                } else if nalType == 1 || nalType == 5 {
                    frameNalus.append(range)
                }
            }
        }

        var setupError: String?
        if paramsChanged || session == nil {
            setupError = rebuildSessionLocked(codecCode: codecCode)
        }

        guard let sess = session, let fmt = formatDesc, !frameNalus.isEmpty else {
            let needsKeyframe = (setupError == nil && session == nil && !frameNalus.isEmpty)
            lock.unlock()
            if let setupError {
                onSetupError?(setupError)
            }
            if needsKeyframe {
                onDecodeError?()
            }
            return
        }
        lock.unlock()
        if let setupError {
            onSetupError?(setupError)
        }

        // 回调结束后原始负载会被释放，直接写入由 VideoToolbox 持有的 CMBlockBuffer。
        let totalBytes = frameNalus.reduce(0) { $0 + 4 + $1.count }
        var blockBufOpt: CMBlockBuffer?
        let createSt = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: totalBytes,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: totalBytes,
            flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &blockBufOpt
        )
        var target: UnsafeMutablePointer<CChar>?
        guard createSt == noErr, let blockBuf = blockBufOpt, let input = annexB.baseAddress,
              CMBlockBufferGetDataPointer(blockBuf, atOffset: 0, lengthAtOffsetOut: nil,
                                          totalLengthOut: nil, dataPointerOut: &target) == noErr,
              let target
        else {
            onDecodeError?()
            return
        }
        var dest = UnsafeMutableRawPointer(target)
        for range in frameNalus {
            let length = UInt32(range.count).bigEndian
            withUnsafeBytes(of: length) {
                UnsafeMutableRawBufferPointer(start: dest, count: 4).copyMemory(from: $0)
            }
            dest.advanced(by: 4).copyMemory(from: input.advanced(by: range.lowerBound), byteCount: range.count)
            dest += 4 + range.count
        }

        var sampleOpt: CMSampleBuffer?
        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMTime(value: CMTimeValue(ptsUs), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        var sampleSize = totalBytes
        let sampleSt = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuf,
            formatDescription: fmt,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleOpt
        )
        guard sampleSt == noErr, let sample = sampleOpt else {
            onDecodeError?()
            return
        }

        let cb = onDecoded
        let errCb = onDecodeError
        let submitStatus = VTDecompressionSessionDecodeFrame(
            sess,
            sampleBuffer: sample,
            flags: [._EnableAsynchronousDecompression],
            infoFlagsOut: nil
        ) { status, _, imageBuffer, _, _ in
            guard status == noErr, let imageBuffer else {
                errCb?()
                return
            }
            let decodeDoneUs = timingNowUs?() ?? 0
            cb(imageBuffer, ptsUs, frameId, decodeStartUs, decodeDoneUs)
        }
        if submitStatus != noErr {
            errCb?()
        }
    }

    private func decodeAV1Sample(
        annexB: UnsafeBufferPointer<UInt8>,
        ptsUs: UInt64,
        frameId: UInt64,
        decodeStartUs: UInt64,
        timingNowUs: (@Sendable () -> UInt64)?,
        frameWidth: UInt32,
        frameHeight: UInt32
    ) {
        guard let baseAddress = annexB.baseAddress, annexB.count > 0 else { return }
        let width = Int32(frameWidth > 0 ? frameWidth : 1920)
        let height = Int32(frameHeight > 0 ? frameHeight : 1080)
        lock.lock()
        if activeCodecCode != KfrStreamCodecCode.av1
            || activeAv1Width != width
            || activeAv1Height != height
        {
            resetSessionLocked()
            activeCodecCode = KfrStreamCodecCode.av1
            activeAv1Width = width
            activeAv1Height = height
        }
        if formatDesc == nil {
            var descOpt: CMVideoFormatDescription?
            let av1cBytes = Data([0x81, 0x04, 0x0C, 0x00])
            let ext: [String: Any] = [
                kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms as String: [
                    "av1C": av1cBytes,
                ],
            ]
            let st = CMVideoFormatDescriptionCreate(
                allocator: kCFAllocatorDefault,
                codecType: kCMVideoCodecType_AV1,
                width: width,
                height: height,
                extensions: ext as CFDictionary,
                formatDescriptionOut: &descOpt
            )
            if st == noErr, let desc = descOpt {
                formatDesc = desc
                let pixelFormat = hdr10Output
                    ? kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
                    : kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
                let attrs: [String: Any] = [
                    kCVPixelBufferPixelFormatTypeKey as String: pixelFormat,
                    kCVPixelBufferMetalCompatibilityKey as String: true,
                    kCVPixelBufferIOSurfacePropertiesKey as String: [String: Any](),
                ]
                let decoderSpec: [String: Any] = [
                    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder as String: true,
                    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder as String: true,
                ]
                var sessOpt: VTDecompressionSession?
                let sst = VTDecompressionSessionCreate(
                    allocator: kCFAllocatorDefault,
                    formatDescription: desc,
                    decoderSpecification: decoderSpec as CFDictionary,
                    imageBufferAttributes: attrs as CFDictionary,
                    outputCallback: nil,
                    decompressionSessionOut: &sessOpt
                )
                if sst == noErr, let sess = sessOpt {
                    session = sess
                }
            }
        }
        guard let fmt = formatDesc, let sess = session else {
            lock.unlock()
            onDecodeError?()
            return
        }
        lock.unlock()

        var blockBufOpt: CMBlockBuffer?
        let createSt = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: annexB.count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: annexB.count,
            flags: 0,
            blockBufferOut: &blockBufOpt
        )
        guard createSt == noErr, let blockBuf = blockBufOpt else { return }
        CMBlockBufferReplaceDataBytes(
            with: baseAddress,
            blockBuffer: blockBuf,
            offsetIntoDestination: 0,
            dataLength: annexB.count
        )

        var sampleOpt: CMSampleBuffer?
        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMTime(value: CMTimeValue(ptsUs), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        var sampleSize = annexB.count
        let sampleSt = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuf,
            formatDescription: fmt,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleOpt
        )
        guard sampleSt == noErr, let sample = sampleOpt else { return }

        let cb = onDecoded
        let errCb = onDecodeError
        let submitStatus = VTDecompressionSessionDecodeFrame(
            sess,
            sampleBuffer: sample,
            flags: [._EnableAsynchronousDecompression],
            infoFlagsOut: nil
        ) { status, _, imageBuffer, _, _ in
            guard status == noErr, let imageBuffer else {
                errCb?()
                return
            }
            let decodeDoneUs = timingNowUs?() ?? 0
            cb(imageBuffer, ptsUs, frameId, decodeStartUs, decodeDoneUs)
        }
        if submitStatus != noErr {
            errCb?()
        }
    }

    public func waitForFrames() {
        lock.lock()
        let sess = session
        lock.unlock()
        if let sess {
            VTDecompressionSessionWaitForAsynchronousFrames(sess)
        }
    }

    public func invalidate() {
        lock.lock()
        resetSessionLocked()
        lock.unlock()
    }

    private func resetSessionLocked() {
        if let sess = session {
            VTDecompressionSessionInvalidate(sess)
            session = nil
        }
        formatDesc = nil
        vps = nil
        sps = nil
        pps = nil
    }

    /// 按当前参数集重建解码会话；返回需要在锁外上报给界面的错误说明。
    private func rebuildSessionLocked(codecCode: UInt8) -> String? {
        var newFmt: CMVideoFormatDescription?
        if codecCode == 2, let vps, let sps, let pps {
            let arrays = [Array(vps), Array(sps), Array(pps)]
            let sizes = arrays.map(\.count)
            arrays[0].withUnsafeBufferPointer { p0 in
                arrays[1].withUnsafeBufferPointer { p1 in
                    arrays[2].withUnsafeBufferPointer { p2 in
                        let ptrs: [UnsafePointer<UInt8>] = [p0.baseAddress!, p1.baseAddress!, p2.baseAddress!]
                        _ = CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                            allocator: kCFAllocatorDefault,
                            parameterSetCount: 3,
                            parameterSetPointers: ptrs,
                            parameterSetSizes: sizes,
                            nalUnitHeaderLength: 4,
                            extensions: nil,
                            formatDescriptionOut: &newFmt
                        )
                    }
                }
            }
        } else if codecCode == 1, let sps, let pps {
            let arrays = [Array(sps), Array(pps)]
            let sizes = arrays.map(\.count)
            arrays[0].withUnsafeBufferPointer { p0 in
                arrays[1].withUnsafeBufferPointer { p1 in
                    let ptrs: [UnsafePointer<UInt8>] = [p0.baseAddress!, p1.baseAddress!]
                    _ = CMVideoFormatDescriptionCreateFromH264ParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: 2,
                        parameterSetPointers: ptrs,
                        parameterSetSizes: sizes,
                        nalUnitHeaderLength: 4,
                        formatDescriptionOut: &newFmt
                    )
                }
            }
        }

        guard let fmt = newFmt else { return nil }
        if let old = session {
            VTDecompressionSessionInvalidate(old)
            session = nil
        }

        // HDR10 码流必须按 10-bit 输出，否则 VideoToolbox 会以 8-bit 近似而丢掉高动态范围；
        // 10-bit 建会话失败时直接报错，不在内部悄悄换成 8-bit。
        let pixelFormat = hdr10Output
            ? kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
            : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        let dstAttrs: [String: Any] = [
            kCVPixelBufferPixelFormatTypeKey as String: pixelFormat,
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var decompOpt: VTDecompressionSession?
        let st = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: fmt,
            decoderSpecification: [
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder as String: true,
            ] as CFDictionary,
            imageBufferAttributes: dstAttrs as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &decompOpt
        )
        guard st == noErr, let decomp = decompOpt else {
            let codec: VideoCodec = (codecCode == 1) ? .h264 : .hevc
            let formatName = hdr10Output ? "10-bit P010" : "8-bit NV12"
            return VideoToolboxCodecError
                .decoderUnavailable(codec: codec, pixelFormat: formatName, osStatus: st)
                .localizedDescription
        }
        self.formatDesc = fmt
        self.session = decomp
        return nil
    }

    private static func splitAnnexBNalus(_ bytes: UnsafeBufferPointer<UInt8>) -> [Range<Int>] {
        let n = bytes.count
        var starts: [(offset: Int, codeLen: Int)] = []
        var i = 0
        while i + 2 < n {
            if bytes[i] == 0 && bytes[i + 1] == 0 {
                if bytes[i + 2] == 1 {
                    starts.append((i, 3))
                    i += 3
                    continue
                } else if i + 3 < n && bytes[i + 2] == 0 && bytes[i + 3] == 1 {
                    starts.append((i, 4))
                    i += 4
                    continue
                }
            }
            i += 1
        }
        guard !starts.isEmpty else { return [] }
        var out: [Range<Int>] = []
        out.reserveCapacity(starts.count)
        for idx in 0..<starts.count {
            let bodyStart = starts[idx].offset + starts[idx].codeLen
            let bodyEnd = (idx + 1 < starts.count) ? starts[idx + 1].offset : n
            if bodyStart < bodyEnd {
                out.append(bodyStart..<bodyEnd)
            }
        }
        return out
    }
}
