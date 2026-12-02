// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Hardware zero-copy VideoToolbox Annex-B HEVC/H.264 encoder & decoder for cross-machine `kfr-media-v1`.

import CoreMedia
import CoreVideo
import Foundation
import os
import VideoToolbox

private let kAnnexBStartCode: [UInt8] = [0x00, 0x00, 0x00, 0x01]

/// Encodes `ScreenCaptureKit` IOSurface NV12 `CVPixelBuffer` frames into Annex-B HEVC or H.264
/// using Apple Silicon hardware VideoToolbox with zero B-frame reordering (`MaxFrameDelayCount = 0`).
public final class VideoToolboxAnnexBEncoder: @unchecked Sendable {
    public typealias EncodedCallback = @Sendable (
        _ frameId: UInt64,
        _ ptsUs: UInt64,
        _ codecCode: UInt8,
        _ isIdr: Bool,
        _ width: UInt16,
        _ height: UInt16,
        _ annexB: Data
    ) -> Void

    private let lock = NSLock()
    private var session: VTCompressionSession?
    private let codec: VideoCodec
    private let width: Int
    private let height: Int
    private var nextFrameId: UInt64 = 1
    private var forceNextKeyframe = true
    private let onEncoded: EncodedCallback

    public init(
        codec: VideoCodec = .hevc,
        width: Int,
        height: Int,
        targetFps: Int,
        bitrateKbps: Int,
        onEncoded: @escaping EncodedCallback
    ) throws {
        self.codec = (codec == .av1) ? .hevc : codec // Apple M3/M4 HW encode supports HEVC & H.264
        self.width = max(2, (width / 2) * 2)
        self.height = max(2, (height / 2) * 2)
        self.onEncoded = onEncoded

        let cmCodec: CMVideoCodecType = (self.codec == .h264) ? kCMVideoCodecType_H264 : kCMVideoCodecType_HEVC
        var sessOpt: VTCompressionSession?
        let spec: [String: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder as String: true,
        ]
        let status = VTCompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            width: Int32(self.width),
            height: Int32(self.height),
            codecType: cmCodec,
            encoderSpecification: spec as CFDictionary,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: nil,
            refcon: nil,
            compressionSessionOut: &sessOpt
        )
        guard status == noErr, let sess = sessOpt else {
            throw NSError(domain: "KenFutRemote.VTEncoder", code: Int(status), userInfo: [
                NSLocalizedDescriptionKey: "VideoToolbox 硬件编码器创建失败 (OSStatus \(status))",
            ])
        }

