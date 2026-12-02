// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Complete bidirectional Apple Carbon `kVK_*` <-> PC/AT Set 1 Hardware Scancode mapper
// (0xE000 high byte marks extended scancodes, matching Windows `KEYEVENTF_EXTENDEDKEY` /
// `WindowsInputInjector.cs` and `StreamInputRouter.cs`).

import Carbon.HIToolbox
import CoreGraphics
import Foundation

public enum MacKeycodeMapper {
    public static let set1LeftShift: UInt16 = 0x002A
    public static let set1RightShift: UInt16 = 0x0036
    public static let set1LeftCtrl: UInt16 = 0x001D
    public static let set1RightCtrl: UInt16 = 0xE01D
    public static let set1LeftAlt: UInt16 = 0x0038
    public static let set1RightAlt: UInt16 = 0xE038
    public static let set1LeftWin: UInt16 = 0xE05B
    public static let set1RightWin: UInt16 = 0xE05C
    public static let set1CapsLock: UInt16 = 0x003A

    /// Canonical 1:1 mapping pairs `(macVK, set1Scancode)` covering full ANSI 104-key + F1-F12 + Numpad + Modifiers.
    private static let pairs: [(mac: UInt16, set1: UInt16)] = [
        // Row 1: Escape & Function keys
        (UInt16(kVK_Escape), 0x0001),
        (UInt16(kVK_F1), 0x003B),
        (UInt16(kVK_F2), 0x003C),
        (UInt16(kVK_F3), 0x003D),
        (UInt16(kVK_F4), 0x003E),
        (UInt16(kVK_F5), 0x003F),
        (UInt16(kVK_F6), 0x0040),
        (UInt16(kVK_F7), 0x0041),
        (UInt16(kVK_F8), 0x0042),
        (UInt16(kVK_F9), 0x0043),
        (UInt16(kVK_F10), 0x0044),
        (UInt16(kVK_F11), 0x0057),
        (UInt16(kVK_F12), 0x0058),

        // Row 2: Number row
        (UInt16(kVK_ANSI_Grave), 0x0029),
        (UInt16(kVK_ANSI_1), 0x0002),
        (UInt16(kVK_ANSI_2), 0x0003),
        (UInt16(kVK_ANSI_3), 0x0004),
        (UInt16(kVK_ANSI_4), 0x0005),
        (UInt16(kVK_ANSI_5), 0x0006),
        (UInt16(kVK_ANSI_6), 0x0007),
        (UInt16(kVK_ANSI_7), 0x0008),
        (UInt16(kVK_ANSI_8), 0x0009),
        (UInt16(kVK_ANSI_9), 0x000A),
        (UInt16(kVK_ANSI_0), 0x000B),
        (UInt16(kVK_ANSI_Minus), 0x000C),
        (UInt16(kVK_ANSI_Equal), 0x000D),
        (UInt16(kVK_Delete), 0x000E), // Backspace

        // Row 3: QWERTY
        (UInt16(kVK_Tab), 0x000F),
        (UInt16(kVK_ANSI_Q), 0x0010),
        (UInt16(kVK_ANSI_W), 0x0011),
        (UInt16(kVK_ANSI_E), 0x0012),
        (UInt16(kVK_ANSI_R), 0x0013),
        (UInt16(kVK_ANSI_T), 0x0014),
        (UInt16(kVK_ANSI_Y), 0x0015),
        (UInt16(kVK_ANSI_U), 0x0016),
        (UInt16(kVK_ANSI_I), 0x0017),
        (UInt16(kVK_ANSI_O), 0x0018),
        (UInt16(kVK_ANSI_P), 0x0019),
        (UInt16(kVK_ANSI_LeftBracket), 0x001A),
        (UInt16(kVK_ANSI_RightBracket), 0x001B),
        (UInt16(kVK_ANSI_Backslash), 0x002B),

        // Row 4: ASDF
        (UInt16(kVK_CapsLock), set1CapsLock),
        (UInt16(kVK_ANSI_A), 0x001E),
        (UInt16(kVK_ANSI_S), 0x001F),
        (UInt16(kVK_ANSI_D), 0x0020),
        (UInt16(kVK_ANSI_F), 0x0021),
        (UInt16(kVK_ANSI_G), 0x0022),
        (UInt16(kVK_ANSI_H), 0x0023),
        (UInt16(kVK_ANSI_J), 0x0024),
        (UInt16(kVK_ANSI_K), 0x0025),
        (UInt16(kVK_ANSI_L), 0x0026),
        (UInt16(kVK_ANSI_Semicolon), 0x0027),
        (UInt16(kVK_ANSI_Quote), 0x0028),
        (UInt16(kVK_Return), 0x001C),

        // Row 5: ZXCV
        (UInt16(kVK_Shift), set1LeftShift),
        (UInt16(kVK_ANSI_Z), 0x002C),
        (UInt16(kVK_ANSI_X), 0x002D),
        (UInt16(kVK_ANSI_C), 0x002E),
        (UInt16(kVK_ANSI_V), 0x002F),
        (UInt16(kVK_ANSI_B), 0x0030),
        (UInt16(kVK_ANSI_N), 0x0031),
        (UInt16(kVK_ANSI_M), 0x0032),
        (UInt16(kVK_ANSI_Comma), 0x0033),
        (UInt16(kVK_ANSI_Period), 0x0034),
        (UInt16(kVK_ANSI_Slash), 0x0035),
        (UInt16(kVK_RightShift), set1RightShift),

        // Row 6: Modifiers & Space
        (UInt16(kVK_Control), set1LeftCtrl),
        (UInt16(kVK_Option), set1LeftAlt),
        (UInt16(kVK_Command), set1LeftWin),
        (UInt16(kVK_Space), 0x0039),
        (UInt16(kVK_RightCommand), set1RightWin),
        (UInt16(kVK_RightOption), set1RightAlt),
        (UInt16(kVK_RightControl), set1RightCtrl),

        // Navigation & Arrow cluster (extended 0xE0xx)
        (UInt16(kVK_Help), 0xE052),          // Insert
        (UInt16(kVK_ForwardDelete), 0xE053), // Delete
        (UInt16(kVK_Home), 0xE047),
        (UInt16(kVK_End), 0xE04F),
        (UInt16(kVK_PageUp), 0xE049),
        (UInt16(kVK_PageDown), 0xE051),
        (UInt16(kVK_UpArrow), 0xE048),
        (UInt16(kVK_DownArrow), 0xE050),
        (UInt16(kVK_LeftArrow), 0xE04B),
        (UInt16(kVK_RightArrow), 0xE04D),

        // Numpad
        (UInt16(kVK_ANSI_KeypadClear), 0x0045), // NumLock
        (UInt16(kVK_ANSI_KeypadDivide), 0xE035),
        (UInt16(kVK_ANSI_KeypadMultiply), 0x0037),
        (UInt16(kVK_ANSI_KeypadMinus), 0x004A),
        (UInt16(kVK_ANSI_KeypadPlus), 0x004E),
        (UInt16(kVK_ANSI_KeypadEnter), 0xE01C),
        (UInt16(kVK_ANSI_KeypadDecimal), 0x0053),
        (UInt16(kVK_ANSI_Keypad0), 0x0052),
        (UInt16(kVK_ANSI_Keypad1), 0x004F),
        (UInt16(kVK_ANSI_Keypad2), 0x0050),
        (UInt16(kVK_ANSI_Keypad3), 0x0051),
        (UInt16(kVK_ANSI_Keypad4), 0x004B),
        (UInt16(kVK_ANSI_Keypad5), 0x004C),
        (UInt16(kVK_ANSI_Keypad6), 0x004D),
        (UInt16(kVK_ANSI_Keypad7), 0x0047),
        (UInt16(kVK_ANSI_Keypad8), 0x0048),
        (UInt16(kVK_ANSI_Keypad9), 0x0049),
    ]

