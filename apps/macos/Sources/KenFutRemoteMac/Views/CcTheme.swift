// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 设计令牌唯一权威定义，数值与 docs/design/kfr-tokens.css 一一对应。

import AppKit
import SwiftUI

enum CcPalette {
    // 品牌色
    static let brandBlue1 = Color(srgbHex: 0x668DFF)
    static let brandBlue2 = Color(srgbHex: 0x2346CD)
    static let brandGoldLight = Color(srgbHex: 0xFED71A)
    static let brandGold = Color(srgbHex: 0xFCA106)

    // 界面语义色（随浅色 / 深色外观自适应）
    static let bgWindow = Color(nsColor: .adaptive(light: 0xF5F6F8, dark: 0x161618))
    static let bgSidebar = Color(nsColor: .adaptive(light: 0xEEF0F3, dark: 0x1C1C1F))
    static let bgContent = Color(nsColor: .adaptive(light: 0xFFFFFF, dark: 0x1E1E21))
    static let bgElevated = Color(nsColor: .adaptive(light: 0xFFFFFF, dark: 0x26262A))
    static let bgSubtle = Color(nsColor: .adaptive(light: 0xF0F1F4, dark: 0x2C2C31))
    static let bgHover = Color(nsColor: .adaptive(light: 0x000000, lightAlpha: 0.05, dark: 0xFFFFFF, darkAlpha: 0.06))
    static let bgSelected = Color(nsColor: .adaptive(light: 0x3563E9, lightAlpha: 0.10, dark: 0x7096FF, darkAlpha: 0.18))

    static let borderHairline = Color(nsColor: .adaptive(light: 0x000000, lightAlpha: 0.08, dark: 0xFFFFFF, darkAlpha: 0.08))
    static let borderStrong = Color(nsColor: .adaptive(light: 0x000000, lightAlpha: 0.14, dark: 0xFFFFFF, darkAlpha: 0.16))

    // macOS 26 分组表单与页签表面令牌（对应 kfr-design-pages.html --mac-form / --mac-row-line）
    static let macFormBg = Color(nsColor: .adaptive(light: 0x000000, lightAlpha: 0.035, dark: 0xFFFFFF, darkAlpha: 0.05))
    static let macRowLine = Color(nsColor: .adaptive(light: 0x000000, lightAlpha: 0.07, dark: 0xFFFFFF, darkAlpha: 0.07))
    static let macTabSelectedBg = Color(nsColor: .adaptive(light: 0xFFFFFF, lightAlpha: 0.78, dark: 0xFFFFFF, darkAlpha: 0.12))
    static let macTabSelectedBorder = Color(nsColor: .adaptive(light: 0xFFFFFF, lightAlpha: 0.90, dark: 0xFFFFFF, darkAlpha: 0.16))

    static let textPrimary = Color(nsColor: .adaptive(light: 0x1A1B1F, dark: 0xF2F3F5))
    static let textSecondary = Color(nsColor: .adaptive(light: 0x5B5F68, dark: 0xA4A8B2))
    static let textTertiary = Color(nsColor: .adaptive(light: 0x8A8E97, dark: 0x767A84))

    static let accent = Color(nsColor: .adaptive(light: 0x3563E9, dark: 0x3D6CF0))
    static let accentHover = Color(nsColor: .adaptive(light: 0x2B55D6, dark: 0x5580F5))
    static let accentText = Color(nsColor: .adaptive(light: 0x3563E9, dark: 0x8AA8FF))
    static let onAccent = Color.white

    static let success = Color(nsColor: .adaptive(light: 0x16A34A, dark: 0x34C759))
    static let successText = Color(nsColor: .adaptive(light: 0x15803D, dark: 0x4ADE80))
    static let successBg = Color(nsColor: .adaptive(light: 0x16A34A, lightAlpha: 0.12, dark: 0x34C759, darkAlpha: 0.14))

    static let warning = Color(nsColor: .adaptive(light: 0xD97706, dark: 0xFBBF24))
    static let warningBg = Color(nsColor: .adaptive(light: 0xD97706, lightAlpha: 0.10, dark: 0xFBBF24, darkAlpha: 0.12))

    static let danger = Color(nsColor: .adaptive(light: 0xDC2626, dark: 0xF87171))
    static let dangerBg = Color(nsColor: .adaptive(light: 0xDC2626, lightAlpha: 0.08, dark: 0xF87171, darkAlpha: 0.12))

