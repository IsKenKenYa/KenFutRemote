// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import AppKit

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

@MainActor
final class MacClipboardSyncController {
    private var lastSyncedText = ""

    func applyRemoteText(_ text: String) {
        guard !text.isEmpty, text != lastSyncedText else { return }
        lastSyncedText = text
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString(text, forType: .string)
    }
}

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

}
