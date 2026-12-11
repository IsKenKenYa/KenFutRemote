import AppKit
import SwiftUI
import Testing
@testable import KenFutRemoteMac

struct BatchB1Tests {
    @Test @MainActor
    func streamCanvasDoesNotMoveWindow() {
        #expect(!PointerCaptureNSView().mouseDownCanMoveWindow)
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
    func ansiParsesColorAndStripsControlsAcrossEvents() {
        var parser = TerminalAnsiParser()
        var output = parser.parse(Data("plain\u{1b}[3".utf8))
        output.append(parser.parse(Data("1m红\u{1b}[0m\u{1b}[2J\u{1b}]0;标题".utf8)))
        output.append(parser.parse(Data("\u{1b}\\end\u{1b}]0;another title\u{7}!".utf8)))
        #expect(String(output.characters) == "plain红end!")
        #expect(output.runs.contains { $0.foregroundColor == .red })
        #expect(output.runs.last?.foregroundColor == nil)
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
        #expect(events.isEmpty)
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