    // 统一设备 Hero 背景
    static let heroA = Color(nsColor: .adaptive(light: 0x2D3E6E, dark: 0x2A3A66))
    static let heroB = Color(nsColor: .adaptive(light: 0x18213D, dark: 0x121829))
    static let heroOffA = Color(nsColor: .adaptive(light: 0x9A9EA8, dark: 0x3A3C42))
    static let heroOffB = Color(nsColor: .adaptive(light: 0x6E727C, dark: 0x26272B))

    // 串流叠层（与系统外观无关，始终为深色玻璃）
    static let overlayBg = Color(srgbHex: 0x141418, alpha: 0.72)
    static let overlayBorder = Color.white.opacity(0.12)
    static let overlayText = Color(srgbHex: 0xF4F4F5)
    static let overlayMuted = Color(srgbHex: 0xF4F4F5, alpha: 0.68)
    static let overlayBtn = Color.white.opacity(0.10)
    static let overlayBtnHover = Color.white.opacity(0.18)
    static let overlayLiveDot = Color(srgbHex: 0x4ADE80)
    static let overlayDanger = Color(srgbHex: 0xDC2626)

    static let shadow1Opacity = Color(nsColor: .adaptive(light: 0x000000, lightAlpha: 0.06, dark: 0x000000, darkAlpha: 0.40))
    static let shadow2Opacity = Color(nsColor: .adaptive(light: 0x000000, lightAlpha: 0.12, dark: 0x000000, darkAlpha: 0.45))

    static func heroGradient(online: Bool) -> LinearGradient {
        LinearGradient(
            colors: online ? [heroA, heroB] : [heroOffA, heroOffB],
            startPoint: .topLeading,
            endPoint: .bottomTrailing
        )
    }
}

extension Color {
    init(srgbHex hex: UInt32, alpha: Double = 1.0) {
        self.init(
            .sRGB,
            red: Double((hex >> 16) & 0xFF) / 255.0,
            green: Double((hex >> 8) & 0xFF) / 255.0,
            blue: Double(hex & 0xFF) / 255.0,
            opacity: alpha
        )
    }
}

extension NSColor {
    static func adaptive(
        light: UInt32,
        lightAlpha: CGFloat = 1.0,
        dark: UInt32,
        darkAlpha: CGFloat = 1.0
    ) -> NSColor {
        NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            let hex = isDark ? dark : light
            let alpha = isDark ? darkAlpha : lightAlpha
            return NSColor(
                srgbRed: CGFloat((hex >> 16) & 0xFF) / 255.0,
                green: CGFloat((hex >> 8) & 0xFF) / 255.0,
                blue: CGFloat(hex & 0xFF) / 255.0,
                alpha: alpha
            )
        }
    }
}

enum CcType {
    static let display = Font.system(size: 28, weight: .semibold, design: .monospaced)
    static let title1 = Font.system(size: 22, weight: .bold)
    static let title2 = Font.system(size: 17, weight: .semibold)
    static let title3 = Font.system(size: 15, weight: .semibold)
    static let callout = Font.system(size: 14, weight: .medium)
    static let body = Font.system(size: 13, weight: .regular)
    static let bodyMedium = Font.system(size: 13, weight: .medium)
    static let bodySemibold = Font.system(size: 13, weight: .semibold)
    static let footnote = Font.system(size: 12, weight: .regular)
    static let footnoteMedium = Font.system(size: 12, weight: .medium)
    static let caption = Font.system(size: 11, weight: .semibold)
    static let captionMono = Font.system(size: 11, weight: .regular, design: .monospaced)
}

enum CcSpace {
    static let s1: CGFloat = 4
    static let s2: CGFloat = 8
    static let s3: CGFloat = 12
    static let s4: CGFloat = 16
    static let s5: CGFloat = 20
    static let s6: CGFloat = 24
    static let s8: CGFloat = 32
    static let s10: CGFloat = 40
}

enum CcRadius {
    static let control: CGFloat = 6
    static let row: CGFloat = 8
    static let card: CGFloat = 12
    static let panel: CGFloat = 16
}

enum CcMotion {
    static let fast: Double = 0.12
    static let base: Double = 0.18
    static let slow: Double = 0.26

    static let easeFast = Animation.timingCurve(0.2, 0, 0, 1, duration: fast)
    static let easeBase = Animation.timingCurve(0.2, 0, 0, 1, duration: base)
    static let easeSlow = Animation.timingCurve(0.2, 0, 0, 1, duration: slow)
}

struct CcGlassSurface<S: InsettableShape>: ViewModifier {
    let shape: S
    var material: Material = .ultraThinMaterial
    var tint: Color? = nil
    var interactive = false
    var dark = false
    var shadowRadius: CGFloat = 12
    var shadowY: CGFloat = 4

