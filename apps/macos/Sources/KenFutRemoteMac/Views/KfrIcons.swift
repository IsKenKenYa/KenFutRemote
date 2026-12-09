// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 语义图标登记表（KfrIcon）与品牌矢量标志缓存（KfrBrandLogo），与设计规范文档同步维护。

import AppKit
import os
import SwiftUI

enum KfrIcon: String, CaseIterable, Sendable {
    case device = "desktopcomputer"
    case laptop = "laptopcomputer"
    case phone = "iphone"
    case add = "plus"
    case allDevices = "square.grid.2x2"
    case shared = "person.2"
    case assist = "hand.raised"
    case refresh = "arrow.clockwise"
    case settings = "gearshape"
    case more = "ellipsis"
    case account = "person.crop.circle"
    case diagnostics = "stethoscope"
    case enter = "arrow.right"
    case viewOnly = "eye"
    case viewHidden = "eye.slash"
    case fileTransfer = "folder"
    case terminal = "terminal"
    case portForward = "point.3.connected.trianglepath.dotted"
    case secure = "lock.shield"
    case key = "key"
    case online = "wifi"
    case offline = "wifi.slash"
    case power = "power"
    case keyboard = "keyboard"
    case clipboard = "doc.on.clipboard"
    case fullscreen = "arrow.up.left.and.arrow.down.right"
    case exitFullscreen = "arrow.down.right.and.arrow.up.left"
    case disconnect = "xmark.circle"
    case copy = "doc.on.doc"
    case favorite = "star"
    case favoriteFilled = "star.fill"
    case delete = "trash"
    case warning = "exclamationmark.triangle"
    case shieldAlert = "exclamationmark.shield"
    case info = "info.circle"
    case upload = "arrow.up"
    case check = "checkmark"
    case checkCircle = "checkmark.circle"
    case activity = "waveform.path.ecg"
    case monitor = "display"
    case speaker = "speaker.wave.2"
    case speakerSlash = "speaker.slash"
    case command = "command"
    case cursor = "cursorarrow"
    case search = "magnifyingglass"
    case chevronDown = "chevron.down"
    case chevronUp = "chevron.up"
    case chevronLeft = "chevron.left"
    case chevronRight = "chevron.right"
    case close = "xmark"
    case edit = "pencil"
}

enum KfrBrandAssets {
    private static let cache = OSAllocatedUnfairLock<[String: NSImage]>(initialState: [:])

    static func templateImage(for platform: DevicePlatform) -> NSImage? {
        let name = platform.brandAssetName
        if let cached = cache.withLock({ $0[name] }) {
            return cached
        }
        let url: URL? = if Bundle.main.bundleURL.pathExtension == "app" {
            Bundle.main.url(forResource: name, withExtension: "svg", subdirectory: "Brands")
        } else {
            Bundle.module.url(forResource: name, withExtension: "svg", subdirectory: "Brands")
                ?? Bundle.main.url(forResource: name, withExtension: "svg", subdirectory: "Brands")
        }
        guard let url, let image = NSImage(contentsOf: url) else {
            return nil
        }
        image.isTemplate = true
        cache.withLock { $0[name] = image }
        return image
    }
}

struct KfrBrandLogo: View {
    let platform: DevicePlatform
    var size: CGFloat = 16

    var body: some View {
        Group {
            if let nsImage = KfrBrandAssets.templateImage(for: platform) {
                Image(nsImage: nsImage)
                    .renderingMode(.template)
                    .resizable()
                    .scaledToFit()
            } else {
                Image(systemName: platform.symbolName)
                    .resizable()
                    .scaledToFit()
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}
