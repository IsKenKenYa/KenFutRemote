// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import AppKit

public struct RemoteDisplayDescriptor: Codable, Sendable, Equatable, Identifiable {
    public var id: UInt32 { index }
    public let index: UInt32
    public let name: String
    public let width: UInt32
    public let height: UInt32
    public let refresh_hz: UInt16
    public let refreshRateHz: Int
    public let isVirtual: Bool
    public let is_primary: Bool

    private enum CodingKeys: String, CodingKey {
        case index, name, width, height
        case refresh_hz
        case refreshRateHz = "refresh_rate_hz"
        case isVirtual = "is_virtual"
        case is_primary
    }

    public init(
        index: UInt32,
        name: String,
        width: UInt32,
        height: UInt32,
        refresh_hz: UInt16,
        refreshRateHz: Int? = nil,
        isVirtual: Bool = false,
        is_primary: Bool
    ) {
        self.index = index
        self.name = name
        self.width = width
        self.height = height
        self.refresh_hz = refresh_hz
        self.refreshRateHz = refreshRateHz ?? Int(refresh_hz)
        self.isVirtual = isVirtual
        self.is_primary = is_primary
    }

    public init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        index = try values.decode(UInt32.self, forKey: .index)
        name = try values.decode(String.self, forKey: .name)
        width = try values.decode(UInt32.self, forKey: .width)
        height = try values.decode(UInt32.self, forKey: .height)
        let decodedRate = try values.decodeIfPresent(Int.self, forKey: .refreshRateHz)
        let decodedLegacy = try values.decodeIfPresent(UInt16.self, forKey: .refresh_hz)
        let resolvedRate = decodedRate ?? Int(decodedLegacy ?? 60)
        refreshRateHz = max(0, resolvedRate)
        refresh_hz = decodedLegacy ?? UInt16(clamping: refreshRateHz)
        isVirtual = try values.decodeIfPresent(Bool.self, forKey: .isVirtual) ?? false
        is_primary = try values.decodeIfPresent(Bool.self, forKey: .is_primary) ?? false
    }

    public var label: String {
        let hz = refreshRateHz > 0 ? refreshRateHz : Int(refresh_hz)
        let suffix = isVirtual ? " · 虚拟屏" : ""
        return "\(name) (\(width)×\(height) · \(hz)Hz\(suffix))"
    }
}

actor MacClipboardSyncController {
    enum LocalClipboardContent: Equatable, Sendable {
        case text(String)
        case image(Data)
    }

    static let maxImageBytes = 6 * 1024 * 1024

    private static let generalPasteboard = ClipboardPasteboard(name: .general)
    private let pasteboard: ClipboardPasteboard
    private var lastChangeCount: Int?

    init(pasteboardName: NSPasteboard.Name = .general) {
        pasteboard = pasteboardName == .general ? Self.generalPasteboard : ClipboardPasteboard(name: pasteboardName)
    }

    func beginPolling() async {
        let count = await pasteboard.changeCount()
        if !Task.isCancelled { lastChangeCount = count }
    }

    func applyRemoteText(_ text: String) async {
        await pasteboard.applyRemoteText(text)
    }

    func applyRemoteImage(_ pngData: Data) async {
        await pasteboard.applyRemoteImage(pngData)
    }

    func pollLocalText() async -> String? {
        let change = await pasteboard.localChange(since: lastChangeCount)
        guard !Task.isCancelled else { return nil }
        lastChangeCount = change.count
        return change.text
    }

    func pollLocalContent() async -> LocalClipboardContent? {
        let change = await pasteboard.localContentChange(since: lastChangeCount)
        guard !Task.isCancelled else { return nil }
        lastChangeCount = change.count
        return change.content
    }

    // 共用写入记录，避免把一个会话收到的内容发送给另一个会话。
    private actor ClipboardPasteboard {
        let name: NSPasteboard.Name
        private var remoteChangeCount: Int?
        private var board: NSPasteboard { name == .general ? .general : NSPasteboard(name: name) }

        init(name: NSPasteboard.Name) { self.name = name }

        func changeCount() -> Int { board.changeCount }

        func applyRemoteText(_ text: String) {
            guard !Task.isCancelled, !text.isEmpty else { return }
            let pasteboard = board
            let count = pasteboard.clearContents()
            if pasteboard.setString(text, forType: .string) { remoteChangeCount = count }
        }

        func applyRemoteImage(_ pngData: Data) {
            guard !Task.isCancelled, !pngData.isEmpty, pngData.count <= MacClipboardSyncController.maxImageBytes else {
                return
            }
            let pasteboard = board
            let count = pasteboard.clearContents()
            if pasteboard.setData(pngData, forType: .png) { remoteChangeCount = count }
        }

        func localChange(since previous: Int?) -> (count: Int?, text: String?) {
            let pasteboard = board
            let count = pasteboard.changeCount
            guard let previous, previous != count, remoteChangeCount != count else {
                return (count, nil)
            }
            let text = pasteboard.string(forType: .string)
            guard pasteboard.changeCount == count else { return (previous, nil) }
            return (count, text.flatMap { $0.isEmpty ? nil : $0 })
        }

        func localContentChange(since previous: Int?) -> (count: Int?, content: LocalClipboardContent?) {
            let pasteboard = board
            let count = pasteboard.changeCount
            guard let previous, previous != count, remoteChangeCount != count else {
                return (count, nil)
            }
            if let text = pasteboard.string(forType: .string), !text.isEmpty {
                guard pasteboard.changeCount == count else { return (previous, nil) }
                return (count, .text(text))
            }
            if let png = pasteboard.data(forType: .png), !png.isEmpty {
                guard pasteboard.changeCount == count else { return (previous, nil) }
                guard png.count <= MacClipboardSyncController.maxImageBytes else { return (count, nil) }
                return (count, .image(png))
            }
            if let tiff = pasteboard.data(forType: .tiff), !tiff.isEmpty,
               let bitmap = NSBitmapImageRep(data: tiff),
               let png = bitmap.representation(using: .png, properties: [:]),
               !png.isEmpty {
                guard pasteboard.changeCount == count else { return (previous, nil) }
                guard png.count <= MacClipboardSyncController.maxImageBytes else { return (count, nil) }
                return (count, .image(png))
            }
            guard pasteboard.changeCount == count else { return (previous, nil) }
            return (count, nil)
        }
    }
}

