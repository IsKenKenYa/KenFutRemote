// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 离屏 GPU 自检：把 BGRA / NV12 / 10-bit P010 像素缓冲经真实 Metal 管线渲染到离屏目标再读回中心像素，
// 供诊断测试验证着色器与零拷贝纹理路径（不依赖任何窗口或显示链路）。

import CoreVideo
import Foundation
import Metal

extension MetalStreamRenderer {
    static func renderOffscreenSelfTest(
        bgraColor: (b: UInt8, g: UInt8, r: UInt8, a: UInt8),
        width: Int = 64,
        height: Int = 64
    ) throws -> (b: UInt8, g: UInt8, r: UInt8, a: UInt8) {
        guard let device = MTLCreateSystemDefaultDevice() else {
            throw MetalRendererError.noMetalDevice
        }
        guard let queue = device.makeCommandQueue() else {
            throw MetalRendererError.commandQueueCreationFailed
        }
        let pipelines = try buildPipelines(device: device).get()

        var cache: CVMetalTextureCache?
        let cacheStatus = CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
        guard cacheStatus == kCVReturnSuccess, let cache else {
            throw MetalRendererError.textureCacheCreationFailed(cacheStatus)
        }

        let attrs: [String: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var pixelBufferOpt: CVPixelBuffer?
        let pbStatus = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_32BGRA,
            attrs as CFDictionary,
            &pixelBufferOpt
        )
        guard pbStatus == kCVReturnSuccess, let pixelBuffer = pixelBufferOpt else {
            throw MetalRendererError.textureCreationFailed(pbStatus)
        }

        CVPixelBufferLockBaseAddress(pixelBuffer, [])
        if let base = CVPixelBufferGetBaseAddress(pixelBuffer) {
            let bytesPerRow = CVPixelBufferGetBytesPerRow(pixelBuffer)
            for y in 0..<height {
                let row = base.advanced(by: y * bytesPerRow).assumingMemoryBound(to: UInt8.self)
                for x in 0..<width {
                    let offset = x * 4
                    row[offset] = bgraColor.b
                    row[offset + 1] = bgraColor.g
                    row[offset + 2] = bgraColor.r
                    row[offset + 3] = bgraColor.a
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pixelBuffer, [])

        var cvTex: CVMetalTexture?
        let texStatus = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, .bgra8Unorm, width, height, 0, &cvTex
        )
        guard texStatus == kCVReturnSuccess,
              let cvTex,
              let srcTex = CVMetalTextureGetTexture(cvTex)
        else {
            throw MetalRendererError.textureCreationFailed(texStatus)
        }

        let dstTex = try makeOffscreenTarget(device: device, width: width, height: height)
        guard let cmd = queue.makeCommandBuffer() else {
            throw MetalRendererError.offscreenTextureFailed
        }

        var scale = SIMD2<Float>(1.0, 1.0)
        let pass = makeClearPass(target: dstTex)
        if let encoder = cmd.makeRenderCommandEncoder(descriptor: pass) {
            encoder.setRenderPipelineState(pipelines.bgra)
            encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
            encoder.setFragmentTexture(srcTex, index: 0)
            encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
            encoder.endEncoding()
        }
        cmd.commit()
        cmd.waitUntilCompleted()

        CVMetalTextureCacheFlush(cache, 0)
        return readCenterPixel(from: dstTex, width: width, height: height)
    }

    static func renderOffscreenNV12SelfTest(
        yVal: UInt8,
        cbVal: UInt8,
        crVal: UInt8,
        width: Int = 64,
        height: Int = 64
    ) throws -> (b: UInt8, g: UInt8, r: UInt8, a: UInt8) {
        guard let device = MTLCreateSystemDefaultDevice() else {
            throw MetalRendererError.noMetalDevice
        }
        guard let queue = device.makeCommandQueue() else {
            throw MetalRendererError.commandQueueCreationFailed
        }
        let pipelines = try buildPipelines(device: device).get()

        var cache: CVMetalTextureCache?
        let cacheStatus = CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
        guard cacheStatus == kCVReturnSuccess, let cache else {
            throw MetalRendererError.textureCacheCreationFailed(cacheStatus)
        }

        let attrs: [String: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var pixelBufferOpt: CVPixelBuffer?
        let pbStatus = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            attrs as CFDictionary,
            &pixelBufferOpt
        )
        guard pbStatus == kCVReturnSuccess, let pixelBuffer = pixelBufferOpt else {
            throw MetalRendererError.textureCreationFailed(pbStatus)
        }

        CVPixelBufferLockBaseAddress(pixelBuffer, [])
        if let yBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0) {
            let yStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0)
            for y in 0..<height {
                memset(yBase.advanced(by: y * yStride), Int32(yVal), width)
            }
        }
        if let uvBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1) {
            let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1)
            let uvH = height / 2
            let uvW = width / 2
            for y in 0..<uvH {
                let row = uvBase.advanced(by: y * uvStride).assumingMemoryBound(to: UInt8.self)
                for x in 0..<uvW {
                    row[x * 2] = cbVal
                    row[x * 2 + 1] = crVal
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pixelBuffer, [])

        var cvTexY: CVMetalTexture?
        var cvTexUV: CVMetalTexture?
        let sY = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, .r8Unorm, width, height, 0, &cvTexY
        )
        let sUV = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, .rg8Unorm, width / 2, height / 2, 1, &cvTexUV
        )
        guard sY == kCVReturnSuccess, sUV == kCVReturnSuccess,
              let cvTexY, let cvTexUV,
              let texY = CVMetalTextureGetTexture(cvTexY),
              let texUV = CVMetalTextureGetTexture(cvTexUV)
        else {
            throw MetalRendererError.textureCreationFailed(sY != kCVReturnSuccess ? sY : sUV)
        }

        let dstTex = try makeOffscreenTarget(device: device, width: width, height: height)
        guard let cmd = queue.makeCommandBuffer() else {
            throw MetalRendererError.offscreenTextureFailed
        }

        var scale = SIMD2<Float>(1.0, 1.0)
        var ycbcr = YCbCrUniforms.fullRange
        let pass = makeClearPass(target: dstTex)
        if let encoder = cmd.makeRenderCommandEncoder(descriptor: pass) {
            encoder.setRenderPipelineState(pipelines.nv12)
            encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
            encoder.setFragmentTexture(texY, index: 0)
            encoder.setFragmentTexture(texUV, index: 1)
            encoder.setFragmentBytes(&ycbcr, length: MemoryLayout<YCbCrUniforms>.stride, index: 0)
            encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
            encoder.endEncoding()
        }
        cmd.commit()
        cmd.waitUntilCompleted()

        CVMetalTextureCacheFlush(cache, 0)
        return readCenterPixel(from: dstTex, width: width, height: height)
    }

    /// 10-bit P010 (`x420`) 离屏校验：验证 HDR10 着色器能读取 16-bit 高位存放的 10-bit 平面，
    /// 并把中性灰正确还原成 R=G=B。
    static func renderOffscreenP010SelfTest(
        y10: UInt16,
        cb10: UInt16,
        cr10: UInt16,
        width: Int = 64,
        height: Int = 64
    ) throws -> (b: UInt8, g: UInt8, r: UInt8, a: UInt8) {
        guard let device = MTLCreateSystemDefaultDevice() else {
            throw MetalRendererError.noMetalDevice
        }
        guard let queue = device.makeCommandQueue() else {
            throw MetalRendererError.commandQueueCreationFailed
        }
        let pipelines = try buildPipelines(device: device).get()

        var cache: CVMetalTextureCache?
        let cacheStatus = CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
        guard cacheStatus == kCVReturnSuccess, let cache else {
            throw MetalRendererError.textureCacheCreationFailed(cacheStatus)
        }

        let attrs: [String: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var pixelBufferOpt: CVPixelBuffer?
        let pbStatus = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
            attrs as CFDictionary,
            &pixelBufferOpt
        )
        guard pbStatus == kCVReturnSuccess, let pixelBuffer = pixelBufferOpt else {
            throw MetalRendererError.textureCreationFailed(pbStatus)
        }

        // 10 bit 样本存放在 16 bit 高位，与 VideoToolbox 的 P010 输出保持一致。
        func stored(_ value10: UInt16) -> UInt16 { min(value10, 1023) << 6 }

        CVPixelBufferLockBaseAddress(pixelBuffer, [])
        if let yBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0) {
            let yStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0)
            for y in 0..<height {
                let row = yBase.advanced(by: y * yStride).assumingMemoryBound(to: UInt16.self)
                for x in 0..<width {
                    row[x] = stored(y10)
                }
            }
        }
        if let uvBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1) {
            let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1)
            let uvH = height / 2
            let uvW = width / 2
            for y in 0..<uvH {
                let row = uvBase.advanced(by: y * uvStride).assumingMemoryBound(to: UInt16.self)
                for x in 0..<uvW {
                    row[x * 2] = stored(cb10)
                    row[x * 2 + 1] = stored(cr10)
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pixelBuffer, [])

        var cvTexY: CVMetalTexture?
        var cvTexUV: CVMetalTexture?
        let sY = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, .r16Unorm, width, height, 0, &cvTexY
        )
        let sUV = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, .rg16Unorm, width / 2, height / 2, 1, &cvTexUV
        )
        guard sY == kCVReturnSuccess, sUV == kCVReturnSuccess,
              let cvTexY, let cvTexUV,
              let texY = CVMetalTextureGetTexture(cvTexY),
              let texUV = CVMetalTextureGetTexture(cvTexUV)
        else {
            throw MetalRendererError.textureCreationFailed(sY != kCVReturnSuccess ? sY : sUV)
        }

        let dstTex = try makeOffscreenTarget(device: device, width: width, height: height)
        guard let cmd = queue.makeCommandBuffer() else {
            throw MetalRendererError.offscreenTextureFailed
        }

        var scale = SIMD2<Float>(1.0, 1.0)
        var ycbcr = YCbCrUniforms.videoRange10Bit
        let pass = makeClearPass(target: dstTex)
        if let encoder = cmd.makeRenderCommandEncoder(descriptor: pass) {
            encoder.setRenderPipelineState(pipelines.nv12Hdr)
            encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
            encoder.setFragmentTexture(texY, index: 0)
            encoder.setFragmentTexture(texUV, index: 1)
            encoder.setFragmentBytes(&ycbcr, length: MemoryLayout<YCbCrUniforms>.stride, index: 0)
            encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
            encoder.endEncoding()
        }
        cmd.commit()
        cmd.waitUntilCompleted()

        CVMetalTextureCacheFlush(cache, 0)
        return readCenterPixel(from: dstTex, width: width, height: height)
    }

    private static func makeOffscreenTarget(
        device: MTLDevice,
        width: Int,
        height: Int
    ) throws -> MTLTexture {
        let desc = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm,
            width: width,
            height: height,
            mipmapped: false
        )
        desc.usage = [.renderTarget, .shaderRead]
        desc.storageMode = .shared
        guard let tex = device.makeTexture(descriptor: desc) else {
            throw MetalRendererError.offscreenTextureFailed
        }
        return tex
    }

    private static func makeClearPass(target: MTLTexture) -> MTLRenderPassDescriptor {
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].storeAction = .store
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
        return pass
    }

    private static func readCenterPixel(
        from tex: MTLTexture,
        width: Int,
        height: Int
    ) -> (b: UInt8, g: UInt8, r: UInt8, a: UInt8) {
        var pixel = [UInt8](repeating: 0, count: 4)
        tex.getBytes(
            &pixel,
            bytesPerRow: width * 4,
            from: MTLRegionMake2D(width / 2, height / 2, 1, 1),
            mipmapLevel: 0
        )
        return (b: pixel[0], g: pixel[1], r: pixel[2], a: pixel[3])
    }
}
