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
    static let cardBorder = Color(nsColor: .adaptive(light: 0xEBEBEB, dark: 0x2C2D32))
    static let divider = Color(nsColor: .adaptive(light: 0xF0F0F0, dark: 0x27282D))

    static let textPrimary = Color(nsColor: .adaptive(light: 0x262626, dark: 0xF2F2F5))
    static let textSecondary = Color(nsColor: .adaptive(light: 0x606266, dark: 0xA1A4AC))
    static let textMuted = Color(nsColor: .adaptive(light: 0x8A8D91, dark: 0x7E818A))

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

enum CcRadius {
    static let outer: CGFloat = 16
    static let inner: CGFloat = 8
}

struct CcGlassSurface<S: InsettableShape>: ViewModifier {
    let shape: S
    var material: Material = .regularMaterial
    var tint: Color? = nil
    var interactive = false
    var dark = false
    var shadowOpacity: Double = 0.14

    @Environment(\.colorScheme) private var colorScheme

    func body(content: Content) -> some View {
        surface(content)
            .overlay {
                shape.strokeBorder(
                    dark || colorScheme == .dark ? .white.opacity(0.12) : .black.opacity(0.06),
                    lineWidth: 0.5
                )
                .allowsHitTesting(false)
            }
            .shadow(color: .black.opacity(shadowOpacity), radius: 12, y: 4)
    }

    @ViewBuilder
    private func surface(_ content: Content) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let glass = Glass.regular.tint(tint)
            content.glassEffect(interactive ? glass.interactive() : glass, in: shape)
        } else {
            frosted(content)
        }
        #else
        frosted(content)
        #endif
    }

    private func frosted(_ content: Content) -> some View {
        content
            .background(tint ?? .clear, in: shape)
            .background(material, in: shape)
    }
}

struct CcCardModifier: ViewModifier {
    var pureBackground: Bool = false
    var hovering: Bool = false
    var radius: CGFloat = CcRadius.inner
    var shadowOpacity: Double = 0.07

    func body(content: Content) -> some View {
        content.modifier(CcGlassSurface(
            shape: RoundedRectangle(cornerRadius: radius),
            material: pureBackground ? .regularMaterial : .ultraThinMaterial,
            tint: hovering ? CcPalette.accent.opacity(0.08) : nil,
            shadowOpacity: shadowOpacity
        ))
    }
}

struct CcStatusDot: View {
    let color: Color

    var body: some View {
        Circle().fill(color).frame(width: 6, height: 6)
            .accessibilityHidden(true)
    }
}

/// CC-Remote 顶部状态胶囊（`● 在线` 暗色胶囊 / `离线` 浅灰胶囊，高 24pt）。
struct CcStatusPill: View {
    let online: Bool
    var rttMs: Int? = nil

    var body: some View {
        HStack(spacing: 5) {
            CcStatusDot(color: online ? CcPalette.online : .secondary)
            Image(systemName: online ? "checkmark" : "wifi.slash")
                .font(.caption2)
                .accessibilityHidden(true)
            Text(online ? (rttMs.map { "在线 · \($0)ms" } ?? "在线") : "离线")
                .font(.system(size: 12, weight: .medium).monospacedDigit())
                .foregroundStyle(online ? .white : CcPalette.textSecondary)
        }
        .padding(.horizontal, online ? 10 : 11)
        .frame(height: 24)
        .modifier(CcGlassSurface(
            shape: RoundedRectangle(cornerRadius: CcRadius.inner),
            material: .ultraThinMaterial, tint: online ? .black.opacity(0.72) : nil,
            dark: online, shadowOpacity: 0.06
        ))
    }
}
