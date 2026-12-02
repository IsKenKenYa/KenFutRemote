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

    public init(postEventsToOS: Bool = true) {
        self.postEventsToOS = postEventsToOS
        self.eventSource = postEventsToOS ? CGEventSource(stateID: .hidSystemState) : nil
        let bounds = CGDisplayBounds(CGMainDisplayID())
        lastCursorPos = CGPoint(x: bounds.midX, y: bounds.midY)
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
        let bounds = CGDisplayBounds(CGMainDisplayID())

        switch type {
        case 0x01: // MouseAbs (x_norm, y_norm in 0..=65535)
            let nx = Double(max(0, min(65535, a))) / 65535.0
            let ny = Double(max(0, min(65535, b))) / 65535.0
            let pt = CGPoint(x: bounds.minX + nx * bounds.width, y: bounds.minY + ny * bounds.height)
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
                if let ev = CGEvent(scrollWheelEvent2Source: eventSource, units: .pixel, wheelCount: 2, wheel1: b, wheel2: a, wheel3: 0) {
                    ev.post(tap: .cghidEventTap)
                }
            }

        case 0x05: // KeyEvent (scancode=a, pressed=b, modifiers=c)
            let pressed = (b != 0)
            let mods = UInt8(truncatingIfNeeded: c)
            let keyCode = Self.mapToMacKeyCode(scancode: UInt16(truncatingIfNeeded: a), swapCtrlCmd: (mods & 0x10) != 0)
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
                    let swap = (mods & 0x10) != 0
                    if (mods & 0x02) != 0 { flags.insert(swap ? .maskCommand : .maskControl) }
                    if (mods & 0x04) != 0 { flags.insert(.maskAlternate) }
                    if (mods & 0x08) != 0 { flags.insert(swap ? .maskControl : .maskCommand) }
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

    private static func mapToMacKeyCode(scancode: UInt16, swapCtrlCmd: Bool) -> CGKeyCode {
        // Direct macOS keycode passthrough for 0..127 with Ctrl<->Cmd swap when requested.
        if swapCtrlCmd {
            if scancode == UInt16(kVK_Control) { return CGKeyCode(kVK_Command) }
            if scancode == UInt16(kVK_Command) { return CGKeyCode(kVK_Control) }
        }
        return CGKeyCode(scancode & 0x7F)
    }
}
