// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Transparent AppKit pointer/scroll capture view forwarding aspect-fit normalized (0..1)
// 将鼠标移动、点击和滚动事件交给远控会话。

import AppKit
import Carbon.HIToolbox
import os
import SwiftUI

@MainActor
@Observable
final class StreamWindowRef {
    @ObservationIgnored weak var window: NSWindow?
    @ObservationIgnored weak var pointerView: PointerCaptureNSView?
    fileprivate(set) var relativeMouseLocked = false
}

struct RemotePointerInputCaptureView: NSViewRepresentable {
    let videoWidth: Int
    let videoHeight: Int
    let cursorShape: String
    let hardwareCursor: NSCursor?
    let remoteCursorVisible: Bool
    let naturalScroll: Bool
    let acceptsInput: Bool
    let input: StreamInputRouter
    let windowRef: StreamWindowRef

    func makeNSView(context: Context) -> PointerCaptureNSView {
        let v = PointerCaptureNSView()
        v.windowRef = windowRef
        windowRef.pointerView = v
        updateNSView(v, context: context)
        return v
    }

    func updateNSView(_ nsView: PointerCaptureNSView, context: Context) {
        nsView.videoWidth = videoWidth
        nsView.videoHeight = videoHeight
        nsView.input = input
        nsView.updateInputAvailability(acceptsInput)
        nsView.naturalScroll = naturalScroll
        nsView.updateCursor(shape: cursorShape, hardwareCursor: hardwareCursor, visible: remoteCursorVisible)
    }
}

enum StreamPointerGeometry {
    static func scale(in bounds: CGRect, video: CGSize) -> CGFloat {
        guard video.width > 0, video.height > 0 else { return 1 }
        return min(bounds.width / video.width, bounds.height / video.height)
    }

    static func videoRect(in bounds: CGRect, video: CGSize) -> CGRect {
        guard video.width > 0, video.height > 0 else { return bounds }
        let scale = scale(in: bounds, video: video)
        let width = video.width * scale
        let height = video.height * scale
        return CGRect(x: bounds.midX - width / 2, y: bounds.midY - height / 2, width: width, height: height)
    }

    static func normalized(_ point: CGPoint, bounds: CGRect, video: CGSize, isDragging: Bool) -> CGPoint? {
        let rect = videoRect(in: bounds, video: video)
        guard rect.width > 0, rect.height > 0 else { return nil }
        let x = (point.x - rect.minX) / rect.width
        let y = (rect.maxY - point.y) / rect.height
        guard isDragging || ((0...1).contains(x) && (0...1).contains(y)) else { return nil }
        return CGPoint(x: min(1, max(0, x)), y: min(1, max(0, y)))
    }
}

struct ScrollDeltaAccumulator {
    private static let pixelsPerStep = 12.0
    private var remainderX = 0.0
    private var remainderY = 0.0

    mutating func steps(x: Double, y: Double, precise: Bool, inverted: Bool) -> (x: Int32, y: Int32)? {
        let ticksX: Double
        let ticksY: Double
        if precise {
            remainderX += x
            remainderY += y
            ticksX = (remainderX / Self.pixelsPerStep).rounded(.towardZero)
            ticksY = (remainderY / Self.pixelsPerStep).rounded(.towardZero)
            remainderX -= ticksX * Self.pixelsPerStep
            remainderY -= ticksY * Self.pixelsPerStep
        } else {
            ticksX = x.rounded()
            ticksY = y.rounded()
        }
        guard ticksX != 0 || ticksY != 0 else { return nil }
        let direction = inverted ? -1.0 : 1.0
        return (Int32(ticksX * direction), Int32(ticksY * direction))
    }
}

// AppKit 在主线程的 responder chain 调用 NSTextInputClient。
final class PointerCaptureNSView: NSView, @preconcurrency NSTextInputClient {
    var videoWidth: Int = 0
    var videoHeight: Int = 0
    weak var input: StreamInputRouter?
    var windowRef: StreamWindowRef?
    var naturalScroll = false

