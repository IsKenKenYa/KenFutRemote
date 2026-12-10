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
rw_dmg="$work_dir/rw.dmg"
bg_png="$work_dir/background.png"
mount_dir="$work_dir/mnt"
stage_dir="$work_dir/stage"

cleanup() {
    if [[ -d "$mount_dir" ]]; then
        hdiutil detach "$mount_dir" -quiet 2>/dev/null || hdiutil detach "$mount_dir" -force -quiet 2>/dev/null || true
    fi
    rm -rf "$work_dir"
}
trap cleanup EXIT

# 用 macOS 原生 AppKit/CoreGraphics 生成 2026 暗色毛玻璃风格 DMG 背景（无需第三方依赖）。
swift - "$bg_png" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation

let outputPath = CommandLine.arguments[1]
let width = 1360
let height = 840
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: width,
    pixelsHigh: height,
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .deviceRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
)!
rep.size = NSSize(width: 680, height: 420)

NSGraphicsContext.saveGraphicsState()
let ctx = NSGraphicsContext(bitmapImageRep: rep)!
NSGraphicsContext.current = ctx
let cg = ctx.cgContext

// 深邃暗石板渐变背景
let colorSpace = CGColorSpaceCreateDeviceRGB()
let bgColors = [
    NSColor(calibratedRed: 0.06, green: 0.07, blue: 0.11, alpha: 1.0).cgColor,
    NSColor(calibratedRed: 0.09, green: 0.11, blue: 0.18, alpha: 1.0).cgColor,
    NSColor(calibratedRed: 0.05, green: 0.06, blue: 0.09, alpha: 1.0).cgColor,
] as CFArray
if let gradient = CGGradient(colorsSpace: colorSpace, colors: bgColors, locations: [0.0, 0.52, 1.0]) {
    cg.drawLinearGradient(gradient, start: CGPoint(x: 0, y: 420), end: CGPoint(x: 680, y: 0), options: [])
}

// 顶部柔和品牌蓝光晕
let glowColors = [
    NSColor(calibratedRed: 0.21, green: 0.39, blue: 0.91, alpha: 0.24).cgColor,
    NSColor(calibratedRed: 0.21, green: 0.39, blue: 0.91, alpha: 0.0).cgColor,
] as CFArray
if let glow = CGGradient(colorsSpace: colorSpace, colors: glowColors, locations: [0.0, 1.0]) {
    cg.drawRadialGradient(glow, startCenter: CGPoint(x: 340, y: 360), startRadius: 10, endCenter: CGPoint(x: 340, y: 360), endRadius: 280, options: [])
}

// 中心玻璃卡片
let cardRect = CGRect(x: 56, y: 76, width: 568, height: 224)
let cardPath = CGPath(roundedRect: cardRect, cornerWidth: 22, cornerHeight: 22, transform: nil)
cg.setFillColor(NSColor(calibratedWhite: 1.0, alpha: 0.055).cgColor)
cg.addPath(cardPath)
cg.fillPath()
cg.setStrokeColor(NSColor(calibratedWhite: 1.0, alpha: 0.14).cgColor)
cg.setLineWidth(1.0)
cg.addPath(cardPath)
cg.strokePath()

// 拖拽指示箭头（App -> Applications）
cg.setStrokeColor(NSColor(calibratedRed: 0.45, green: 0.62, blue: 1.0, alpha: 0.85).cgColor)
cg.setLineWidth(2.5)
cg.setLineCap(.round)
cg.setLineJoin(.round)
cg.move(to: CGPoint(x: 298, y: 192))
cg.addLine(to: CGPoint(x: 382, y: 192))
cg.move(to: CGPoint(x: 368, y: 204))
cg.addLine(to: CGPoint(x: 382, y: 192))
cg.addLine(to: CGPoint(x: 368, y: 180))
cg.strokePath()

// 标题与副标题
let title = "KenFutRemote" as NSString
let titleAttrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.systemFont(ofSize: 24, weight: .semibold),
    .foregroundColor: NSColor(calibratedWhite: 0.96, alpha: 1.0),
]
let titleSize = title.size(withAttributes: titleAttrs)
title.draw(at: CGPoint(x: (680 - titleSize.width) / 2, y: 354), withAttributes: titleAttrs)

let subtitle = "将 KenFutRemote 拖入「应用程序」文件夹即可完成安装" as NSString
let subAttrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.systemFont(ofSize: 12.5, weight: .regular),
    .foregroundColor: NSColor(calibratedWhite: 0.72, alpha: 1.0),
]
let subSize = subtitle.size(withAttributes: subAttrs)
subtitle.draw(at: CGPoint(x: (680 - subSize.width) / 2, y: 326), withAttributes: subAttrs)

let footer = "原生 Metal 高刷串流 · 同账号免密直连 · AGPL-3.0" as NSString
let footAttrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.systemFont(ofSize: 11, weight: .regular),
    .foregroundColor: NSColor(calibratedWhite: 0.52, alpha: 1.0),
]
let footSize = footer.size(withAttributes: footAttrs)
footer.draw(at: CGPoint(x: (680 - footSize.width) / 2, y: 32), withAttributes: footAttrs)

NSGraphicsContext.restoreGraphicsState()
let pngData = rep.representation(using: .png, properties: [:])!
try pngData.write(to: URL(fileURLWithPath: outputPath))
SWIFT

mkdir -p "$stage_dir/.background"
ditto "$app_bundle" "$stage_dir/KenFutRemote.app"
ln -s /Applications "$stage_dir/Applications"
cp "$bg_png" "$stage_dir/.background/background.png"

hdiutil create -volname "$volume_name" -srcfolder "$stage_dir" -ov -format UDRW "$rw_dmg" >/dev/null
mkdir -p "$mount_dir"
hdiutil attach -readwrite -noverify -noautoopen -mountpoint "$mount_dir" "$rw_dmg" >/dev/null

# 在有 GUI 会话时用 Finder AppleScript 固化图标位置与背景（无头 CI 环境下跳过而不失败）
if [[ "${CI:-}" != "true" ]]; then
    osascript <<APPLESCRIPT >/dev/null 2>&1 || true
tell application "Finder"
    tell disk "$volume_name"
        open
        set current view of container window to icon view
        set toolbar visible of container window to false
        set statusbar visible of container window to false
        set the bounds of container window to {160, 120, 840, 540}
        set opts to the icon view options of container window
        set arrangement of opts to not arranged
        set icon size of opts to 104
        set background picture of opts to file ".background:background.png"
        set position of item "KenFutRemote.app" of container window to {190, 224}
        set position of item "Applications" of container window to {490, 224}
        update without registering applications
        delay 1
        close
    end tell
end tell
APPLESCRIPT
fi

sync
hdiutil detach "$mount_dir" -quiet
rm -f "$out_dmg"
hdiutil convert "$rw_dmg" -format UDZO -imagekey zlib-level=9 -o "$out_dmg" >/dev/null
printf '%s\n' "$out_dmg"