    func body(content: Content) -> some View {
        surface(content)
            .overlay {
                shape.strokeBorder(
                    dark ? CcPalette.overlayBorder : CcPalette.borderHairline,
                    lineWidth: 1
                )
                .allowsHitTesting(false)
            }
            .shadow(
                color: dark ? Color.black.opacity(0.35) : CcPalette.shadow2Opacity,
                radius: shadowRadius,
                y: shadowY
            )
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
    var radius: CGFloat = CcRadius.card
    var hovering: Bool = false
    var elevatedShadow: Bool = false

    func body(content: Content) -> some View {
        content
            .background(CcPalette.bgElevated, in: .rect(cornerRadius: radius))
            .overlay {
                RoundedRectangle(cornerRadius: radius)
                    .strokeBorder(CcPalette.borderHairline, lineWidth: 1)
                    .allowsHitTesting(false)
            }
            .shadow(
                color: (hovering || elevatedShadow) ? CcPalette.shadow2Opacity : CcPalette.shadow1Opacity,
                radius: (hovering || elevatedShadow) ? 12 : 2,
                y: (hovering || elevatedShadow) ? 4 : 1
            )
    }
}

struct CcStatusDot: View {
    let color: Color

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 6, height: 6)
            .accessibilityHidden(true)
    }
}

struct CcStatusPill: View {
    enum StateKind {
        case online(rttMs: Int?)
        case connecting
        case offline
        case warning(String)
    }

    let kind: StateKind

    init(online: Bool, rttMs: Int? = nil) {
        self.kind = online ? .online(rttMs: rttMs) : .offline
    }

    init(kind: StateKind) {
        self.kind = kind
    }

    var body: some View {
        HStack(spacing: 6) {
            leadingIcon
            Text(label)
                .font(CcType.footnoteMedium.monospacedDigit())
        }
        .foregroundStyle(foreground)
        .padding(.horizontal, 10)
        .frame(height: 22)
        .background(background, in: Capsule())
        .overlay {
            if case .offline = kind {
                Capsule().strokeBorder(CcPalette.borderHairline, lineWidth: 1)
            }
        }
    }

    @ViewBuilder
    private var leadingIcon: some View {
        switch kind {
        case .online:
            CcStatusDot(color: CcPalette.success)
        case .connecting:
            CcStatusDot(color: CcPalette.accentText)
        case .offline:
            Image(systemName: KfrIcon.offline.rawValue)
                .font(.system(size: 11, weight: .medium))
                .accessibilityHidden(true)
        case .warning:
            Image(systemName: KfrIcon.warning.rawValue)
                .font(.system(size: 11, weight: .medium))
                .accessibilityHidden(true)
        }
    }

    private var label: String {
        switch kind {
        case .online(let rtt):
            if let rtt { return "在线 · \(rtt) ms" }
            return "在线"
        case .connecting:
            return "连接中"
        case .offline:
            return "离线"
        case .warning(let text):
            return text
        }
    }

    private var foreground: Color {
        switch kind {
        case .online: CcPalette.successText
        case .connecting: CcPalette.accentText
        case .offline: CcPalette.textSecondary
        case .warning: CcPalette.warning
        }
    }

    private var background: Color {
        switch kind {
        case .online: CcPalette.successBg
        case .connecting: CcPalette.bgSelected
        case .offline: CcPalette.bgSubtle
        case .warning: CcPalette.warningBg
        }
    }
}

enum KfrButtonVariant {
    case primary
    case secondary
    case ghost
    case danger
}

struct KfrActionButtonStyle: ButtonStyle {
    var variant: KfrButtonVariant = .primary
    var large: Bool = false

    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(large ? CcType.callout : CcType.bodyMedium)
            .foregroundStyle(foreground)
            .padding(.horizontal, large ? 18 : 12)
            .frame(height: large ? 34 : 28)
            .background(background(pressed: configuration.isPressed), in: .rect(cornerRadius: CcRadius.control))
            .overlay {
                if variant == .secondary {
                    RoundedRectangle(cornerRadius: CcRadius.control)
                        .strokeBorder(CcPalette.borderHairline, lineWidth: 1)
                }
            }
            .opacity(isEnabled ? (configuration.isPressed ? 0.88 : 1.0) : 0.4)
            .scaleEffect(configuration.isPressed ? 0.97 : 1.0)
            .animation(CcMotion.easeFast, value: configuration.isPressed)
    }

    private var foreground: Color {
        switch variant {
        case .primary: CcPalette.onAccent
        case .secondary, .ghost: CcPalette.textPrimary
        case .danger: CcPalette.danger
        }
    }

    private func background(pressed: Bool) -> Color {
        switch variant {
        case .primary: pressed ? CcPalette.accentHover : CcPalette.accent
        case .secondary: pressed ? CcPalette.bgHover : CcPalette.bgSubtle
        case .ghost: pressed ? CcPalette.bgHover : .clear
        case .danger: CcPalette.dangerBg
        }
    }
}