        let fps = max(30, min(240, targetFps))
        let bps = max(1_000_000, min(500_000_000, bitrateKbps * 1000))
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_MaxFrameDelayCount, value: NSNumber(value: 0))
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: NSNumber(value: fps))
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_AverageBitRate, value: NSNumber(value: bps))
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: NSNumber(value: fps * 2))
        VTSessionSetProperty(sess, key: kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, value: NSNumber(value: 2.0))
        VTCompressionSessionPrepareToEncodeFrames(sess)
        self.session = sess
    }

    deinit {
        invalidate()
    }

    public func requestKeyframe() {
        lock.lock()
        forceNextKeyframe = true
        lock.unlock()
    }

    public func encode(pixelBuffer: CVPixelBuffer, ptsUs: UInt64) {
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
        let cb = self.onEncoded

        _ = VTCompressionSessionEncodeFrame(
            sess,
            imageBuffer: pixelBuffer,
            presentationTimeStamp: pts,
            duration: .invalid,
            frameProperties: props,
            infoFlagsOut: nil
        ) { status, _, sampleBuffer in
            guard status == noErr, let sampleBuffer else { return }
            guard let (annexB, isIdr) = Self.extractAnnexB(from: sampleBuffer, codec: codecLocal) else { return }
            let code: UInt8 = (codecLocal == .h264) ? 1 : 2
            cb(frameId, ptsUs, code, isIdr, w16, h16, annexB)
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

        if isIdr, let fmtDesc = CMSampleBufferGetFormatDescription(sampleBuffer) {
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

        var totalLen = 0
        var rawPtr: UnsafeMutablePointer<CChar>?
        guard CMBlockBufferGetDataPointer(dataBuf, atOffset: 0, lengthAtOffsetOut: nil, totalLengthOut: &totalLen, dataPointerOut: &rawPtr) == kCMBlockBufferNoErr,
              let rawPtr, totalLen > 4
        else { return nil }

        let bytes = UnsafeRawBufferPointer(start: rawPtr, count: totalLen)
        var offset = 0
        while offset + 4 <= totalLen {
            let naluLen = Int(
                (UInt32(bytes[offset]) << 24)
                | (UInt32(bytes[offset + 1]) << 16)
                | (UInt32(bytes[offset + 2]) << 8)
                | UInt32(bytes[offset + 3])
            )
            offset += 4
            guard naluLen > 0, offset + naluLen <= totalLen else { break }
            out.append(contentsOf: kAnnexBStartCode)
            out.append(bytes.baseAddress!.advanced(by: offset).assumingMemoryBound(to: UInt8.self), count: naluLen)
            offset += naluLen
        }
        return out.isEmpty ? nil : (out, isIdr)
    }
}

/// Decodes incoming Annex-B H.264 / HEVC bitstreams into zero-copy IOSurface NV12 `CVPixelBuffer`s
/// for direct presentation on `CAMetalDisplayLink`.
public final class VideoToolboxAnnexBDecoder: @unchecked Sendable {
    public typealias DecodedFrameCallback = @Sendable (CVPixelBuffer, UInt64) -> Void

    private let lock = NSLock()
    private var session: VTDecompressionSession?
    private var formatDesc: CMVideoFormatDescription?
    private var activeCodecCode: UInt8 = 0
    private var vps: Data?
    private var sps: Data?
    private var pps: Data?
    private let onDecoded: DecodedFrameCallback
    private let onDecodeError: (@Sendable () -> Void)?

    public init(
        onDecoded: @escaping DecodedFrameCallback,
        onDecodeError: (@Sendable () -> Void)? = nil
    ) {
        self.onDecoded = onDecoded
        self.onDecodeError = onDecodeError
    }

    deinit {
        invalidate()
    }

    public func decode(annexB: UnsafeBufferPointer<UInt8>, codecCode: UInt8, ptsUs: UInt64) {
        let nalus = Self.splitAnnexBNalus(annexB)
        guard !nalus.isEmpty else { return }

        lock.lock()
        if activeCodecCode != codecCode {
            resetSessionLocked()
            activeCodecCode = codecCode
        }

        var paramsChanged = false
        var frameNalus: [ArraySlice<UInt8>] = []

        for nalu in nalus where !nalu.isEmpty {
            let firstByte = nalu[nalu.startIndex]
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
                    frameNalus.append(nalu)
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
                    frameNalus.append(nalu)
                }
            }
        }

        if paramsChanged || session == nil {
            rebuildSessionLocked(codecCode: codecCode)
        }

        guard let sess = session, let fmt = formatDesc, !frameNalus.isEmpty else {
            let needsKeyframe = (session == nil && !frameNalus.isEmpty)
            lock.unlock()
            if needsKeyframe {
                onDecodeError?()
            }
            return
        }
        lock.unlock()

        // Pack VCL NALUs into 4-byte length-prefixed AVCC/HVCC block buffer.
        var totalBytes = 0
        for nalu in frameNalus { totalBytes += 4 + nalu.count }
        var avcc = Data(capacity: totalBytes)
        for nalu in frameNalus {
            var lenBE = UInt32(nalu.count).bigEndian
            withUnsafeBytes(of: &lenBE) { avcc.append(contentsOf: $0) }
            avcc.append(contentsOf: nalu)
        }

        var blockBufOpt: CMBlockBuffer?
        let createSt = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: avcc.count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: avcc.count,
            flags: 0,
            blockBufferOut: &blockBufOpt
        )
        guard createSt == kCMBlockBufferNoErr, let blockBuf = blockBufOpt else { return }
        _ = avcc.withUnsafeBytes { raw in
            CMBlockBufferReplaceDataBytes(
                with: raw.baseAddress!,
                blockBuffer: blockBuf,
                offsetIntoDestination: 0,
                dataLength: avcc.count
            )
        }

        var sampleOpt: CMSampleBuffer?
        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMTime(value: CMTimeValue(ptsUs), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        var sampleSize = avcc.count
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
            cb(imageBuffer, ptsUs)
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

    private func rebuildSessionLocked(codecCode: UInt8) {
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

        guard let fmt = newFmt else { return }
        if let old = session {
            VTDecompressionSessionInvalidate(old)
            session = nil
        }

        let dstAttrs: [String: Any] = [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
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
        if st == noErr, let decomp = decompOpt {
            self.formatDesc = fmt
            self.session = decomp
        }
    }

    private static func splitAnnexBNalus(_ buffer: UnsafeBufferPointer<UInt8>) -> [ArraySlice<UInt8>] {
        let bytes = Array(buffer)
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
        var out: [ArraySlice<UInt8>] = []
        out.reserveCapacity(starts.count)
        for idx in 0..<starts.count {
            let bodyStart = starts[idx].offset + starts[idx].codeLen
            let bodyEnd = (idx + 1 < starts.count) ? starts[idx + 1].offset : n
            if bodyStart < bodyEnd {
                out.append(bytes[bodyStart..<bodyEnd])
            }
        }
        return out
    }
}
