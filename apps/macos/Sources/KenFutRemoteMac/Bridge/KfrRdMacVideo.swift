import CoreVideo
import Foundation

final class KfrRdMacVideo: Sendable {
    private let renderer: StreamRenderController
    private let decoder: VideoToolboxAnnexBDecoder
    private let reportError: @Sendable (String) -> Void

    init(renderer: StreamRenderController, reportError: @escaping @Sendable (String) -> Void) {
        self.renderer = renderer
        self.reportError = reportError
        decoder = VideoToolboxAnnexBDecoder(onSetupError: reportError) { buffer, _, _, _, _ in
            renderer.submitPixelBuffer(buffer)
        }
    }

    func attach(bridge: KfrRdBridge, session: UInt64) {
        bridge.setVideoCallback(session, { _, rawKind, data, length, width, height, pts, _, context in
            guard let context, let data else { return }
            let sink = Unmanaged<KfrRdMacVideo>.fromOpaque(context).takeUnretainedValue()
            switch KfrRdVideoFrameKind(rawValue: rawKind) {
            case .pixelBuffer:
                let buffer = Unmanaged<CVPixelBuffer>.fromOpaque(UnsafeRawPointer(data)).takeUnretainedValue()
                sink.renderer.submitPixelBuffer(buffer)
            case .h264, .h265:
                guard let byteCount = Int(exactly: length), byteCount > 0 else { return }
                let code = rawKind == KfrRdVideoFrameKind.h264.rawValue ? KfrStreamCodecCode.h264 : KfrStreamCodecCode.hevc
                sink.decoder.decode(
                    annexB: UnsafeBufferPointer(start: data, count: byteCount), codecCode: code,
                    ptsUs: pts, frameWidth: width, frameHeight: height
                )
            default:
                sink.reportError("远端发送了当前 Mac 无法显示的画面格式。")
            }
        }, context: Unmanaged.passUnretained(self).toOpaque())
    }

    func invalidate() {
        decoder.waitForFrames()
        decoder.invalidate()
    }
}
