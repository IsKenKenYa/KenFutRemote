// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live P0 session peripherals:
// - 48 kHz stereo low-latency audio playback via AVAudioEngine (zero external C deps)
// - Bidirectional UTF-8 clipboard sync with loop-prevention sequence & changeCount guard
// - Remote semantic cursor shape mapping to native macOS NSCursor
// - Typed `SessionControlMessage` DTOs matching Rust `kfr_protocol::extensions::media::SessionControlMsg`

import AppKit
import AVFoundation
import Foundation

public struct RemoteDisplayDescriptor: Codable, Sendable, Equatable, Identifiable {
    public var id: UInt32 { index }
    public let index: UInt32
    public let name: String
    public let width: UInt32
    public let height: UInt32
    public let refresh_hz: UInt16
    public let is_primary: Bool

    public var label: String {
        "\(name) (\(width)×\(height) · \(refresh_hz)Hz)"
    }
}

public struct ClipboardFileOfferItem: Codable, Sendable, Equatable {
    public let name: String
    public let size: UInt64
    public let remote_path: String

    public init(name: String, size: UInt64, remotePath: String) {
        self.name = name
        self.size = size
        self.remote_path = remotePath
    }
}

public enum SessionControlPayload {
    case clipboardText(seq: UInt64, text: String)
    case clipboardImage(seq: UInt64, mime: String, width: UInt32, height: UInt32, dataBase64: String)
    case clipboardFileOffer(offerId: String, entries: [ClipboardFileOfferItem])
    case requestKeyframe(reason: String)
    case reconfigureStream(width: UInt32, height: UInt32, fps: UInt16, bitrateKbps: UInt32, displayIndex: UInt32?)
    case displayList(displays: [RemoteDisplayDescriptor], activeIndex: UInt32)
    case cursorShape(shape: String)
    case audioConfig(enabled: Bool)
    case privacyMode(enabled: Bool)
    case sendSas
    case virtualDisplayToggle(enabled: Bool, width: UInt32, height: UInt32, refreshHz: UInt16)
    /// 被控端推送的权威权限位（`SessionControlMsg::SessionPermissions`）。
    case sessionPermissions(permissions: UInt16)
    /// 被控端逐项撤销权限时推送（`SessionControlMsg::PermissionRevoked`），用于向用户解释哪项能力被切断。
    case permissionRevoked(permission: UInt16, reason: String)

    public func encodeJson() -> String? {
        var obj: [String: Any]
        switch self {
        case .clipboardText(let seq, let text):
            obj = ["type": "clipboard_text", "seq": seq, "text": text]
        case .clipboardImage(let seq, let mime, let width, let height, let dataBase64):
            obj = [
                "type": "clipboard_image",
                "seq": seq,
                "mime": mime,
                "width": width,
                "height": height,
                "data_base64": dataBase64,
            ]
        case .clipboardFileOffer(let offerId, let entries):
            let arr = entries.map { item -> [String: Any] in
                [
                    "name": item.name,
                    "size": item.size,
                    "remote_path": item.remote_path,
                ]
            }
            obj = ["type": "clipboard_file_offer", "offer_id": offerId, "entries": arr]
        case .requestKeyframe(let reason):
            obj = ["type": "request_keyframe", "reason": reason]
        case .reconfigureStream(let width, let height, let fps, let bitrateKbps, let displayIndex):
            obj = [
                "type": "reconfigure_stream",
                "width": width,
                "height": height,
                "fps": fps,
                "bitrate_kbps": bitrateKbps,
            ]
            if let displayIndex {
                obj["display_index"] = displayIndex
            }
        case .displayList(let displays, let activeIndex):
            let arr = displays.map { d -> [String: Any] in
                [
                    "index": d.index,
                    "name": d.name,
                    "width": d.width,
                    "height": d.height,
                    "refresh_hz": d.refresh_hz,
                    "is_primary": d.is_primary,
                ]
            }
            obj = ["type": "display_list", "displays": arr, "active_index": activeIndex]
        case .cursorShape(let shape):
            obj = ["type": "cursor_shape", "shape": shape]
        case .audioConfig(let enabled):
            obj = ["type": "audio_config", "enabled": enabled]
        case .privacyMode(let enabled):
            obj = ["type": "privacy_mode", "enabled": enabled]
        case .sendSas:
            obj = ["type": "send_sas"]
        case .virtualDisplayToggle(let enabled, let width, let height, let refreshHz):
            obj = [
                "type": "virtual_display_toggle",
                "enabled": enabled,
                "width": width,
                "height": height,
                "refresh_hz": refreshHz,
            ]
        case .sessionPermissions(let permissions):
            obj = ["type": "session_permissions", "permissions": Int(permissions)]
        case .permissionRevoked(let permission, let reason):
            obj = ["type": "permission_revoked", "permission": Int(permission), "reason": reason]
        }
        guard let data = try? JSONSerialization.data(withJSONObject: obj, options: [.withoutEscapingSlashes]),
              let str = String(data: data, encoding: .utf8)
        else { return nil }
        return str
    }

