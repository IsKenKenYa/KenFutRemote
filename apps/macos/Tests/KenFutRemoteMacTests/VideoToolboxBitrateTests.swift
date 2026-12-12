import CoreVideo
import Foundation
import os
import Testing
@testable import KenFutRemoteMac

struct VideoToolboxBitrateTests {
    @Test func changesBitrateOnHighEntropyNV12() throws {
        let width = 1280
        let height = 720
        let frames = OSAllocatedUnfairLock(initialState: [UInt64: (bytes: Int, keyframe: Bool)]())
        let errors = OSAllocatedUnfairLock(initialState: [String]())
        let encoder = try VideoToolboxAnnexBEncoder(
            codec: .hevc, width: width, height: height, targetFps: 30, bitrateKbps: 10_000,
            onEncodeError: { message in errors.withLock { $0.append(message) } }
        ) { id, _, _, keyframe, _, _, data, _, _, _, _ in
            frames.withLock { $0[id] = (data.count, keyframe) }
        }
        var random: UInt32 = 0x17c4_9b3a
        let tileW = width + 256
        let tileH = height + 256
        var lumaCanvas = [UInt8](repeating: 0, count: tileW * tileH)
        for row in stride(from: 0, to: tileH, by: 2) {
            for col in stride(from: 0, to: tileW, by: 2) {
                random ^= random << 13
                random ^= random >> 17
                random ^= random << 5
                let v = UInt8(16 + (random % 220))
                let base = row * tileW + col
                lumaCanvas[base] = v
                lumaCanvas[base + 1] = v
                lumaCanvas[base + tileW] = v
                lumaCanvas[base + tileW + 1] = v
            }
        }
        var uvCanvas = [UInt8](repeating: 128, count: (tileW * tileH) / 2)
        for i in stride(from: 0, to: uvCanvas.count, by: 4) {
            random ^= random << 13
            random ^= random >> 17
            random ^= random << 5
            uvCanvas[i] = UInt8(48 + (random & 0x9f))
            uvCanvas[i + 1] = UInt8(48 + ((random >> 8) & 0x9f))
            uvCanvas[i + 2] = uvCanvas[i]
            uvCanvas[i + 3] = uvCanvas[i + 1]
        }
        for index in 0..<60 {
            if index == 30 {
                encoder.setBitrate(kbps: 80_000)
            }
            var buffer: CVPixelBuffer?
            let attributes = [kCVPixelBufferIOSurfacePropertiesKey as String: [:]] as CFDictionary
            let createStatus = CVPixelBufferCreate(
                kCFAllocatorDefault, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                attributes, &buffer
            )
            try #require(createStatus == kCVReturnSuccess)
            let pixelBuffer = try #require(buffer)
            let lockStatus = CVPixelBufferLockBaseAddress(pixelBuffer, [])
            try #require(lockStatus == kCVReturnSuccess)
            let phase = index % 30
            let shiftX = (phase * 7) % 240
            let shiftY = (phase * 5) % 240
            let yBase = try #require(CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0))
            let yStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0)
            let yPtr = yBase.assumingMemoryBound(to: UInt8.self)
            lumaCanvas.withUnsafeBufferPointer { src in
                for row in 0..<height {
                    let srcOff = (row + shiftY) * tileW + shiftX
                    memcpy(yPtr.advanced(by: row * yStride), src.baseAddress!.advanced(by: srcOff), width)
                }
            }
            let uvBase = try #require(CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1))
            let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1)
            let uvPtr = uvBase.assumingMemoryBound(to: UInt8.self)
            let uvShiftX = (shiftX / 2) * 2
            let uvShiftY = shiftY / 2
            uvCanvas.withUnsafeBufferPointer { src in
                for row in 0..<(height / 2) {
                    let srcOff = (row + uvShiftY) * tileW + uvShiftX
                    memcpy(uvPtr.advanced(by: row * uvStride), src.baseAddress!.advanced(by: srcOff), width)
                }
            }
            let unlockStatus = CVPixelBufferUnlockBaseAddress(pixelBuffer, [])
            try #require(unlockStatus == kCVReturnSuccess)
            encoder.encode(pixelBuffer: pixelBuffer, ptsUs: UInt64(index) * 1_000_000 / 30)
            Thread.sleep(forTimeInterval: 1.0 / 30)
        }
        encoder.flush()

        let output = frames.withLock { $0 }
        let low = (1...30).compactMap { output[UInt64($0)]?.bytes }.reduce(0, +)
        let high = (31...60).compactMap { output[UInt64($0)]?.bytes }.reduce(0, +)
        print("Swift HEVC VideoToolbox: 10 Mbps = \(low) bytes, 80 Mbps = \(high) bytes, ratio = \(Double(high) / Double(low))x")
        #expect(errors.withLock { $0 }.isEmpty)
        #expect(output.count == 60)
        #expect(output[31]?.keyframe == true)
        #expect(low > 0 && high >= 4 * low)
    }
}
