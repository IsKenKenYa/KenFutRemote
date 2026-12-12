// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Transparent AppKit pointer/scroll capture view forwarding aspect-fit normalized (0..1)
// 将鼠标移动、点击和滚动事件交给远控会话。

import AppKit
import Carbon.HIToolbox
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
    let remoteCursorVisible: Bool
    let naturalScroll: Bool
    let acceptsInput: Bool
    let input: StreamInputRouter

    func makeNSView(context: Context) -> PointerCaptureNSView {
        let v = PointerCaptureNSView()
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
    var naturalScroll = false

    private var activeCursorShape: String = "arrow"
    private var activeHardwareCursor: NSCursor?
    private var scaledHardwareCursor: NSCursor?
    private var activeCursorScale: CGFloat = 1
    private var remoteCursorVisible = true
    private var activeCursorRect = CGRect.zero
    private var inputEnabled = false
    private var leftHeld = false
    private var rightHeld = false
    private var middleHeld = false
    private var focusObservers: [NSObjectProtocol] = []
    private var scroll = ScrollDeltaAccumulator()
    private var markedText = NSAttributedString(string: "")
    private var markedSelection = NSRange(location: 0, length: 0)
    private var textAnchor: CGPoint?
    private var usesInputMethod = false

    private var videoSize: CGSize { CGSize(width: videoWidth, height: videoHeight) }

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
        let scale = MacCursorShapeHelper.clampedScale(StreamPointerGeometry.scale(in: bounds, video: videoSize))
        let hardwareChanged = hardwareCursor !== activeHardwareCursor || scale != activeCursorScale
        guard hardwareChanged || shape != activeCursorShape || visible != remoteCursorVisible ||
              rect != activeCursorRect else { return }
        activeCursorShape = shape
        remoteCursorVisible = visible
        activeCursorRect = rect
        activeCursorScale = scale
        activeHardwareCursor = hardwareCursor
        if hardwareChanged {
            scaledHardwareCursor = hardwareCursor.map { MacCursorShapeHelper.scaled($0, by: scale) }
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
        if newWindow == nil {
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

    private func releaseHeldInput() {
        leftHeld = false
        rightHeld = false
        middleHeld = false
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
        if input?.acceptsInput == true, let point = mapNormalizedPos(event, isDragging: isDragging) {
            input?.send(.move(point.x, point.y))
        }
    }

    override func mouseMoved(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        sendNormalizedPos(event, isDragging: leftHeld || rightHeld || middleHeld)
    }

    override func mouseDragged(with event: NSEvent) {
        guard window?.isKeyWindow == true, leftHeld else { return }
        sendNormalizedPos(event, isDragging: true)
    }

    override func rightMouseDragged(with event: NSEvent) {
        guard window?.isKeyWindow == true, rightHeld else { return }
        sendNormalizedPos(event, isDragging: true)
    }

    override func otherMouseDragged(with event: NSEvent) {
        guard window?.isKeyWindow == true, middleHeld, event.buttonNumber == 2 else { return }
        sendNormalizedPos(event, isDragging: true)
    }

    override func mouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.mouseDown(with: event); return }
        guard input?.acceptsInput == true, let point = mapNormalizedPos(event, isDragging: false) else { return }
        if window?.firstResponder !== self { window?.makeFirstResponder(self) }
        textAnchor = convert(event.locationInWindow, from: nil)
        input?.suppressDeferredCommandTaps()
        input?.send(.move(point.x, point.y))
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
        guard input?.acceptsInput == true, let point = mapNormalizedPos(event, isDragging: false) else { return }
        input?.suppressDeferredCommandTaps()
        input?.send(.move(point.x, point.y))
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
        guard event.buttonNumber == 2, input?.acceptsInput == true,
              let point = mapNormalizedPos(event, isDragging: false) else { return }
        input?.suppressDeferredCommandTaps()
        input?.send(.move(point.x, point.y))
        middleHeld = true
        input?.send(.button(2, true))
    }

    override func otherMouseUp(with event: NSEvent) {
        if middleHeld, event.buttonNumber == 2 {
            sendNormalizedPos(event, isDragging: true)
            middleHeld = false
            input?.send(.button(2, false))
        }
    }

    override func scrollWheel(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.scrollWheel(with: event); return }
        guard input?.acceptsInput == true, mapNormalizedPos(event, isDragging: false) != nil,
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
                           onQuit: @escaping () -> Void) -> Any? {
    NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) { event in
        guard let window = windowRef.window, event.window === window,
              window.isKeyWindow, window.attachedSheet == nil, !isQualityPanelOpen(),
              input.acceptsInput else { return event }

        let settings = settings()
        let flags = event.modifierFlags
        let keyCode = event.keyCode
        let isHeld = input.isHoldingPhysicalKey(keyCode)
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