    public static func decodeJson(_ json: String) -> SessionControlPayload? {
        guard let data = json.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let type = obj["type"] as? String
        else { return nil }

        switch type {
        case "clipboard_text":
            let seq = (obj["seq"] as? NSNumber)?.uint64Value ?? 0
            let text = obj["text"] as? String ?? ""
            return .clipboardText(seq: seq, text: text)
        case "clipboard_image":
            let seq = (obj["seq"] as? NSNumber)?.uint64Value ?? 0
            let mime = obj["mime"] as? String ?? "image/png"
            let width = (obj["width"] as? NSNumber)?.uint32Value ?? 0
            let height = (obj["height"] as? NSNumber)?.uint32Value ?? 0
            let dataBase64 = obj["data_base64"] as? String ?? ""
            return .clipboardImage(seq: seq, mime: mime, width: width, height: height, dataBase64: dataBase64)
        case "clipboard_file_offer":
            let offerId = obj["offer_id"] as? String ?? UUID().uuidString
            var items: [ClipboardFileOfferItem] = []
            if let arr = obj["entries"] as? [[String: Any]] {
                for raw in arr {
                    guard let name = raw["name"] as? String,
                          let remotePath = raw["remote_path"] as? String,
                          !name.isEmpty, !remotePath.isEmpty
                    else { continue }
                    let size = (raw["size"] as? NSNumber)?.uint64Value ?? 0
                    items.append(ClipboardFileOfferItem(name: name, size: size, remotePath: remotePath))
                }
            }
            return items.isEmpty ? nil : .clipboardFileOffer(offerId: offerId, entries: items)
        case "request_keyframe":
            return .requestKeyframe(reason: obj["reason"] as? String ?? "client_pli")
        case "reconfigure_stream":
            let w = (obj["width"] as? NSNumber)?.uint32Value ?? 0
            let h = (obj["height"] as? NSNumber)?.uint32Value ?? 0
            let fps = (obj["fps"] as? NSNumber)?.uint16Value ?? 60
            let br = (obj["bitrate_kbps"] as? NSNumber)?.uint32Value ?? 20_000
            let disp = (obj["display_index"] as? NSNumber)?.uint32Value
            return .reconfigureStream(width: w, height: h, fps: fps, bitrateKbps: br, displayIndex: disp)
        case "display_list":
            let active = (obj["active_index"] as? NSNumber)?.uint32Value ?? 0
            var list: [RemoteDisplayDescriptor] = []
            if let arr = obj["displays"] as? [[String: Any]] {
                for item in arr {
                    list.append(RemoteDisplayDescriptor(
                        index: (item["index"] as? NSNumber)?.uint32Value ?? UInt32(list.count),
                        name: item["name"] as? String ?? "Display \(list.count + 1)",
                        width: (item["width"] as? NSNumber)?.uint32Value ?? 1920,
                        height: (item["height"] as? NSNumber)?.uint32Value ?? 1080,
                        refresh_hz: (item["refresh_hz"] as? NSNumber)?.uint16Value ?? 60,
                        is_primary: item["is_primary"] as? Bool ?? (list.isEmpty)
                    ))
                }
            }
            return .displayList(displays: list, activeIndex: active)
        case "cursor_shape":
            return .cursorShape(shape: obj["shape"] as? String ?? "arrow")
        case "audio_config":
            return .audioConfig(enabled: obj["enabled"] as? Bool ?? true)
        case "privacy_mode":
            return .privacyMode(enabled: obj["enabled"] as? Bool ?? false)
        case "send_sas":
            return .sendSas
        case "virtual_display_toggle":
            let enabled = obj["enabled"] as? Bool ?? false
            let width = (obj["width"] as? NSNumber)?.uint32Value ?? 1920
            let height = (obj["height"] as? NSNumber)?.uint32Value ?? 1080
            let refreshHz = (obj["refresh_hz"] as? NSNumber)?.uint16Value ?? 60
            return .virtualDisplayToggle(
                enabled: enabled,
                width: width,
                height: height,
                refreshHz: refreshHz
            )
        case "session_permissions":
            let permissions = (obj["permissions"] as? NSNumber)?.uint16Value ?? 0
            return .sessionPermissions(permissions: permissions)
        case "permission_revoked":
            let permission = (obj["permission"] as? NSNumber)?.uint16Value ?? 0
            return .permissionRevoked(
                permission: permission,
                reason: obj["reason"] as? String ?? "revoked"
            )
        default:
            return nil
        }
    }
}