    private static let macToSet1: [UInt16: UInt16] = Dictionary(uniqueKeysWithValues: pairs.map { ($0.mac, $0.set1) })
    private static let set1ToMac: [UInt16: UInt16] = Dictionary(uniqueKeysWithValues: pairs.map { ($0.set1, $0.mac) })

    /// Converts a macOS `NSEvent.keyCode` (`kVK_*`) to the wire-standard PC/AT Set 1 scancode.
    public static func macKeyCodeToSet1Scancode(_ macKeyCode: UInt16) -> UInt16? {
        macToSet1[macKeyCode]
    }

    /// Converts an incoming wire PC/AT Set 1 scancode (from Windows or another Mac) into a macOS `CGKeyCode`,
    /// applying Ctrl <-> Cmd swap when `swapCtrlCmd` is requested.
    public static func set1ScancodeToMacKeyCode(_ scancode: UInt16, swapCtrlCmd: Bool) -> CGKeyCode? {
        var effective = scancode
        if swapCtrlCmd {
            switch scancode {
            case set1LeftCtrl: effective = set1LeftWin
            case set1RightCtrl: effective = set1RightWin
            case set1LeftWin: effective = set1LeftCtrl
            case set1RightWin: effective = set1RightCtrl
            default: break
            }
        }
        guard let mac = set1ToMac[effective] else { return nil }
        return CGKeyCode(mac)
    }

    /// Returns all canonical pairs for lossless round-trip testing.
    public static var allCanonicalPairs: [(mac: UInt16, set1: UInt16)] {
        pairs
    }
}