@MainActor
public enum MacCursorShapeHelper {
    public static let hiddenCursor = NSCursor(
        image: NSImage(size: NSSize(width: 1, height: 1), flipped: false) { _ in true }, hotSpot: .zero
    )

    public static func nsCursor(for shape: String) -> NSCursor? {
        switch shape {
        case "i_beam": return .iBeam
        case "pointing_hand": return .pointingHand
        case "crosshair": return .crosshair
        case "resize_left_right": return .resizeLeftRight
        case "resize_up_down": return .resizeUpDown
        case "open_hand": return .openHand
        case "closed_hand": return .closedHand
        case "not_allowed": return .operationNotAllowed
        case "hidden": return hiddenCursor
        default: return .arrow
        }
    }

    /// 将 RGBA8888 字节数组解码为 macOS 硬件光标（hotSpot 以左上角为原点）。
    public static func makeHardwareCursor(
        rgbaData: Data,
        width: Int,
        height: Int,
        hotX: Int,
        hotY: Int,
        scale: CGFloat = 1,
        backingScaleFactor: CGFloat = 1
    ) -> NSCursor? {
        guard width > 0, height > 0, width <= 512, height <= 512 else { return nil }
        let bytesPerRow = width * 4
        let expectedBytes = bytesPerRow * height
        guard rgbaData.count >= expectedBytes else { return nil }
        let pixelData = rgbaData.count == expectedBytes ? rgbaData : rgbaData.prefix(expectedBytes)
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue)
        guard let provider = CGDataProvider(data: pixelData as CFData),
              let cgImage = CGImage(
                  width: width,
                  height: height,
                  bitsPerComponent: 8,
                  bitsPerPixel: 32,
                  bytesPerRow: bytesPerRow,
                  space: colorSpace,
                  bitmapInfo: bitmapInfo,
                  provider: provider,
                  decode: nil,
                  shouldInterpolate: false,
                  intent: .defaultIntent
              ) else { return nil }
        let pointScale = scale / backingScaleFactor
        let image = NSImage(cgImage: cgImage, size: NSSize(width: CGFloat(width) * pointScale,
                                                          height: CGFloat(height) * pointScale))
        let clampedX = max(0, min(width - 1, hotX))
        let clampedY = max(0, min(height - 1, hotY))
        return NSCursor(image: image, hotSpot: NSPoint(x: CGFloat(clampedX) * pointScale,
                                                       y: CGFloat(clampedY) * pointScale))
    }

    // scale 表示一个远端像素在画面中占用的 backing 像素数。
    static func scaled(_ cursor: NSCursor, by scale: CGFloat, backingScaleFactor: CGFloat = 1) -> NSCursor {
        let pointScale = scale / backingScaleFactor
        guard pointScale != 1, let image = cursor.image.copy() as? NSImage else { return cursor }
        image.size = NSSize(width: image.size.width * pointScale, height: image.size.height * pointScale)
        let hotSpot = NSPoint(x: cursor.hotSpot.x * pointScale, y: cursor.hotSpot.y * pointScale)
        return NSCursor(image: image, hotSpot: hotSpot)
    }
}

/// 按 `cursor_id` 缓存远端硬件光标，避免重复 Base64 解码与 CGImage 分配。
@MainActor
public final class MacHardwareCursorCache {
    private var entries: [UInt64: NSCursor] = [:]
    private var order: [UInt64] = []
    private let maxEntries: Int

    public init(maxEntries: Int = 128) {
        self.maxEntries = max(1, maxEntries)
    }

    public func cachedCursor(id: UInt64, scale: CGFloat = 1) -> NSCursor? {
        entries[id].map { MacCursorShapeHelper.scaled($0, by: scale) }
    }

    public func cursor(for shape: KfrRdCursorShape, scale: CGFloat = 1) -> NSCursor? {
        if let cached = cachedCursor(id: shape.cursorId, scale: scale) {
            return cached
        }
        guard let rgbaData = Data(base64Encoded: shape.colorsBase64),
              let cursor = MacCursorShapeHelper.makeHardwareCursor(
                  rgbaData: rgbaData,
                  width: shape.width,
                  height: shape.height,
                  hotX: shape.hotx,
                  hotY: shape.hoty
              ) else {
            return nil
        }
        entries[shape.cursorId] = cursor
        order.append(shape.cursorId)
        if order.count > maxEntries {
            let evicted = order.removeFirst()
            entries.removeValue(forKey: evicted)
        }
        return MacCursorShapeHelper.scaled(cursor, by: scale)
    }

    public func clear() {
        entries.removeAll()
        order.removeAll()
    }
}