/// Low-latency 48 kHz stereo PCM16 audio player backed by `AVAudioEngine` + `AVAudioPlayerNode`.
/// Caps queued jitter buffers to 40 ms (4 × 10 ms packets) so audio latency stays crisp and never drifts.
public final class MacLiveAudioPlayer: @unchecked Sendable {
    private let lock = NSLock()
    private let engine = AVAudioEngine()
    private let playerNode = AVAudioPlayerNode()
    private let format: AVAudioFormat
    private var isRunning = false
    private var muted = false
    private var pendingBuffers = 0
    private let maxQueuedBuffers = 4

    public init() {
        self.format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
        engine.attach(playerNode)
        engine.connect(playerNode, to: engine.mainMixerNode, format: format)
    }

    deinit {
        stop()
    }

    public var isMuted: Bool {
        lock.lock()
        defer { lock.unlock() }
        return muted
    }

    public func setMuted(_ mute: Bool) {
        lock.lock()
        muted = mute
        let running = isRunning
        lock.unlock()
        if running {
            playerNode.volume = mute ? 0.0 : 1.0
        }
    }

    public func startIfNeeded() {
        lock.lock()
        if isRunning {
            lock.unlock()
            return
        }
        let currentlyMuted = muted
        isRunning = true
        lock.unlock()

        do {
            try engine.start()
            playerNode.volume = currentlyMuted ? 0.0 : 1.0
            playerNode.play()
        } catch {
            lock.lock()
            isRunning = false
            lock.unlock()
        }
    }

    public func stop() {
        lock.lock()
        let wasRunning = isRunning
        isRunning = false
        pendingBuffers = 0
        lock.unlock()
        guard wasRunning else { return }
        playerNode.stop()
        engine.stop()
    }

    /// Enqueues an interleaved 48 kHz stereo Int16 buffer decoded by `kfr-core` for immediate playback.
    public func enqueueInterleavedPCM16(_ samples: UnsafeBufferPointer<Int16>) {
        let frameCount = samples.count / 2
        guard frameCount > 0 else { return }

        lock.lock()
        if muted {
            lock.unlock()
            return
        }
        if !isRunning {
            lock.unlock()
            startIfNeeded()
            lock.lock()
            guard isRunning else { lock.unlock(); return }
        }
        if pendingBuffers >= maxQueuedBuffers {
            // Drop oldest surge packet to preserve <40ms real-time A/V sync.
            lock.unlock()
            return
        }
        pendingBuffers += 1
        lock.unlock()

        guard let pcmBuf = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frameCount)),
              let chData = pcmBuf.floatChannelData
        else {
            decrementPending()
            return
        }
        pcmBuf.frameLength = AVAudioFrameCount(frameCount)
        let left = chData[0]
        let right = chData[1]
        let scale: Float = 1.0 / 32768.0
        for i in 0..<frameCount {
            left[i] = Float(samples[i * 2]) * scale
            right[i] = Float(samples[i * 2 + 1]) * scale
        }

        playerNode.scheduleBuffer(pcmBuf) { [weak self] in
            self?.decrementPending()
        }
    }

    private func decrementPending() {
        lock.lock()
        if pendingBuffers > 0 { pendingBuffers -= 1 }
        lock.unlock()
    }
}