    private var activeCursorShape: String = "arrow"
    private var activeHardwareCursor: NSCursor?
    private var scaledHardwareCursor: NSCursor?
    private var activeCursorScale: CGFloat = 1
    private var activeBackingScale: CGFloat = 1
    private var remoteCursorVisible = true
    private var activeCursorRect = CGRect.zero
    private var inputEnabled = false
    private var leftHeld = false
    private var rightHeld = false
    private var heldOtherButtons: Set<Int32> = []
    private var focusObservers: [NSObjectProtocol] = []
    private var scroll = ScrollDeltaAccumulator()
    private var markedText = NSAttributedString(string: "")
    private var markedSelection = NSRange(location: 0, length: 0)
    private var textAnchor: CGPoint?
    private var usesInputMethod = false

    private var videoSize: CGSize { CGSize(width: videoWidth, height: videoHeight) }
    private var relativeMouseLocked: Bool { windowRef?.relativeMouseLocked == true }

    override var acceptsFirstResponder: Bool { input?.acceptsInput == true }
    override var mouseDownCanMoveWindow: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func hitTest(_ point: NSPoint) -> NSView? {
        input?.acceptsInput == true ? super.hitTest(point) : nil
    }

    func updateInputAvailability(_ enabled: Bool) {
        guard enabled != inputEnabled else { return }
        inputEnabled = enabled
        if !enabled { releaseHeldInput() }
        window?.invalidateCursorRects(for: self)
    }

    func updateCursor(shape: String, hardwareCursor: NSCursor?, visible: Bool) {
        let rect = StreamPointerGeometry.videoRect(in: bounds, video: videoSize)
        let backingScale = window?.backingScaleFactor ?? 1
        let scale = StreamPointerGeometry.scale(in: convertToBacking(bounds), video: videoSize)
        let hardwareChanged = hardwareCursor !== activeHardwareCursor || scale != activeCursorScale ||
            backingScale != activeBackingScale
        guard hardwareChanged || shape != activeCursorShape || visible != remoteCursorVisible ||
              rect != activeCursorRect else { return }
        activeCursorShape = shape
        remoteCursorVisible = visible
        activeCursorRect = rect
        activeCursorScale = scale
        activeBackingScale = backingScale
        activeHardwareCursor = hardwareCursor
        if hardwareChanged {
            scaledHardwareCursor = scale > 0 ? hardwareCursor.map {
                MacCursorShapeHelper.scaled($0, by: scale, backingScaleFactor: backingScale)
            } : nil
        }
        window?.invalidateCursorRects(for: self)
        if let win = window, win.isKeyWindow, input?.acceptsInput == true {
            let location = win.mouseLocationOutsideOfEventStream
            if rect.contains(convert(location, from: nil)), win.contentView?.hitTest(location) === self {
                resolvedCursor()?.set()
            }
        }
    }

    override func layout() {
        super.layout()
        updateCursor(shape: activeCursorShape, hardwareCursor: activeHardwareCursor, visible: remoteCursorVisible)
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        updateCursor(shape: activeCursorShape, hardwareCursor: activeHardwareCursor, visible: remoteCursorVisible)
    }

    func lockRelativeMouse() -> Bool {
        guard !relativeMouseLocked, let windowRef, let window, window.isKeyWindow,
              NSApp.isActive, input?.acceptsInput == true, !bounds.isEmpty,
              window.makeFirstResponder(self) else { return false }
        let rect = StreamPointerGeometry.videoRect(in: bounds, video: videoSize)
        let center = window.convertPoint(toScreen: convert(CGPoint(x: rect.midX, y: rect.midY), to: nil))
        // 固定在画面内，AppKit 才会把后续鼠标事件交给当前视图。
        let anchor = CGPoint(x: center.x, y: CGDisplayBounds(CGMainDisplayID()).height - center.y)
        guard CGWarpMouseCursorPosition(anchor) == .success,
              CGAssociateMouseAndMouseCursorPosition(boolean_t(0)) == .success else { return false }
        NSCursor.hide()
        windowRef.relativeMouseLocked = true
        return true
    }

