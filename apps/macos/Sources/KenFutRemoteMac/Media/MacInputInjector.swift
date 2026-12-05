// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Host-side CGEvent mouse & keyboard injector for `kfr-media-v1` QUIC DATAGRAM input packets
// with cross-platform Ctrl <-> Cmd remapping, Accessibility trust gate, and automatic
// stuck-button / modifier release on disconnect or dropped MouseUp datagram.

import ApplicationServices
import Carbon.HIToolbox
import CoreGraphics
import Foundation

public final class MacInputInjector: @unchecked Sendable {
    private let lock = NSLock()
    private let eventSource: CGEventSource?
    private let postEventsToOS: Bool
    private var activeDisplayID: CGDirectDisplayID
    private var lastCursorPos: CGPoint = .zero
    private var leftButtonDown = false
    private var rightButtonDown = false
    private var middleButtonDown = false
    private var pressedKeyCodes: Set<CGKeyCode> = []
    private var lastButtonDownTime: CFAbsoluteTime = 0
    private var releaseWatchdogWorkItem: DispatchWorkItem?
    private let watchdogQueue = DispatchQueue(label: "com.iskenkenya.kfremote.input-watchdog")

    /// Timeout after which a held mouse button with no subsequent MouseUp datagram is automatically
    /// released so macOS WindowServer never gets stuck in an unclickable drag state.
    private static let stuckButtonWatchdogSeconds: TimeInterval = 4.0

    public init(postEventsToOS: Bool = true, activeDisplayID: CGDirectDisplayID = CGMainDisplayID()) {
        self.postEventsToOS = postEventsToOS
        self.activeDisplayID = activeDisplayID
        self.eventSource = postEventsToOS ? CGEventSource(stateID: .hidSystemState) : nil
        let bounds = CGDisplayBounds(activeDisplayID)
        lastCursorPos = CGPoint(x: bounds.midX, y: bounds.midY)
    }

    /// 切换当前被采集的活动显示器，保证多屏与非主屏负坐标下绝对鼠标映射准确。
    public func setActiveDisplayID(_ displayID: CGDirectDisplayID) {
        let bounds = CGDisplayBounds(displayID)
        lock.lock()
        activeDisplayID = displayID
        if !bounds.isEmpty {
            lastCursorPos = CGPoint(x: bounds.midX, y: bounds.midY)
        }
        lock.unlock()
    }

    /// 将归一化坐标 `(0..65535)` 映射到指定显示器的桌面逻辑坐标空间（支持多屏负坐标偏移与 HiDPI）。
    public static func mapNormalizedPoint(xNorm: Int32, yNorm: Int32, displayBounds: CGRect) -> CGPoint {
        let nx = Double(max(0, min(65535, xNorm))) / 65535.0
        let ny = Double(max(0, min(65535, yNorm))) / 65535.0
        return CGPoint(
            x: displayBounds.minX + nx * displayBounds.width,
            y: displayBounds.minY + ny * displayBounds.height
        )
    }

    /// 将跨平台滚轮增量换算为 macOS 平滑像素步进：
    /// Windows 发送的离散 `WHEEL_DELTA = 120`（或其 60 倍数）按 1/4 缩放为 30px 平滑步进，
    /// 避免在 macOS 上滚一格飞出多屏；macOS 端发来的细粒度像素值原样保留。
    public static func normalizeScrollDelta(_ raw: Int32) -> Int32 {
        guard raw != 0 else { return 0 }
        let mag = abs(raw)
        if mag >= 60 && mag % 60 == 0 {
            let scaled = raw / 4
            return scaled == 0 ? (raw > 0 ? 1 : -1) : scaled
        }
        return raw
    }

    /// 通过 `CGEventKeyboardSetUnicodeString` 注入任意 Unicode 文本（IME / 特殊字符回退通道）。
    @discardableResult
    public func injectUnicodeText(_ text: String) -> Int {
        guard !text.isEmpty else { return 0 }
        let utf16 = Array(text.utf16)
        guard postEventsToOS && AXIsProcessTrusted() else { return utf16.count }
        // Quartz 单次 CGEvent 最多承载 16 个 UTF-16 code unit
        let chunkSize = 16
        var offset = 0
        while offset < utf16.count {
            let end = min(offset + chunkSize, utf16.count)
            var slice = Array(utf16[offset..<end])
            if let down = CGEvent(keyboardEventSource: eventSource, virtualKey: 0, keyDown: true) {
                down.keyboardSetUnicodeString(stringLength: slice.count, unicodeString: &slice)
                down.post(tap: .cghidEventTap)
            }
            if let up = CGEvent(keyboardEventSource: eventSource, virtualKey: 0, keyDown: false) {
                up.keyboardSetUnicodeString(stringLength: slice.count, unicodeString: &slice)
                up.post(tap: .cghidEventTap)
            }
            offset = end
        }
        return utf16.count
    }