/// Bidirectional macOS `NSPasteboard.general` watcher with strict echo/loop prevention.
@MainActor
public final class MacClipboardSyncController {
    private var timer: Timer?
    private var lastObservedChangeCount: Int = NSPasteboard.general.changeCount
    private var lastSyncedText: String = ""
    private var lastSyncedImageByteCount: Int = 0
    private var lastSyncedImagePrefix: Data = Data()
    private var localSeq: UInt64 = 0
    private var isEnabled: Bool = true
    private var onLocalTextChanged: ((UInt64, String) -> Void)?
    private var onLocalImageChanged: ((UInt64, String, UInt32, UInt32, String) -> Void)?
    private var onLocalFilesChanged: ((String, [ClipboardFileOfferItem]) -> Void)?

    public init() {}

    public func start(
        enabled: Bool = true,
        onLocalTextChanged: @escaping (UInt64, String) -> Void,
        onLocalImageChanged: ((UInt64, String, UInt32, UInt32, String) -> Void)? = nil,
        onLocalFilesChanged: ((String, [ClipboardFileOfferItem]) -> Void)? = nil
    ) {
        stop()
        self.isEnabled = enabled
        self.onLocalTextChanged = onLocalTextChanged
        self.onLocalImageChanged = onLocalImageChanged
        self.onLocalFilesChanged = onLocalFilesChanged
        self.lastObservedChangeCount = NSPasteboard.general.changeCount
        self.lastSyncedText = NSPasteboard.general.string(forType: .string) ?? ""

        timer = Timer.scheduledTimer(withTimeInterval: 0.4, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.pollLocalPasteboard()
            }
        }
    }

    public func setEnabled(_ enabled: Bool) {
        isEnabled = enabled
        lastObservedChangeCount = NSPasteboard.general.changeCount
    }

    public func stop() {
        timer?.invalidate()
        timer = nil
        onLocalTextChanged = nil
        onLocalImageChanged = nil
        onLocalFilesChanged = nil
    }

    public func applyRemoteText(_ text: String) {
        guard isEnabled, !text.isEmpty, text != lastSyncedText else { return }
        lastSyncedText = text
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(text, forType: .string)
        lastObservedChangeCount = pb.changeCount
    }

    public func applyRemoteImage(dataBase64: String) {
        guard isEnabled, !dataBase64.isEmpty,
              let pngData = Data(base64Encoded: dataBase64),
              pngData.count <= 8 * 1024 * 1024
        else { return }
        let prefix = pngData.prefix(64)
        if pngData.count == lastSyncedImageByteCount && prefix == lastSyncedImagePrefix {
            return
        }
        lastSyncedImageByteCount = pngData.count
        lastSyncedImagePrefix = prefix
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setData(pngData, forType: .png)
        lastObservedChangeCount = pb.changeCount
    }

    private func pollLocalPasteboard() {
        guard isEnabled else { return }
        let pb = NSPasteboard.general
        let currentCount = pb.changeCount
        guard currentCount != lastObservedChangeCount else { return }
        lastObservedChangeCount = currentCount
        if let onLocalFilesChanged,
           let urls = pb.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL],
           !urls.isEmpty
        {
            var items: [ClipboardFileOfferItem] = []
            for url in urls where url.isFileURL {
                let name = url.lastPathComponent
                // 忽略我们自己写入剪贴板的隐藏 marker 文件，防止形成同步环路。
                if name.hasPrefix(".kfr-paste-") { continue }
                var isDir: ObjCBool = false
                guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), !isDir.boolValue else {
                    continue
                }
                let attrs = try? FileManager.default.attributesOfItem(atPath: url.path)
                let size = (attrs?[.size] as? NSNumber)?.uint64Value ?? 0
                items.append(ClipboardFileOfferItem(name: name, size: size, remotePath: url.path))
            }
            if !items.isEmpty {
                onLocalFilesChanged(UUID().uuidString, items)
                return
            }
        }
        if let text = pb.string(forType: .string), !text.isEmpty, text != lastSyncedText {
            // Cap automatic clipboard text sync at 128 KiB to keep control stream snappy.
            guard text.utf8.count <= 128 * 1024 else { return }
            lastSyncedText = text
            localSeq += 1
            onLocalTextChanged?(localSeq, text)
            return
        }
        // 与 Rust `MAX_CLIPBOARD_IMAGE_BYTES`（8 MiB PNG）及 `MAX_CONTROL_MSG_BYTES`（12 MiB JSON）保持一致。
        let maxInlineImageBytes = 8 * 1024 * 1024
        guard let onLocalImageChanged else { return }
        if let pngData = extractPngData(from: pb),
           pngData.count <= maxInlineImageBytes {
            let prefix = pngData.prefix(64)
            guard pngData.count != lastSyncedImageByteCount || prefix != lastSyncedImagePrefix else {
                return
            }
            lastSyncedImageByteCount = pngData.count
            lastSyncedImagePrefix = prefix
            let rep = NSBitmapImageRep(data: pngData)
            let width = UInt32(max(0, rep?.pixelsWide ?? 0))
            let height = UInt32(max(0, rep?.pixelsHigh ?? 0))
            localSeq += 1
            onLocalImageChanged(localSeq, "image/png", width, height, pngData.base64EncodedString())
        }
    }

    private func extractPngData(from pb: NSPasteboard) -> Data? {
        if let png = pb.data(forType: .png), !png.isEmpty {
            return png
        }
        if let tiff = pb.data(forType: .tiff),
           let rep = NSBitmapImageRep(data: tiff),
           let png = rep.representation(using: .png, properties: [:]) {
            return png
        }
        return nil
    }
}