    func releaseRelativeMouseLock() {
        guard let windowRef, relativeMouseLocked else { return }
        let result = CGAssociateMouseAndMouseCursorPosition(boolean_t(1))
        NSCursor.unhide()
        windowRef.relativeMouseLocked = false
        if result != .success {
            Logger(subsystem: "KenFutRemote", category: "input")
                .error("恢复鼠标移动失败（\(result.rawValue, privacy: .public)）。")
        }
    }

    private func resolvedCursor() -> NSCursor? {
        if !remoteCursorVisible { return MacCursorShapeHelper.hiddenCursor }
        if let scaledHardwareCursor { return scaledHardwareCursor }
        return MacCursorShapeHelper.nsCursor(for: activeCursorShape)
    }

    override func resetCursorRects() {
        super.resetCursorRects()
        if let cursor = resolvedCursor() {
            addCursorRect(StreamPointerGeometry.videoRect(in: bounds, video: videoSize), cursor: cursor)
        }
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow !== window {
            releaseHeldInput()
            removeFocusObservers()
        }
        super.viewWillMove(toWindow: newWindow)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        removeFocusObservers()
        guard let win = window else { return }
        win.isMovableByWindowBackground = false
        updateCursor(shape: activeCursorShape, hardwareCursor: activeHardwareCursor, visible: remoteCursorVisible)
        let nc = NotificationCenter.default
        focusObservers.append(
            nc.addObserver(forName: NSWindow.didResignKeyNotification, object: win, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.releaseHeldInput() }
            }
        )
        focusObservers.append(
            nc.addObserver(forName: NSApplication.didResignActiveNotification, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.releaseHeldInput() }
            }
        )
        focusObservers.append(
            nc.addObserver(forName: NSTextInputContext.keyboardSelectionDidChangeNotification,
                           object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.refreshInputSource() }
            }
        )
    }

    private func removeFocusObservers() {
        for obs in focusObservers {
            NotificationCenter.default.removeObserver(obs)
        }
        focusObservers.removeAll()
    }

    override func becomeFirstResponder() -> Bool {
        guard super.becomeFirstResponder() else { return false }
        refreshInputSource()
        return true
    }

    override func resignFirstResponder() -> Bool {
        guard super.resignFirstResponder() else { return false }
        releaseHeldInput()
        return true
    }

    func releaseHeldInput() {
        releaseRelativeMouseLock()
        leftHeld = false
        rightHeld = false
        heldOtherButtons.removeAll()
        scroll = ScrollDeltaAccumulator()
        if hasMarkedText() { inputContext?.discardMarkedText() }
        unmarkText()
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

    private func mapNormalizedPos(_ event: NSEvent, isDragging: Bool) -> CGPoint? {
        StreamPointerGeometry.normalized(convert(event.locationInWindow, from: nil),
                                         bounds: bounds, video: videoSize, isDragging: isDragging)
    }

    private func sendNormalizedPos(_ event: NSEvent, isDragging: Bool) {
        if !relativeMouseLocked, let point = mapNormalizedPos(event, isDragging: isDragging) {
            input?.send(.move(point.x, point.y))
        }
    }

    private func sendMotion(_ event: NSEvent, isDragging: Bool) {
        if relativeMouseLocked {
            if event.deltaX != 0 || event.deltaY != 0 {
                input?.send(.moveRelative(Double(event.deltaX), Double(event.deltaY)))
            }
        } else {
            sendNormalizedPos(event, isDragging: isDragging)
        }
    }

    override func mouseMoved(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        sendMotion(event, isDragging: leftHeld || rightHeld || !heldOtherButtons.isEmpty)
    }

    override func mouseDragged(with event: NSEvent) {
        guard leftHeld else { return }
        sendMotion(event, isDragging: true)
    }

    override func rightMouseDragged(with event: NSEvent) {
        guard rightHeld else { return }
        sendMotion(event, isDragging: true)
    }

    override func otherMouseDragged(with event: NSEvent) {
        guard let button = Int32(exactly: event.buttonNumber), heldOtherButtons.contains(button) else { return }
        sendMotion(event, isDragging: true)
    }

    override func mouseDown(with event: NSEvent) {
        // AppKit 可在窗口成为 key window 前送出 acceptsFirstMouse 允许的首次点击。
        guard prepareButtonDown(event) else { return }
        if window?.firstResponder !== self { window?.makeFirstResponder(self) }
        textAnchor = convert(event.locationInWindow, from: nil)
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
        guard prepareButtonDown(event) else { return }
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
        guard (2...4).contains(event.buttonNumber), prepareButtonDown(event) else { return }
        let button = Int32(event.buttonNumber)
        heldOtherButtons.insert(button)
        input?.send(.button(button, true))
    }

    override func otherMouseUp(with event: NSEvent) {
        guard let button = Int32(exactly: event.buttonNumber), heldOtherButtons.remove(button) != nil else { return }
        sendNormalizedPos(event, isDragging: true)
        input?.send(.button(button, false))
    }

    private func prepareButtonDown(_ event: NSEvent) -> Bool {
        guard window != nil, let input, input.acceptsInput else { return false }
        if !relativeMouseLocked {
            guard let point = mapNormalizedPos(event, isDragging: false) else { return false }
            input.send(.move(point.x, point.y))
        }
        input.suppressDeferredCommandTaps()
        return true
    }

    override func scrollWheel(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.scrollWheel(with: event); return }
        guard input?.acceptsInput == true, relativeMouseLocked || mapNormalizedPos(event, isDragging: false) != nil,
              let (x, y) = scroll.steps(x: event.scrollingDeltaX, y: event.scrollingDeltaY,
                                        precise: event.hasPreciseScrollingDeltas, inverted: naturalScroll) else { return }
        input?.send(.wheel(x, y))
    }

    func usesTextInput(for event: NSEvent) -> Bool {
        guard event.modifierFlags.intersection([.command, .control, .option]).isEmpty else { return false }
        if hasMarkedText() { return true }
        guard usesInputMethod else { return false }
        return event.characters?.unicodeScalars.contains {
            !CharacterSet.controlCharacters.contains($0) && !(0xF700...0xF8FF).contains($0.value)
        } ?? false
    }

    override func keyDown(with event: NSEvent) {
        guard input?.acceptsInput == true, usesTextInput(for: event) else {
            super.keyDown(with: event)
            return
        }
        interpretKeyEvents([event])
    }

    private func refreshInputSource() {
        guard let source = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(),
              let type = TISGetInputSourceProperty(source, kTISPropertyInputSourceType) else { return }
        let sourceType = Unmanaged<CFString>.fromOpaque(type).takeUnretainedValue()
        usesInputMethod = !CFEqual(sourceType, kTISTypeKeyboardLayout)
    }

    override func doCommand(by selector: Selector) {
        // 普通编辑键由键盘监视器转发，输入法未提交的命令无需在本机执行。
    }

    func insertText(_ string: Any, replacementRange: NSRange) {
        unmarkText()
        guard input?.acceptsInput == true,
              let text = (string as? NSAttributedString)?.string ?? (string as? String),
              !text.isEmpty else { return }
        if text.utf8.count <= StreamInputEvent.maxTextBytes {
            input?.send(.text(text))
            return
        }
        var chunk = ""
        var byteCount = 0
        for scalar in text.unicodeScalars {
            let length = scalar.utf8.count
            if byteCount + length > StreamInputEvent.maxTextBytes {
                input?.send(.text(chunk))
                chunk = ""
                byteCount = 0
            }
            chunk.unicodeScalars.append(scalar)
            byteCount += length
        }
        if !chunk.isEmpty { input?.send(.text(chunk)) }
    }

    func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        guard input?.acceptsInput == true else { return }
        markedText = (string as? NSAttributedString) ?? NSAttributedString(string: string as? String ?? "")
        markedSelection = selectedRange
        inputContext?.invalidateCharacterCoordinates()
    }

    func unmarkText() {
        markedText = NSAttributedString(string: "")
        markedSelection = NSRange(location: 0, length: 0)
    }

    func hasMarkedText() -> Bool { markedText.length > 0 }
    func markedRange() -> NSRange {
        hasMarkedText() ? NSRange(location: 0, length: markedText.length) : NSRange(location: NSNotFound, length: 0)
    }
    func selectedRange() -> NSRange { markedSelection }
    func validAttributesForMarkedText() -> [NSAttributedString.Key] { [] }

    func attributedSubstring(forProposedRange range: NSRange, actualRange: NSRangePointer?) -> NSAttributedString? {
        guard range.location < markedText.length else { return nil }
        let available = NSRange(location: range.location, length: min(range.length, markedText.length - range.location))
        actualRange?.pointee = available
        return markedText.attributedSubstring(from: available)
    }

    func firstRect(forCharacterRange range: NSRange, actualRange: NSRangePointer?) -> NSRect {
        actualRange?.pointee = markedSelection
        guard let window else { return .zero }
        let anchor = textAnchor ?? CGPoint(x: bounds.midX, y: bounds.midY)
        return window.convertToScreen(convert(CGRect(origin: anchor, size: CGSize(width: 1, height: 18)), to: nil))
    }

    func characterIndex(for point: NSPoint) -> Int { markedSelection.location }
}

