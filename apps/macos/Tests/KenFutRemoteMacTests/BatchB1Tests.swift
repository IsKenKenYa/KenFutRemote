import AppKit
import SwiftUI
import Testing
@testable import KenFutRemoteMac

struct BatchB1Tests {
    @Test @MainActor
    func streamCanvasDoesNotMoveWindow() {
        let canvas = PointerCaptureNSView()
        #expect(!canvas.mouseDownCanMoveWindow)
        #expect(canvas.acceptsFirstMouse(for: nil))
    }

    @Test
    func letterboxClicksAndDragEdges() {
        let bounds = CGRect(x: 0, y: 0, width: 200, height: 200)
        let video = CGSize(width: 200, height: 100)
        let bar = CGPoint(x: 100, y: 175)
        #expect(StreamPointerGeometry.normalized(bar, bounds: bounds, video: video, isDragging: false) == nil)
        #expect(StreamPointerGeometry.normalized(CGPoint(x: 100, y: 100), bounds: bounds, video: video,
                                                 isDragging: false) == CGPoint(x: 0.5, y: 0.5))
        #expect(StreamPointerGeometry.normalized(CGPoint(x: -10, y: 200), bounds: bounds, video: video,
                                                 isDragging: true) == .zero)
        #expect(StreamPointerGeometry.normalized(CGPoint(x: 210, y: -20), bounds: bounds, video: video,
                                                 isDragging: true) == CGPoint(x: 1, y: 1))
    }

    @Test
    func scrollAccumulatesFractionsAndPreservesRemainder() {
        var scroll = ScrollDeltaAccumulator()
        for _ in 0..<47 {
            #expect(scroll.steps(x: 0.25, y: -0.25, precise: true, inverted: false) == nil)
        }
        #expect(scroll.steps(x: 0.5, y: -0.5, precise: true, inverted: false)?.x == 1)
        #expect(scroll.steps(x: 11.75, y: -11.75, precise: true, inverted: true)?.y == 1)
        #expect(scroll.steps(x: 0, y: 1, precise: false, inverted: false)?.y == 1)
    }

    @Test
    func cursorVisibilityDecodesFromBothEventKinds() throws {
        let decoder = JSONDecoder()
        let hidden = try decoder.decode(KfrRdEvent.self,
            from: Data(#"{"type":"cursor_visibility","session_handle":8,"visible":false}"#.utf8))
        #expect(hidden.type == .cursorVisibility)
        #expect(hidden.sessionHandle == 8)
        #expect(hidden.visible == false)
        let shape = try decoder.decode(KfrRdEvent.self,
            from: Data(#"{"type":"cursor","session_handle":8,"shape":"arrow","visible":true}"#.utf8))
        #expect(shape.visible == true)
    }

    @Test
    func terminalRequestPreservesGridAndControlBytes() throws {
        #expect(TerminalSize(columns: 0, rows: 24) == nil)
        #expect(TerminalSize(columns: 80, rows: Int(UInt16.max) + 1) == nil)
        let size = try #require(TerminalSize(columns: 132, rows: 43))
        #expect(size == TerminalSize(columns: 132, rows: 43))
        #expect(size != TerminalSize(columns: 132, rows: 44))
        let wire = try JSONEncoder().encode(size)
        #expect(try JSONDecoder().decode([String: Int].self, from: wire) == ["terminal_id": 0, "cols": 132, "rows": 43])

        let input = "\u{03}\t\r\u{1b}[A中文"
        let bytes = Array(("x" + input).utf8).dropFirst()
        #expect(TerminalInput(bytes)?.data == input)
        #expect(TerminalInput([]) == nil)
        #expect(TerminalInput([0xFF]) == nil)
    }

    @Test @MainActor
    func commandTapAndLocalShortcutHaveDifferentRemoteEvents() {
        let router = StreamInputRouter(isViewOnly: false, mayControl: true)
        var events: [StreamInputEvent] = []
        router.attach { events.append($0) }
        router.grantInput(true)
        let command = MappedStreamKey(scanCode: 0xE05B, modifiers: 8)
        router.deferCommandKey(55, mapped: command)
        router.suppressDeferredCommandTaps()
        router.releaseCommandKey(55, mapped: command)
        #expect(events.isEmpty)
        router.deferCommandKey(55, mapped: command)
        router.releaseHeldInput()
        router.releaseCommandKey(55, mapped: command)
        #expect(events == [.releaseAll])
        events.removeAll()
        router.deferCommandKey(55, mapped: command)
        router.releaseCommandKey(55, mapped: .init(scanCode: command.scanCode, modifiers: 0))
        #expect(events == [.key(command.scanCode, true, 8), .key(command.scanCode, false, 0)])
        events.removeAll()
        router.deferCommandKey(55, mapped: command)
        router.forwardDeferredCommands()
        router.sendPhysicalKey(17, pressed: true, mapped: .init(scanCode: 0x0014, modifiers: 8))
        #expect(events == [.key(command.scanCode, true, 8), .key(0x0014, true, 8)])
    }

    @Test
    func textInputIsBoundedByUTF8Bytes() throws {
        let wire = try StreamInputEvent.text("中文").rustDeskJSON()
        let json = try JSONDecoder().decode([String: String].self, from: Data(wire.utf8))
        #expect(json == ["type": "text", "text": "中文"])
        #expect(throws: KfrRdBridgeError.self) { try StreamInputEvent.text("").rustDeskJSON() }
        #expect(throws: KfrRdBridgeError.self) {
            try StreamInputEvent.text(String(repeating: "中", count: 342)).rustDeskJSON()
        }
    }
}
