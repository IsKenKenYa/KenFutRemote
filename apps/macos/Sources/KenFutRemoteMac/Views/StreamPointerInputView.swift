// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Transparent AppKit pointer/scroll capture view forwarding aspect-fit normalized (0..1)
// 将鼠标移动、点击和滚动事件交给远控会话。

import AppKit
import SwiftUI

@MainActor
final class StreamWindowRef {
    weak var window: NSWindow?
}

struct RemotePointerInputCaptureView: NSViewRepresentable {
    let videoWidth: Int
    let videoHeight: Int
    let cursorShape: String
    let hardwareCursor: NSCursor?
    let input: StreamInputRouter

    func makeNSView(context: Context) -> PointerCaptureNSView {
        let v = PointerCaptureNSView()
        v.videoWidth = videoWidth
        v.videoHeight = videoHeight
        v.updateCursor(shape: cursorShape, hardwareCursor: hardwareCursor)
        v.input = input
        return v
    }

    func updateNSView(_ nsView: PointerCaptureNSView, context: Context) {
        nsView.videoWidth = videoWidth
        nsView.videoHeight = videoHeight
        nsView.updateCursor(shape: cursorShape, hardwareCursor: hardwareCursor)
        nsView.input = input
    }
}

final class PointerCaptureNSView: NSView {
    var videoWidth: Int = 0
    var videoHeight: Int = 0
    weak var input: StreamInputRouter?

    private var activeCursorShape: String = "arrow"
    private var activeHardwareCursor: NSCursor?
    private var leftHeld = false
    private var rightHeld = false
    private var middleHeld = false
    private var focusObservers: [NSObjectProtocol] = []

    override var acceptsFirstResponder: Bool { input?.acceptsInput == true }
    override var mouseDownCanMoveWindow: Bool { false }

    override func hitTest(_ point: NSPoint) -> NSView? {
        input?.acceptsInput == true ? super.hitTest(point) : nil
    }

    func updateCursor(shape: String, hardwareCursor: NSCursor?) {
        guard shape != activeCursorShape || hardwareCursor !== activeHardwareCursor else { return }
        activeCursorShape = shape
        activeHardwareCursor = hardwareCursor
        window?.invalidateCursorRects(for: self)
        if let win = window, win.isKeyWindow {
            let loc = win.mouseLocationOutsideOfEventStream
            if win.contentView?.hitTest(loc) === self,
               let resolved = resolvedCursor() {
                resolved.set()
            }
        }
    }

    private func resolvedCursor() -> NSCursor? {
        if let activeHardwareCursor { return activeHardwareCursor }
        return MacCursorShapeHelper.nsCursor(for: activeCursorShape)
    }

    override func resetCursorRects() {
        super.resetCursorRects()
        if let cursor = resolvedCursor() {
            addCursorRect(bounds, cursor: cursor)
        }
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow == nil {
            releaseHeldButtons()
            removeFocusObservers()
        }
        super.viewWillMove(toWindow: newWindow)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        removeFocusObservers()
        guard let win = window else { return }
        win.isMovableByWindowBackground = false
        let nc = NotificationCenter.default
        focusObservers.append(
            nc.addObserver(forName: NSWindow.didResignKeyNotification, object: win, queue: .main) { [weak self] _ in
                Task { @MainActor [weak self] in self?.releaseHeldButtons() }
            }
        )
        focusObservers.append(
            nc.addObserver(forName: NSApplication.didResignActiveNotification, object: nil, queue: .main) { [weak self] _ in
                Task { @MainActor [weak self] in self?.releaseHeldButtons() }
            }
        )
    }

    private func removeFocusObservers() {
        for obs in focusObservers {
            NotificationCenter.default.removeObserver(obs)
        }
        focusObservers.removeAll()
    }