@MainActor
func monitorStreamKeyboard(windowRef: StreamWindowRef, input: StreamInputRouter,
                           target: DevicePlatform, settings: @escaping () -> StreamKeyboardSettings,
                           isQualityPanelOpen: @escaping () -> Bool,
                           supportsRelativeMouseLock: Bool,
                           onToggleRelativeMouseLock: @escaping () -> Void,
                           onQuit: @escaping () -> Void) -> Any? {
    NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) { event in
        guard let window = windowRef.window, event.window === window,
              window.isKeyWindow, window.attachedSheet == nil, !isQualityPanelOpen(),
              input.acceptsInput else { return event }

        let settings = settings()
        let flags = event.modifierFlags
        let keyCode = event.keyCode
        let isHeld = input.isHoldingPhysicalKey(keyCode)
        if event.type == .keyDown {
            let modifiers = flags.intersection([.control, .option, .command, .shift])
            if keyCode == UInt16(kVK_Escape), modifiers == .option, windowRef.relativeMouseLocked {
                windowRef.pointerView?.releaseHeldInput()
                return nil
            }
            if supportsRelativeMouseLock, !isHeld, keyCode == UInt16(kVK_ANSI_L), modifiers == [.control, .option] {
                if !event.isARepeat { onToggleRelativeMouseLock() }
                return nil
            }
        }
        if !isHeld, settings.requiresQuitConfirmation(keyCode: keyCode, flags: flags) {
            input.suppressDeferredCommandTaps()
            if event.type == .keyDown, !event.isARepeat { onQuit() }
            return nil
        }
        if event.type != .flagsChanged,
           !isHeld, settings.keepsShortcutLocal(keyCode: keyCode, flags: flags) {
            if event.type == .keyDown { input.suppressDeferredCommandTaps() }
            return event
        }
        if event.type == .keyDown, !isHeld,
           let pointer = window.firstResponder as? PointerCaptureNSView, pointer.usesTextInput(for: event) {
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
            if flag == .command {
                let pressed = flags.contains(.command) && !input.isTrackingCommandKey(keyCode)
                if !pressed {
                    input.releaseCommandKey(keyCode, mapped: mapped)
                } else if settings.systemShortcutPassthrough {
                    input.sendPhysicalKey(keyCode, pressed: true, mapped: mapped)
                } else {
                    input.deferCommandKey(keyCode, mapped: mapped)
                    if !flags.intersection([.shift, .control, .option]).isEmpty {
                        input.suppressDeferredCommandTaps()
                    }
                }
                return event
            }
            input.suppressDeferredCommandTaps()
            var modifierFlags = flags
            if !settings.systemShortcutPassthrough,
               !input.isHoldingPhysicalKey(UInt16(kVK_RightCommand)), !input.isHoldingPhysicalKey(UInt16(kVK_Command)) {
                modifierFlags.remove(.command)
            }
            input.sendPhysicalKey(keyCode, pressed: flags.contains(flag) && !isHeld,
                                  mapped: settings.map(scanCode, flags: modifierFlags, target: target))
            return event
        }
        if event.type == .keyUp && !isHeld { return event }
        if event.type == .keyDown { input.forwardDeferredCommands() }
        input.sendPhysicalKey(keyCode, pressed: event.type == .keyDown, mapped: mapped)
        return nil
    }
}