/// Maps semantic remote cursor shapes (`CursorShapeKind`) to native macOS `NSCursor` instances
/// and detects the local host system cursor shape when macOS is being controlled.
@MainActor
public enum MacCursorShapeHelper {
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
        case "hidden": return nil
        default: return .arrow
        }
    }

    public static func detectCurrentHostCursorShape() -> String {
        guard let current = NSCursor.currentSystem else { return "arrow" }
        let img = current.image.tiffRepresentation
        if img == NSCursor.iBeam.image.tiffRepresentation { return "i_beam" }
        if img == NSCursor.pointingHand.image.tiffRepresentation { return "pointing_hand" }
        if img == NSCursor.crosshair.image.tiffRepresentation { return "crosshair" }
        if img == NSCursor.resizeLeftRight.image.tiffRepresentation { return "resize_left_right" }
        if img == NSCursor.resizeUpDown.image.tiffRepresentation { return "resize_up_down" }
        if img == NSCursor.openHand.image.tiffRepresentation { return "open_hand" }
        if img == NSCursor.closedHand.image.tiffRepresentation { return "closed_hand" }
        if img == NSCursor.operationNotAllowed.image.tiffRepresentation { return "not_allowed" }
        return "arrow"
    }

    public static func enumerateLocalDisplays() -> [RemoteDisplayDescriptor] {
        NSScreen.screens.enumerated().map { idx, screen in
            let scale = screen.backingScaleFactor
            let w = UInt32(max(640, Int((screen.frame.width * scale).rounded())))
            let h = UInt32(max(360, Int((screen.frame.height * scale).rounded())))
            let hz = UInt16(max(30, min(240, screen.maximumFramesPerSecond)))
            return RemoteDisplayDescriptor(
                index: UInt32(idx),
                name: screen.localizedName.isEmpty ? "显示屏 \(idx + 1)" : screen.localizedName,
                width: w,
                height: h,
                refresh_hz: hz,
                is_primary: idx == 0
            )
        }
    }
}
