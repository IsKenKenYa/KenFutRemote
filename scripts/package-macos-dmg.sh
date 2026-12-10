#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
app_bundle="${1:-$repo_dir/apps/macos/.build/KenFutRemote.app}"
out_dmg="${2:-$repo_dir/dist/KenFutRemote-macOS-arm64.dmg}"
volume_name="${KFR_DMG_VOLUME_NAME:-KenFutRemote}"

if [[ ! -d "$app_bundle" ]]; then
    echo "error: app bundle not found: $app_bundle" >&2
    exit 1
fi

mkdir -p "$(dirname "$out_dmg")"
work_dir="$(mktemp -d "${TMPDIR:-/private/tmp}/kfr-dmg.XXXXXXXX")"
bg_png="$work_dir/background.png"
bg_2x_png="$work_dir/background@2x.png"
bg_tiff="$work_dir/background.tiff"
settings_py="$work_dir/dmg_settings.py"
trap 'rm -rf "$work_dir"' EXIT

# 用 macOS 原生 AppKit/CoreGraphics 生成 1x + 2x Retina 暗色毛玻璃风格 DMG 背景（无需第三方图像依赖）。
swift - "$bg_png" "$bg_2x_png" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation

func renderBackground(scale: Int, outputPath: String) throws {
    let ptW = 680
    let ptH = 420
    let pxW = ptW * scale
    let pxH = ptH * scale
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: pxW,
        pixelsHigh: pxH,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .deviceRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0
    )!
    rep.size = NSSize(width: ptW, height: ptH)

    NSGraphicsContext.saveGraphicsState()
    let ctx = NSGraphicsContext(bitmapImageRep: rep)!
    NSGraphicsContext.current = ctx
    let cg = ctx.cgContext

    let cs = CGColorSpaceCreateDeviceRGB()
    // 深邃暗石板渐变背景
    let bgColors = [
        NSColor(calibratedRed: 0.055, green: 0.065, blue: 0.105, alpha: 1.0).cgColor,
        NSColor(calibratedRed: 0.085, green: 0.105, blue: 0.175, alpha: 1.0).cgColor,
        NSColor(calibratedRed: 0.045, green: 0.055, blue: 0.085, alpha: 1.0).cgColor,
    ] as CFArray
    if let g = CGGradient(colorsSpace: cs, colors: bgColors, locations: [0.0, 0.5, 1.0]) {
        cg.drawLinearGradient(g, start: CGPoint(x: 0, y: ptH), end: CGPoint(x: ptW, y: 0), options: [])
    }

    // 顶部品牌蓝径向光晕
    let glowColors = [
        NSColor(calibratedRed: 0.23, green: 0.44, blue: 0.96, alpha: 0.28).cgColor,
        NSColor(calibratedRed: 0.23, green: 0.44, blue: 0.96, alpha: 0.0).cgColor,
    ] as CFArray
    if let g = CGGradient(colorsSpace: cs, colors: glowColors, locations: [0.0, 1.0]) {
        cg.drawRadialGradient(g, startCenter: CGPoint(x: 340, y: 372), startRadius: 8, endCenter: CGPoint(x: 340, y: 372), endRadius: 310, options: [])
    }

    // 主玻璃卡片
    let card = CGRect(x: 52, y: 74, width: 576, height: 226)
    let cardPath = CGPath(roundedRect: card, cornerWidth: 22, cornerHeight: 22, transform: nil)
    cg.setFillColor(NSColor(calibratedWhite: 1.0, alpha: 0.05).cgColor)
    cg.addPath(cardPath)
    cg.fillPath()
    cg.setStrokeColor(NSColor(calibratedWhite: 1.0, alpha: 0.14).cgColor)
    cg.setLineWidth(1.0)
    cg.addPath(cardPath)
    cg.strokePath()

    // 左右两个图标柔和托盘槽
    for cx in [190.0, 490.0] {
        let slot = CGRect(x: cx - 72, y: 118, width: 144, height: 144)
        let slotPath = CGPath(roundedRect: slot, cornerWidth: 26, cornerHeight: 26, transform: nil)
        cg.setFillColor(NSColor(calibratedWhite: 1.0, alpha: 0.035).cgColor)
        cg.addPath(slotPath)
        cg.fillPath()
        cg.setStrokeColor(NSColor(calibratedWhite: 1.0, alpha: 0.09).cgColor)
        cg.setLineWidth(0.75)
        cg.addPath(slotPath)
        cg.strokePath()
    }

    // 品牌蓝双节指示箭头（App -> Applications）
    cg.setStrokeColor(NSColor(calibratedRed: 0.46, green: 0.65, blue: 1.0, alpha: 0.92).cgColor)
    cg.setLineWidth(2.6)
    cg.setLineCap(.round)
    cg.setLineJoin(.round)
    cg.move(to: CGPoint(x: 298, y: 192))
    cg.addLine(to: CGPoint(x: 382, y: 192))
    cg.move(to: CGPoint(x: 367, y: 205))
    cg.addLine(to: CGPoint(x: 382, y: 192))
    cg.addLine(to: CGPoint(x: 367, y: 179))
    cg.strokePath()

    // 标题与副标题
    let title = "KenFutRemote" as NSString
    let titleAttrs: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 25, weight: .semibold),
        .foregroundColor: NSColor(calibratedWhite: 0.97, alpha: 1.0),
    ]
    let titleSize = title.size(withAttributes: titleAttrs)
    title.draw(at: CGPoint(x: (CGFloat(ptW) - titleSize.width) / 2, y: 356), withAttributes: titleAttrs)

    let subtitle = "将 KenFutRemote 拖入右侧「Applications」即可完成安装" as NSString
    let subAttrs: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 12.5, weight: .regular),
        .foregroundColor: NSColor(calibratedWhite: 0.74, alpha: 1.0),
    ]
    let subSize = subtitle.size(withAttributes: subAttrs)
    subtitle.draw(at: CGPoint(x: (CGFloat(ptW) - subSize.width) / 2, y: 326), withAttributes: subAttrs)

    let footer = "原生 Metal 高刷串流 · 同账号免密直连 · AGPL-3.0" as NSString
    let footAttrs: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 11, weight: .regular),
        .foregroundColor: NSColor(calibratedWhite: 0.50, alpha: 1.0),
    ]
    let footSize = footer.size(withAttributes: footAttrs)
    footer.draw(at: CGPoint(x: (CGFloat(ptW) - footSize.width) / 2, y: 30), withAttributes: footAttrs)

    NSGraphicsContext.restoreGraphicsState()
    let data = rep.representation(using: .png, properties: [:])!
    try data.write(to: URL(fileURLWithPath: outputPath))
}