struct KfrIconButton: View {
    let icon: KfrIcon
    let label: String
    var color: Color = CcPalette.textSecondary
    let action: () -> Void

    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            Image(systemName: icon.rawValue)
                .font(.system(size: 14, weight: .regular))
                .foregroundStyle(hovering ? CcPalette.textPrimary : color)
                .frame(width: 28, height: 28)
                .background(hovering ? CcPalette.bgHover : .clear, in: .rect(cornerRadius: CcRadius.control))
                .contentShape(.rect(cornerRadius: CcRadius.control))
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .onHover { hovering = $0 }
        .help(label)
        .accessibilityLabel(label)
    }
}

struct KfrTagBadge: View {
    let text: String

    var body: some View {
        Text(text)
            .font(CcType.caption.monospacedDigit())
            .foregroundStyle(CcPalette.textSecondary)
            .padding(.horizontal, 8)
            .frame(height: 20)
            .background(CcPalette.bgSubtle, in: Capsule())
    }
}

struct KfrDeviceThumbnailBackdrop: View {
    let device: DeviceItem
    var logoSize: CGFloat = 40

    var body: some View {
        ZStack {
            CcPalette.heroGradient(online: device.isOnline)

            KfrBrandLogo(platform: device.platform, size: logoSize)
                .foregroundStyle(Color.white.opacity(device.isOnline ? 0.86 : 0.50))
        }
        .clipped()
    }
}

enum KfrAppearanceMode: String, CaseIterable, Identifiable, Sendable {
    case system = "system"
    case light = "light"
    case dark = "dark"

    var id: String { rawValue }

    var title: String {
        switch self {
        case .system: "跟随系统"
        case .light: "浅色"
        case .dark: "深色"
        }
    }

    var colorScheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}

/// 旧版引擎没有返回 formatted_id 时，按 Rust 的规则显示设备 ID。
func kfrFormatDeviceId(_ raw: String) -> String {
    let trimmed = kfrTrimDeviceLabel(raw)
    guard !trimmed.isEmpty else { return "—" }
    let digits = trimmed.utf8.filter { $0 != 0x20 }
    guard digits.count >= 6, digits.allSatisfy({ (0x30...0x39).contains($0) }) else { return trimmed }

    var formatted: [UInt8] = []
    for (index, digit) in digits.enumerated() {
        if index > 0, index.isMultiple(of: 3) { formatted.append(0x20) }
        formatted.append(digit)
    }
    return String(decoding: formatted, as: UTF8.self)
}

func kfrTrimDeviceLabel(_ raw: String) -> String {
    let scalars = raw.unicodeScalars
    guard let start = scalars.firstIndex(where: { !$0.properties.isWhitespace }),
          let end = scalars.lastIndex(where: { !$0.properties.isWhitespace }) else { return "" }
    return String(scalars[start...end])
}

struct MacSettingsGroup<Content: View>: View {
    var title: String? = nil
    @ViewBuilder let content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if let title, !title.isEmpty {
                Text(title)
                    .font(CcType.caption)
                    .foregroundStyle(CcPalette.textSecondary)
                    .padding(.leading, 10)
            }
            VStack(spacing: 0) {
                content()
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(CcPalette.macFormBg, in: .rect(cornerRadius: 10))
            .overlay {
                RoundedRectangle(cornerRadius: 10)
                    .strokeBorder(CcPalette.macRowLine, lineWidth: 0.5)
                    .allowsHitTesting(false)
            }
        }
    }
}

struct MacSettingsRow<Control: View>: View {
    let title: String
    var subtitle: String? = nil
    @ViewBuilder let control: () -> Control

    var body: some View {
        HStack(alignment: .center, spacing: CcSpace.s3) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(CcType.body)
                    .foregroundStyle(CcPalette.textPrimary)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.system(size: 11))
                        .foregroundStyle(CcPalette.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: CcSpace.s2)
            control()
        }
        .padding(.horizontal, CcSpace.s3)
        .padding(.vertical, CcSpace.s2)
        .frame(minHeight: 40)
    }
}

struct MacFormDivider: View {
    var body: some View {
        Rectangle()
            .fill(CcPalette.macRowLine)
            .frame(height: 0.5)
    }
}