    private func releaseHeldButtons() {
        leftHeld = false
        rightHeld = false
        middleHeld = false
        input?.releaseHeldInput()
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        for area in trackingAreas { removeTrackingArea(area) }
        addTrackingArea(
            NSTrackingArea(
                rect: bounds,
                options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect],
                owner: self,
                userInfo: nil
            )
        )
    }

    private func mapNormalizedPos(_ event: NSEvent, isDragging: Bool) -> (Double, Double)? {
        guard bounds.width > 1, bounds.height > 1 else { return nil }
        let pt = convert(event.locationInWindow, from: nil)
        let surfW = Double(bounds.width)
        let surfH = Double(bounds.height)
        let srcW = Double(videoWidth > 0 ? videoWidth : Int(surfW))
        let srcH = Double(videoHeight > 0 ? videoHeight : Int(surfH))
        let srcAspect = srcW / max(1.0, srcH)
        let dstAspect = surfW / surfH

        let vidW: Double
        let vidH: Double
        let vidLeft: Double
        let vidBottom: Double
        if dstAspect > srcAspect {
            vidH = surfH
            vidW = surfH * srcAspect
            vidLeft = (surfW - vidW) * 0.5
            vidBottom = 0
        } else {
            vidW = surfW
            vidH = surfW / srcAspect
            vidLeft = 0
            vidBottom = (surfH - vidH) * 0.5
        }

        let rawX = (Double(pt.x) - vidLeft) / max(1.0, vidW)
        let rawY = 1.0 - (Double(pt.y) - vidBottom) / max(1.0, vidH)
        if !isDragging && (rawX < 0 || rawX > 1 || rawY < 0 || rawY > 1) {
            return nil
        }
        let margin = isDragging ? 0.004 : 0.0
        return (
            max(margin, min(1.0 - margin, rawX)),
            max(margin, min(1.0 - margin, rawY))
        )
    }

    private func sendNormalizedPos(_ event: NSEvent, isDragging: Bool) {
        if input?.acceptsInput == true, let (nx, ny) = mapNormalizedPos(event, isDragging: isDragging) {
            input?.send(.move(nx, ny))
        }
    }

    override func mouseMoved(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        sendNormalizedPos(event, isDragging: leftHeld || rightHeld || middleHeld)
    }

    override func mouseDragged(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        sendNormalizedPos(event, isDragging: true)
    }

    override func rightMouseDragged(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        sendNormalizedPos(event, isDragging: true)
    }

    override func mouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.mouseDown(with: event); return }
        sendNormalizedPos(event, isDragging: false)
        leftHeld = true
        input?.send(.button(0, true))
    }

    override func mouseUp(with event: NSEvent) {
        if leftHeld {
            sendNormalizedPos(event, isDragging: true)
            leftHeld = false
            input?.send(.button(0, false))
        }
    }

    override func rightMouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.rightMouseDown(with: event); return }
        sendNormalizedPos(event, isDragging: false)
        rightHeld = true
        input?.send(.button(1, true))
    }

    override func rightMouseUp(with event: NSEvent) {
        if rightHeld {
            sendNormalizedPos(event, isDragging: true)
            rightHeld = false
            input?.send(.button(1, false))
        }
    }

    override func otherMouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.otherMouseDown(with: event); return }
        sendNormalizedPos(event, isDragging: false)
        middleHeld = true
        input?.send(.button(2, true))
    }

    override func otherMouseUp(with event: NSEvent) {
        if middleHeld {
            sendNormalizedPos(event, isDragging: true)
            middleHeld = false
            input?.send(.button(2, false))
        }
    }

    override func scrollWheel(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.scrollWheel(with: event); return }
        input?.send(.wheel(Int32(event.scrollingDeltaX.rounded()), Int32(event.scrollingDeltaY.rounded())))
    }
}

@MainActor
func monitorStreamKeyboard(windowRef: StreamWindowRef, input: StreamInputRouter,
                           target: DevicePlatform, settings: @escaping () -> StreamKeyboardSettings,
                           onQuit: @escaping () -> Void) -> Any? {
    NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) { event in
        guard let window = windowRef.window, event.window === window,
              window.isKeyWindow, window.attachedSheet == nil, input.acceptsInput else { return event }

        let settings = settings()
        let flags = event.modifierFlags
        let keyCode = event.keyCode
        let isHeld = input.isHoldingPhysicalKey(keyCode)
        if !isHeld, settings.requiresQuitConfirmation(keyCode: keyCode, flags: flags) {
            if event.type == .keyDown, !event.isARepeat { onQuit() }
            return nil
        }
        if event.type != .flagsChanged,
           !isHeld, settings.keepsShortcutLocal(keyCode: keyCode, flags: flags) {
            return event
        }
        guard let scanCode = MacKeycodeMapper.macKeyCodeToSet1Scancode(keyCode) else { return event }
        let mapped = settings.map(scanCode, flags: flags, target: target)
        if event.type == .flagsChanged {
            let flag: NSEvent.ModifierFlags
            switch scanCode {
            case MacKeycodeMapper.set1LeftShift, MacKeycodeMapper.set1RightShift: flag = .shift
            case MacKeycodeMapper.set1LeftCtrl, MacKeycodeMapper.set1RightCtrl: flag = .control
            case MacKeycodeMapper.set1LeftAlt, MacKeycodeMapper.set1RightAlt: flag = .option
            case MacKeycodeMapper.set1LeftWin, MacKeycodeMapper.set1RightWin: flag = .command
            case MacKeycodeMapper.set1CapsLock: flag = .capsLock
            default: return event
            }
            input.sendPhysicalKey(keyCode, pressed: flags.contains(flag) && !isHeld, mapped: mapped)
            return event
        }
        if event.type == .keyUp && !isHeld { return event }
        input.sendPhysicalKey(keyCode, pressed: event.type == .keyDown, mapped: mapped)
        return nil
    }
}
