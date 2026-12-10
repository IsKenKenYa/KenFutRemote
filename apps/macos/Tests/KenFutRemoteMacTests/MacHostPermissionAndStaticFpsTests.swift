// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)
// 覆盖本次 ABI 升级与静止画面降帧新增的纯逻辑：权限位映射、静止帧率节流、内容签名、P010 渲染。

import CoreVideo
import Darwin
import Foundation
@preconcurrency import ScreenCaptureKit
import Testing
@testable import KenFutRemoteMac

@Suite("macOS 画面检测与 10-bit 渲染")
struct MacCaptureAndRenderingTests {
    @Test("内容签名只读取 16×9 网格亮度，画面变化能被检出")
    func lumaSignatureDetectsContentChange() {
        let width = 64
        let height = 36
        let bytesPerRow = width
        var dark = [UInt8](repeating: 10, count: bytesPerRow * height)
        let darkSignature = dark.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return [UInt8]() }
            return LocalScreenCaptureSource.lumaSignature(
                baseAddress: base,
                bytesPerRow: bytesPerRow,
                width: width,
                height: height
            )
        }
        #expect(darkSignature.count == LocalScreenCaptureSource.signatureColumns * LocalScreenCaptureSource.signatureRows)
        #expect(darkSignature.allSatisfy { $0 == 10 })

        // 只改一个被采样到的像素（x=8 是第 2 列采样点，y=4 是第 1 行采样点），签名必须变化。
        dark[4 * bytesPerRow + 8] = 200
        let changedSignature = dark.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return [UInt8]() }
            return LocalScreenCaptureSource.lumaSignature(
                baseAddress: base,
                bytesPerRow: bytesPerRow,
                width: width,
                height: height
            )
        }
        #expect(changedSignature != darkSignature)

        // 空尺寸不产生签名，避免除零。
        let emptySignature = darkSignature.withUnsafeBytes { raw -> [UInt8] in
            guard let base = raw.baseAddress else { return [] }
            return LocalScreenCaptureSource.lumaSignature(
                baseAddress: base,
                bytesPerRow: 0,
                width: 0,
                height: 0
            )
        }
        #expect(emptySignature.isEmpty)
    }

    @Test("dirtyRects 缺失视为未知、存在但为空表示整帧无像素改变")
    func dirtyRectsParsing() {
        #expect(LocalScreenCaptureSource.dirtyRects(from: nil) == nil)
        #expect(LocalScreenCaptureSource.dirtyRects(from: [[: ]]) == nil)

        let empty: [[SCStreamFrameInfo: Any]] = [[.dirtyRects: [NSValue]()]]
        #expect(LocalScreenCaptureSource.dirtyRects(from: empty)?.isEmpty == true)

        let rect = CGRect(x: 1, y: 2, width: 3, height: 4)
        let populated: [[SCStreamFrameInfo: Any]] = [[.dirtyRects: [NSValue(rect: rect)]]]
        #expect(LocalScreenCaptureSource.dirtyRects(from: populated) == [rect])
    }

    @Test("10-bit P010 渲染把中性灰还原成 R=G=B，并随亮度单调变亮")
    func p010NeutralGrayscaleIsMonotonic() throws {
        // BT.2020 中性色度位于 10-bit 刻度 512。
        let dark = try MetalStreamRenderer.renderOffscreenP010SelfTest(y10: 320, cb10: 512, cr10: 512)
        let bright = try MetalStreamRenderer.renderOffscreenP010SelfTest(y10: 768, cb10: 512, cr10: 512)

        #expect(abs(Int(dark.r) - Int(dark.g)) <= 2)
        #expect(abs(Int(dark.g) - Int(dark.b)) <= 2)
        #expect(abs(Int(bright.r) - Int(bright.g)) <= 2)
        #expect(abs(Int(bright.g) - Int(bright.b)) <= 2)
        #expect(bright.r > dark.r)
        #expect(dark.r > 0)
    }
}