try renderBackground(scale: 1, outputPath: CommandLine.arguments[1])
try renderBackground(scale: 2, outputPath: CommandLine.arguments[2])
SWIFT

tiffutil -cathidpicheck "$bg_png" "$bg_2x_png" -out "$bg_tiff" >/dev/null

cat > "$settings_py" <<PY
format = "UDZO"
compression_level = 9
files = [r"$app_bundle"]
symlinks = {"Applications": "/Applications"}
icon_locations = {
    "KenFutRemote.app": (190, 224),
    "Applications": (490, 224),
}
background = r"$bg_tiff"
window_rect = ((160, 120), (680, 420))
default_view = "icon-view"
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
icon_size = 104
text_size = 13
PY

rm -f "$out_dmg"
if command -v dmgbuild >/dev/null 2>&1; then
    dmgbuild -s "$settings_py" "$volume_name" "$out_dmg"
elif python3 -c "import dmgbuild" >/dev/null 2>&1; then
    python3 -m dmgbuild -s "$settings_py" "$volume_name" "$out_dmg"
elif command -v uvx >/dev/null 2>&1; then
    uvx --from dmgbuild dmgbuild -s "$settings_py" "$volume_name" "$out_dmg"
else
    echo "error: dmgbuild is required (install via 'pip3 install dmgbuild' or 'uvx --from dmgbuild dmgbuild')" >&2
    exit 1
fi

printf '%s\n' "$out_dmg"