    deinit {
        releaseAllInputs()
    }

    /// Number of currently held mouse buttons + pressed keys tracked by this injector.
    public var activeHeldInputCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return (leftButtonDown ? 1 : 0)
            + (rightButtonDown ? 1 : 0)
            + (middleButtonDown ? 1 : 0)
            + pressedKeyCodes.count
    }

    /// Injects a decoded `DatagramPacket` from `kfr_core_host` into macOS HID event tap.
    /// Silently no-ops if Accessibility (`AXIsProcessTrusted`) is not granted.
    public func handlePacket(type: UInt8, a: Int32, b: Int32, c: Int32, d: Int32) {
        if postEventsToOS && !AXIsProcessTrusted() { return }
        lock.lock()
        let targetDisplay = activeDisplayID
        lock.unlock()
        let rawBounds = CGDisplayBounds(targetDisplay)
        let bounds = rawBounds.isEmpty ? CGDisplayBounds(CGMainDisplayID()) : rawBounds

        switch type {
        case 0x01: // MouseAbs (x_norm, y_norm in 0..=65535)
            let pt = Self.mapNormalizedPoint(xNorm: a, yNorm: b, displayBounds: bounds)
            lock.lock()
            lastCursorPos = pt
            let draggingLeft = leftButtonDown
            let draggingRight = rightButtonDown
            if draggingLeft || draggingRight {
                lastButtonDownTime = CFAbsoluteTimeGetCurrent()
            }
            lock.unlock()

            if draggingLeft || draggingRight {
                armStuckButtonWatchdog()
            }
            if postEventsToOS {
                let evType: CGEventType = draggingLeft ? .leftMouseDragged : (draggingRight ? .rightMouseDragged : .mouseMoved)
                let btn: CGMouseButton = draggingRight ? .right : .left
                if let ev = CGEvent(mouseEventSource: eventSource, mouseType: evType, mouseCursorPosition: pt, mouseButton: btn) {
                    ev.post(tap: .cghidEventTap)
                }
            }

        case 0x02: // MouseRel (dx, dy)
            lock.lock()
            let nextX = max(bounds.minX, min(bounds.maxX - 1, lastCursorPos.x + Double(a)))
            let nextY = max(bounds.minY, min(bounds.maxY - 1, lastCursorPos.y + Double(b)))
            let pt = CGPoint(x: nextX, y: nextY)
            lastCursorPos = pt
            let draggingLeft = leftButtonDown
            if draggingLeft {
                lastButtonDownTime = CFAbsoluteTimeGetCurrent()
            }
            lock.unlock()
            if draggingLeft {
                armStuckButtonWatchdog()
            }
            if postEventsToOS {
                if let ev = CGEvent(mouseEventSource: eventSource, mouseType: draggingLeft ? .leftMouseDragged : .mouseMoved, mouseCursorPosition: pt, mouseButton: .left) {
                    ev.post(tap: .cghidEventTap)
                }
            }

        case 0x03: // MouseButton (button: 0=left, 1=right, 2=middle; pressed: 0/1)
            let pressed = (b != 0)
            lock.lock()
            let pt = lastCursorPos
            if a == 0 { leftButtonDown = pressed }
            else if a == 1 { rightButtonDown = pressed }
            else { middleButtonDown = pressed }
            let anyButtonHeld = leftButtonDown || rightButtonDown || middleButtonDown
            if anyButtonHeld {
                lastButtonDownTime = CFAbsoluteTimeGetCurrent()
            }
            lock.unlock()

            if anyButtonHeld {
                armStuckButtonWatchdog()
            } else {
                cancelStuckButtonWatchdog()
            }

            if postEventsToOS {
                let (evType, btn): (CGEventType, CGMouseButton) = switch a {
                case 0: (pressed ? .leftMouseDown : .leftMouseUp, .left)
                case 1: (pressed ? .rightMouseDown : .rightMouseUp, .right)
                default: (pressed ? .otherMouseDown : .otherMouseUp, .center)
                }
                if let ev = CGEvent(mouseEventSource: eventSource, mouseType: evType, mouseCursorPosition: pt, mouseButton: btn) {
                    ev.setIntegerValueField(.mouseEventClickState, value: 1)
                    ev.post(tap: .cghidEventTap)
                }
            }

        case 0x04: // MouseWheel (dx, dy)
            if postEventsToOS {
                let dy = Self.normalizeScrollDelta(b)
                let dx = Self.normalizeScrollDelta(a)
                if let ev = CGEvent(scrollWheelEvent2Source: eventSource, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) {
                    ev.post(tap: .cghidEventTap)
                }
            }

        case 0x05: // KeyEvent (scancode=a in PC/AT Set 1, pressed=b, modifiers=c)
            let pressed = (b != 0)
            let mods = UInt8(truncatingIfNeeded: c)
            let swapCtrlCmd = (mods & 0x10) != 0
            let rawSet1 = UInt16(truncatingIfNeeded: a)
            guard let keyCode = MacKeycodeMapper.set1ScancodeToMacKeyCode(rawSet1, swapCtrlCmd: swapCtrlCmd) else {
                return
            }
            lock.lock()
            if pressed {
                pressedKeyCodes.insert(keyCode)
            } else {
                pressedKeyCodes.remove(keyCode)
            }
            lock.unlock()

            if postEventsToOS {
                if let ev = CGEvent(keyboardEventSource: eventSource, virtualKey: keyCode, keyDown: pressed) {
                    var flags: CGEventFlags = []
                    if (mods & 0x01) != 0 { flags.insert(.maskShift) }
                    if (mods & 0x02) != 0 { flags.insert(swapCtrlCmd ? .maskCommand : .maskControl) }
                    if (mods & 0x04) != 0 { flags.insert(.maskAlternate) }
                    if (mods & 0x08) != 0 { flags.insert(swapCtrlCmd ? .maskControl : .maskCommand) }
                    ev.flags = flags
                    ev.post(tap: .cghidEventTap)
                }
            }

        default:
            break
        }
    }

    /// Immediately synthesizes release events for every mouse button and keyboard key that was
    /// pressed remotely, preventing WindowServer from getting stuck in drag/focus-locked state
    /// after a disconnect or dropped UDP datagram.
    public func releaseAllInputs() {
        cancelStuckButtonWatchdog()
        lock.lock()
        let pt = lastCursorPos
        let releaseLeft = leftButtonDown
        let releaseRight = rightButtonDown
        let releaseMiddle = middleButtonDown
        let keysToRelease = Array(pressedKeyCodes)
        leftButtonDown = false
        rightButtonDown = false
        middleButtonDown = false
        pressedKeyCodes.removeAll()
        lock.unlock()

        guard postEventsToOS && AXIsProcessTrusted() else { return }

        if releaseLeft, let ev = CGEvent(mouseEventSource: eventSource, mouseType: .leftMouseUp, mouseCursorPosition: pt, mouseButton: .left) {
            ev.setIntegerValueField(.mouseEventClickState, value: 1)
            ev.post(tap: .cghidEventTap)
        }
        if releaseRight, let ev = CGEvent(mouseEventSource: eventSource, mouseType: .rightMouseUp, mouseCursorPosition: pt, mouseButton: .right) {
            ev.setIntegerValueField(.mouseEventClickState, value: 1)
            ev.post(tap: .cghidEventTap)
        }
        if releaseMiddle, let ev = CGEvent(mouseEventSource: eventSource, mouseType: .otherMouseUp, mouseCursorPosition: pt, mouseButton: .center) {
            ev.setIntegerValueField(.mouseEventClickState, value: 1)
            ev.post(tap: .cghidEventTap)
        }
        for keyCode in keysToRelease {
            if let ev = CGEvent(keyboardEventSource: eventSource, virtualKey: keyCode, keyDown: false) {
                ev.flags = []
                ev.post(tap: .cghidEventTap)
            }
        }
    }

    private func armStuckButtonWatchdog() {
        lock.lock()
        releaseWatchdogWorkItem?.cancel()
        let item = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.lock.lock()
            let elapsed = CFAbsoluteTimeGetCurrent() - self.lastButtonDownTime
            let anyHeld = self.leftButtonDown || self.rightButtonDown || self.middleButtonDown
            self.lock.unlock()
            if anyHeld && elapsed >= Self.stuckButtonWatchdogSeconds - 0.05 {
                self.releaseAllInputs()
            }
        }
        releaseWatchdogWorkItem = item
        lock.unlock()
        watchdogQueue.asyncAfter(deadline: .now() + Self.stuckButtonWatchdogSeconds, execute: item)
    }

    private func cancelStuckButtonWatchdog() {
        lock.lock()
        releaseWatchdogWorkItem?.cancel()
        releaseWatchdogWorkItem = nil
        lock.unlock()
    }
}
