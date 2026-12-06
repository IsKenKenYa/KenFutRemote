// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Transparent AppKit pointer/scroll capture view forwarding aspect-fit normalized (0..1)
// mouse coordinates, clicks, and scroll wheel deltas to `MacRemoteMediaClient`.

import AppKit
import SwiftUI

@MainActor
final class StreamWindowRef {
    weak var window: NSWindow?
}

struct RemotePointerInputCaptureView: NSViewRepresentable {
    let windowRef: StreamWindowRef
    let videoWidth: Int
    let videoHeight: Int
    let cursorShape: String
    let onMove: (Double, Double) -> Void
    let onButton: (Int32, Bool) -> Void
    let onWheel: (Int32, Int32) -> Void
    let onFocusLost: () -> Void

    func makeNSView(context: Context) -> PointerCaptureNSView {
        let v = PointerCaptureNSView()
        v.windowRef = windowRef
        v.videoWidth = videoWidth
        v.videoHeight = videoHeight
        v.updateCursorShape(cursorShape)
        v.onMove = onMove
        v.onButton = onButton
        v.onWheel = onWheel
        v.onFocusLost = onFocusLost
        return v
    }

    func updateNSView(_ nsView: PointerCaptureNSView, context: Context) {
        nsView.windowRef = windowRef
        nsView.videoWidth = videoWidth
        nsView.videoHeight = videoHeight
        nsView.updateCursorShape(cursorShape)
        nsView.onMove = onMove
        nsView.onButton = onButton
        nsView.onWheel = onWheel
        nsView.onFocusLost = onFocusLost
    }
}

final class PointerCaptureNSView: NSView {
    weak var windowRef: StreamWindowRef?
    var videoWidth: Int = 0
    var videoHeight: Int = 0
    var onMove: ((Double, Double) -> Void)?
    var onButton: ((Int32, Bool) -> Void)?
    var onWheel: ((Int32, Int32) -> Void)?
    var onFocusLost: (() -> Void)?

    private var activeCursorShape: String = "arrow"
    private var leftHeld = false
    private var rightHeld = false
    private var middleHeld = false
    private var focusObservers: [NSObjectProtocol] = []

    override var acceptsFirstResponder: Bool { true }

    func updateCursorShape(_ shape: String) {
        guard shape != activeCursorShape else { return }
        activeCursorShape = shape
        window?.invalidateCursorRects(for: self)
    }

    override func resetCursorRects() {
        super.resetCursorRects()
        if let cursor = MacCursorShapeHelper.nsCursor(for: activeCursorShape) {
            addCursorRect(bounds, cursor: cursor)
        }
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow == nil {
            releaseHeldButtons()
            removeFocusObservers()
            if windowRef?.window === window {
                windowRef?.window = nil
            }
        }
        super.viewWillMove(toWindow: newWindow)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        removeFocusObservers()
        windowRef?.window = window
        guard let win = window else { return }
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
        if leftHeld { leftHeld = false; onButton?(0, false) }
        if rightHeld { rightHeld = false; onButton?(1, false) }
        if middleHeld { middleHeld = false; onButton?(2, false) }
        onFocusLost?()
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
        if let (nx, ny) = mapNormalizedPos(event, isDragging: isDragging) {
            onMove?(nx, ny)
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
        onButton?(0, true)
    }

    override func mouseUp(with event: NSEvent) {
        if leftHeld {
            sendNormalizedPos(event, isDragging: true)
            leftHeld = false
            onButton?(0, false)
        }
    }

    override func rightMouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.rightMouseDown(with: event); return }
        sendNormalizedPos(event, isDragging: false)
        rightHeld = true
        onButton?(1, true)
    }

    override func rightMouseUp(with event: NSEvent) {
        if rightHeld {
            sendNormalizedPos(event, isDragging: true)
            rightHeld = false
            onButton?(1, false)
        }
    }

    override func otherMouseDown(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.otherMouseDown(with: event); return }
        sendNormalizedPos(event, isDragging: false)
        middleHeld = true
        onButton?(2, true)
    }

    override func otherMouseUp(with event: NSEvent) {
        if middleHeld {
            sendNormalizedPos(event, isDragging: true)
            middleHeld = false
            onButton?(2, false)
        }
    }

    override func scrollWheel(with event: NSEvent) {
        guard window?.isKeyWindow == true else { super.scrollWheel(with: event); return }
        onWheel?(Int32(event.scrollingDeltaX.rounded()), Int32(event.scrollingDeltaY.rounded()))
    }
}
