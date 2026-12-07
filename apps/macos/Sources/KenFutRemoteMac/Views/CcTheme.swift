// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Design tokens ported 1:1 from CC-Remote (`MdColors` / `MdSizes` / `MdShellStyle`),
// with adaptive macOS Light & Dark Mode support.

import AppKit
import SwiftUI

enum CcPalette {
    static let accent = Color(red: 0x3A / 255.0, green: 0x7B / 255.0, blue: 0xFC / 255.0)
    static let accentSoft = Color(nsColor: .adaptive(light: 0xDEEAFF, dark: 0x1E3356))
    static let bannerStart = Color(red: 0x26 / 255.0, green: 0x78 / 255.0, blue: 0xF6 / 255.0)
    static let bannerEnd = Color(red: 0x53 / 255.0, green: 0x97 / 255.0, blue: 0xFF / 255.0)
    static let online = Color(red: 0x33 / 255.0, green: 0xDD / 255.0, blue: 0x36 / 255.0)
    static let offlineTile = Color(nsColor: .adaptive(light: 0xB0B3B8, dark: 0x4A4C52))

    static let sidebarBg = Color(nsColor: .adaptive(light: 0xF8F8F8, dark: 0x1E1E20))
    static let sidebarSelected = Color(nsColor: .adaptive(light: 0xE4E4E4, dark: 0x2F3035))
    static let sidebarHover = Color(nsColor: .adaptive(light: 0xE9E9E9, dark: 0x28292D))

    static let contentBg = Color(nsColor: .adaptive(light: 0xFFFFFF, dark: 0x141416))
    static let cardBg = Color(nsColor: .adaptive(light: 0xFAFAFA, dark: 0x1B1C1F))
    static let cardPureBg = Color(nsColor: .adaptive(light: 0xFFFFFF, dark: 0x1C1D21))
    static let cardHover = Color(nsColor: .adaptive(light: 0xF5F5F5, dark: 0x232429))
    static let cardBorder = Color(nsColor: .adaptive(light: 0xEBEBEB, dark: 0x2C2D32))
    static let divider = Color(nsColor: .adaptive(light: 0xF0F0F0, dark: 0x27282D))

    static let textPrimary = Color(nsColor: .adaptive(light: 0x262626, dark: 0xF2F2F5))
    static let textSecondary = Color(nsColor: .adaptive(light: 0x606266, dark: 0xA1A4AC))
    static let textMuted = Color(nsColor: .adaptive(light: 0x8A8D91, dark: 0x7E818A))

    static let pillDark = Color(nsColor: .adaptive(light: 0x262626, dark: 0x28292E))
    static let pillGrey = Color(nsColor: .adaptive(light: 0xE9ECF1, dark: 0x26272C))
    static let greyButtonBg = Color(nsColor: .adaptive(light: 0xF0F1F4, dark: 0x2A2B30))
}

extension NSColor {
    static func adaptive(light: UInt32, dark: UInt32) -> NSColor {
        NSColor(name: nil) { appearance in
            let hex = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
            return NSColor(
                srgbRed: CGFloat((hex >> 16) & 0xFF) / 255.0,
                green: CGFloat((hex >> 8) & 0xFF) / 255.0,
                blue: CGFloat(hex & 0xFF) / 255.0,
                alpha: 1.0
            )
        }
    }
}

/// CC-Remote 卡片表面（Light: `#FAFAFA` + `1pt #EBEBEB` 边框，圆角 8pt）。
struct CcCardModifier: ViewModifier {
    var pureBackground: Bool = false
    var hovering: Bool = false
    var radius: CGFloat = 8
    var shadowOpacity: Double = 0

    func body(content: Content) -> some View {
        let fill = hovering ? CcPalette.cardHover : (pureBackground ? CcPalette.cardPureBg : CcPalette.cardBg)
        content
            .background(fill, in: RoundedRectangle(cornerRadius: radius, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: radius, style: .continuous)
                    .strokeBorder(CcPalette.cardBorder, lineWidth: 1)
            )
            .shadow(color: .black.opacity(shadowOpacity), radius: 10, y: 2)
    }
}

/// CC-Remote 顶部状态胶囊（`● 在线` 暗色胶囊 / `离线` 浅灰胶囊，高 24pt）。
struct CcStatusPill: View {
    let online: Bool
    var rttMs: Int? = nil

    var body: some View {
        HStack(spacing: 5) {
            if online {
                Circle()
                    .fill(CcPalette.online)
                    .frame(width: 6, height: 6)
            }
            Text(online ? (rttMs.map { "在线 · \($0)ms" } ?? "在线") : "离线")
                .font(.system(size: 12, weight: .medium).monospacedDigit())
                .foregroundStyle(online ? .white : CcPalette.textSecondary)
        }
        .padding(.horizontal, online ? 10 : 11)
        .frame(height: 24)
        .background(online ? CcPalette.pillDark : CcPalette.pillGrey, in: Capsule())
    }
}
