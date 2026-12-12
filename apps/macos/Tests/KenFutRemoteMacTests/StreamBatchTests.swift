import AppKit
import Foundation
import SwiftTerm
import Testing
@testable import KenFutRemoteMac

struct StreamBatchTests {
    @Test @MainActor
    func draggingRemoteTitleBandNeverMovesLocalWindow() throws {
        let (window, pointer) = makePointerWindow()
        defer { window.close() }
        let input = StreamInputRouter(isViewOnly: false, mayControl: true)
        var sent: [StreamInputEvent] = []
        input.attach { sent.append($0) }
        input.grantInput(true)
        pointer.input = input

        #expect(!pointer.mouseDownCanMoveWindow)
        #expect(pointer.acceptsFirstMouse(for: nil))
        let origin = window.frame.origin
        let top = pointer.bounds.maxY - 2
        pointer.mouseDown(with: try mouseEvent(.leftMouseDown, x: 48, y: top, window: window))
        pointer.mouseDragged(with: try mouseEvent(.leftMouseDragged, x: 80, y: top, window: window))
        pointer.mouseUp(with: try mouseEvent(.leftMouseUp, x: 80, y: top, window: window))

        #expect(window.frame.origin == origin)
        #expect(sent == [.move(0.15, 0.01), .button(0, true), .move(0.25, 0.01),
                         .move(0.25, 0.01), .button(0, false)])
    }

    @Test(arguments: [NSApplication.didResignActiveNotification, NSWindow.didResignKeyNotification]) @MainActor
    func focusLossClearsSideButtonsAndKeys(notification: Notification.Name) throws {
        let (window, pointer) = makePointerWindow()
        defer { window.close() }
        let input = StreamInputRouter(isViewOnly: false, mayControl: true)
        var sent: [KfrRdInputEvent] = []
        input.attach(supportsReleaseAll: true) { event in
            if let binary = event.binaryEvent { sent.append(binary) }
        }
        input.grantInput(true)
        pointer.input = input

        for button in [3, 4] {
            pointer.otherMouseDown(with: try sideMouseEvent(.otherMouseDown, button: button, window: window))
            pointer.otherMouseDragged(with: try sideMouseEvent(.otherMouseDragged, button: button, window: window))
        }
        input.sendPhysicalKey(0, pressed: true, mapped: .init(scanCode: 0x1e, modifiers: 0))
        #expect(sent.filter { $0.kind == 2 } == [.init(kind: 2, code: 3, flags: 1),
                                                 .init(kind: 2, code: 4, flags: 1)])
        #expect(sent.filter { $0.kind == 0 }.count == 4)
        #expect(sent.last == .init(kind: 4, code: 0x1e, flags: 1))
        let sender: Any? = notification == NSWindow.didResignKeyNotification ? window : NSApp
        NotificationCenter.default.post(name: notification, object: sender)
        #expect(sent.last == .init(kind: 5))
        sent.removeAll()

        for button in [3, 4] {
            pointer.otherMouseDragged(with: try sideMouseEvent(.otherMouseDragged, button: button, window: window))
            pointer.otherMouseUp(with: try sideMouseEvent(.otherMouseUp, button: button, window: window))
            input.send(.button(Int32(button), false))
        }
        input.sendPhysicalKey(0, pressed: false, mapped: .init(scanCode: 0x1e, modifiers: 0))
        #expect(sent.isEmpty)
    }

    @MainActor
    private func makePointerWindow() -> (NSWindow, PointerCaptureNSView) {
        _ = NSApplication.shared
        let frame = NSRect(x: 0, y: 0, width: 320, height: 200)
        let window = NSWindow(contentRect: frame, styleMask: [.titled, .fullSizeContentView],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        let pointer = PointerCaptureNSView(frame: NSRect(origin: .zero, size: frame.size))
        pointer.videoWidth = 320
        pointer.videoHeight = 200
        window.contentView = pointer
        return (window, pointer)
    }

    @MainActor
    private func mouseEvent(_ type: NSEvent.EventType, x: CGFloat, y: CGFloat, window: NSWindow) throws -> NSEvent {
        try #require(NSEvent.mouseEvent(with: type, location: NSPoint(x: x, y: y), modifierFlags: [],
                                       timestamp: 0, windowNumber: window.windowNumber, context: nil,
                                       eventNumber: 0, clickCount: 1, pressure: 1))
    }

    @MainActor
    private func sideMouseEvent(_ type: NSEvent.EventType, button: Int, window _: NSWindow) throws -> NSEvent {
        let cgType: CGEventType = switch type {
        case .otherMouseDown: .otherMouseDown
        case .otherMouseDragged: .otherMouseDragged
        case .otherMouseUp: .otherMouseUp
        default: .otherMouseDown
        }
        let screenHeight = CGDisplayBounds(CGMainDisplayID()).height
        let pos = CGPoint(x: 100, y: screenHeight > 100 ? screenHeight - 100 : 100)
        let cgEvent = try #require(CGEvent(mouseEventSource: nil, mouseType: cgType,
                                           mouseCursorPosition: pos, mouseButton: .center))
        cgEvent.setIntegerValueField(.mouseEventButtonNumber, value: Int64(button))
        let event = try #require(NSEvent(cgEvent: cgEvent))
        #expect(event.locationInWindow == NSPoint(x: 100, y: 100))
        #expect(event.buttonNumber == button)
        return event
    }

    @Test @MainActor
    func nativeReleaseAllClearsHeldButtonsAndKeys() {
        let input = StreamInputRouter(isViewOnly: false, mayControl: true)
        var sent: [StreamInputEvent] = []
        input.attach(supportsReleaseAll: true) { sent.append($0) }
        input.grantInput(true)
        input.send(.button(0, true))
        input.send(.key(0x1e, true, 0))
        input.releaseHeldInput()
        input.send(.button(0, false))
        input.send(.key(0x1e, false, 0))
        #expect(sent == [.button(0, true), .key(0x1e, true, 0), .releaseAll])
    }

    @Test
    func inputMatchesTheCLayoutAndEncoding() throws {
        typealias Layout = MemoryLayout<KfrRdInputEvent>
        #expect(Layout.size == 32)
        #expect(Layout.stride == 32)
        #expect(Layout.alignment == 8)
        #expect(Layout.offset(of: \.kind) == 0)
        #expect(Layout.offset(of: \.code) == 4)
        #expect(Layout.offset(of: \.flags) == 8)
        #expect(Layout.offset(of: \.reserved) == 12)
        #expect(Layout.offset(of: \.a) == 16)
        #expect(Layout.offset(of: \.b) == 24)
        #expect(KfrRdInputEventKind.mouseMoveRel == 1)

        let cases: [(StreamInputEvent, KfrRdInputEvent)] = [
            (.move(0.25, 0.75), .init(kind: 0, a: 0.25, b: 0.75)),
            (.button(3, true), .init(kind: 2, code: 3, flags: 1)),
            (.button(3, false), .init(kind: 2, code: 3)),
            (.button(4, true), .init(kind: 2, code: 4, flags: 1)),
            (.button(4, false), .init(kind: 2, code: 4)),
            (.wheel(-2, 3), .init(kind: 3, a: -2, b: 3)),
            (.key(0xE01D, true, 0x0B), .init(kind: 4, code: 0xE01D, flags: 0x0B01)),
            (.key(0xE01D, false, 0x02), .init(kind: 4, code: 0xE01D, flags: 0x0200)),
            (.releaseAll, .init(kind: 5)),
        ]
        for (input, expected) in cases {
            #expect(input.binaryEvent == expected)
            if input != .releaseAll { #expect(try expected.legacyEvent() == input) }
        }
        #expect(StreamInputEvent.text("输入").binaryEvent == nil)
        #expect(StreamInputEvent.sas.binaryEvent == nil)
    }

    @Test
    func absoluteMotionCoalescesAtLeastFiveToOne() {
        let inputCount = 24
        var coalescer = StreamInputBatchCoalescer()
        var sent: [StreamInputBatchCoalescer.Transmission] = []
        for index in 1...inputCount {
            sent += coalescer.append(.move(Double(index) / 32, 0.5))
        }
        sent += coalescer.flush()
        let events = sent.flatMap { transmission -> [KfrRdInputEvent] in
            guard case .binary(let events) = transmission else { return [] }
            return events
        }
        #expect((1...(inputCount / 5)).contains(events.count))
        #expect(events.last == .init(kind: 0, a: 0.75, b: 0.5))
    }

    @Test
    func relativeMotionSumsEveryDeltaAndKeepsInputOrder() throws {
        let first = StreamInputEvent.moveRelative(3.5, -2)
        let second = StreamInputEvent.moveRelative(-1.25, 5)
        let sum = KfrRdInputEvent(kind: 1, a: 2.25, b: 3)
        #expect(first.binaryEvent == .init(kind: 1, a: 3.5, b: -2))
        #expect(MemoryLayout<KfrRdInputEvent>.stride == 32)

        var coalescer = StreamInputBatchCoalescer()
        for boundary: StreamInputEvent in [.button(3, true), .key(0x1e, true, 0), .wheel(0, 1), .releaseAll] {
            let binary = try #require(boundary.binaryEvent)
            #expect(coalescer.append(first).isEmpty)
            #expect(coalescer.append(second).isEmpty)
            #expect(coalescer.append(boundary) == [.binary([sum, binary])])
            #expect(coalescer.flush().isEmpty)
        }
        #expect(coalescer.append(first).isEmpty)
        #expect(coalescer.append(second).isEmpty)
        #expect(coalescer.append(.move(0.75, 0.5)) == [.binary([sum])])
        #expect(coalescer.flush() == [.binary([.init(kind: 0, a: 0.75, b: 0.5)])])
    }

    @Test
    func localAndRemoteMuteTogglesStayIndependent() {
        let initial = StreamAudioMuteState()
        var state = initial
        state.localAudioMuted.toggle()
        #expect(state.remoteAudioEnabled)
        #expect(state.muteChange(from: initial) == true)
        let localMuted = state
        state.remoteAudioEnabled.toggle()
        #expect(state.localAudioMuted)
        #expect(state.muteChange(from: localMuted) == nil)
        let bothMuted = state
        state.localAudioMuted.toggle()
        #expect(!state.remoteAudioEnabled)
        #expect(state.muteChange(from: bothMuted) == nil)
        let remoteDisabled = state
        state.remoteAudioEnabled.toggle()
        #expect(!state.localAudioMuted)
        #expect(state.muteChange(from: remoteDisabled) == false)
    }

    @Test(arguments: [1.0, 2.0, 3.0]) @MainActor
    func hardwareCursorKeepsHotSpotInBackingPixels(backingScale: Double) throws {
        let backing = CGFloat(backingScale)
        let rgba = Data(repeating: 255, count: 16 * 24 * 4)
        let base = try #require(MacCursorShapeHelper.makeHardwareCursor(
            rgbaData: rgba, width: 16, height: 24, hotX: 3, hotY: 5))
        let direct = try #require(MacCursorShapeHelper.makeHardwareCursor(
            rgbaData: rgba, width: 16, height: 24, hotX: 3, hotY: 5, scale: 0.25, backingScaleFactor: backing))
        let resized = MacCursorShapeHelper.scaled(base, by: 0.25, backingScaleFactor: backing)
        for cursor in [direct, resized] {
            #expect(abs(cursor.image.size.width * backing - 4) < 0.0001)
            #expect(abs(cursor.image.size.height * backing - 6) < 0.0001)
            #expect(abs(cursor.hotSpot.x * backing - 0.75) < 0.0001)
            #expect(abs(cursor.hotSpot.y * backing - 1.25) < 0.0001)
        }
    }

    @Test @MainActor
    func swiftTermFeedsANSIBytesAndResizes() throws {
        let view = SwiftTerm.TerminalView(frame: CGRect(x: 0, y: 0, width: 640, height: 480))
        view.feed(byteArray: ArraySlice("\u{1B}[32mOK\u{1B}[0m\r\n".utf8))
        let terminal = view.getTerminal()
        #expect(terminal.getLine(row: 0)?.translateToString(trimRight: true) == "OK")
        view.resize(cols: 96, rows: 32)
        let size = try #require(TerminalSize(columns: terminal.cols, rows: terminal.rows))
        #expect(size.cols == 96)
        #expect(size.rows == 32)
        #expect(TerminalSize(columns: 0, rows: 32) == nil)
        #expect(TerminalInput(ArraySlice("\u{1B}[A".utf8))?.data == "\u{1B}[A")
        #expect(TerminalInput([]) == nil)
        #expect(TerminalInput([0xff]) == nil)
    }

    @Test
    func motionFlushesLatestOnlyAtTimerOrBeforeNonMove() throws {
        let latest = StreamInputEvent.move(0.8, 0.4)
        let move = try #require(latest.binaryEvent)
        var coalescer = StreamInputBatchCoalescer()
        #expect(StreamInputBatchCoalescer.motionInterval == .milliseconds(3))
        #expect(coalescer.append(.move(0.1, 0.2)).isEmpty)
        #expect(coalescer.append(latest).isEmpty)
        #expect(coalescer.flush() == [.binary([move])])
        #expect(coalescer.flush().isEmpty)

        let immediate: [StreamInputEvent] = [.button(0, true), .key(0x1e, true, 0), .wheel(0, 1), .releaseAll]
        for input in immediate {
            let binary = try #require(input.binaryEvent)
            #expect(coalescer.append(.move(0.1, 0.2)).isEmpty)
            #expect(coalescer.append(latest).isEmpty)
            #expect(coalescer.append(input) == [.binary([move, binary])])
            #expect(coalescer.flush().isEmpty)
            #expect(coalescer.append(input) == [.binary([binary])])
        }

        #expect(coalescer.append(latest).isEmpty)
        #expect(coalescer.append(.text("输入")) == [.binary([move]), .text("输入")])
        #expect(coalescer.append(latest).isEmpty)
        #expect(coalescer.append(.sas) == [.binary([move]), .sas])
    }

    @Test
    func telemetryAcceptsLegacyAndExtendedStats() throws {
        let legacyFields = #""fps":60,"rtt_ms":12.5,"route_tag":"LAN","codec":"h265","width":1920,"height":1080,"bitrate_kbps":11000"#
        let extendedFields = #""transport_tier":"kfr_udp_fec","fec_recovery_rate":0.6,"target_bitrate_mbps":50,"actual_bitrate_mbps":42.3,"display_refresh_hz":144,"effective_ceiling_mbps":120,"ceiling_reason":"public_relay_cap""#
        let decoder = JSONDecoder()
        let legacy = try decoder.decode(KfrRdSessionStats.self, from: Data("{\(legacyFields)}".utf8))
        #expect(legacy.routeTag == "LAN")
        #expect(legacy.bitrateKbps == 11_000)
        #expect(legacy.transportTier == nil)
        #expect(legacy.fecRecoveryRate == nil)
        #expect(legacy.targetBitrateMbps == nil)
        #expect(legacy.actualBitrateMbps == nil)
        #expect(legacy.displayRefreshHz == nil)
        #expect(legacy.effectiveCeilingMbps == nil)
        #expect(legacy.ceilingReason == nil)

        let wire = #"{"type":"quality","session_handle":8,"# + legacyFields + "," + extendedFields + "}"
        let extended = try decoder.decode(KfrRdSessionStats.self, from: Data("{\(legacyFields),\(extendedFields)}".utf8))
        let event = try decoder.decode(KfrRdEvent.self, from: Data(wire.utf8))
        guard case .quality(let quality) = event.payload else {
            Issue.record("Expected quality event")
            return
        }
        #expect(event.sessionHandle == 8)
        for stats in [extended, quality] {
            #expect(stats.transportTier == "kfr_udp_fec")
            #expect(stats.fecRecoveryRate == 0.6)
            #expect(stats.targetBitrateMbps == 50)
            #expect(stats.actualBitrateMbps == 42.3)
            #expect(stats.displayRefreshHz == 144)
            #expect(stats.effectiveCeilingMbps == 120)
            #expect(stats.ceilingReason == "public_relay_cap")
        }
    }

    @Test
    func protocolAndBitrateUseContractValues() throws {
        #expect(StreamTransportMode.allCases.map(\.rawValue) == [
            "auto", "usb_wired", "lan_direct", "ipv6_direct", "kfr_udp_fec", "rustdesk_compat",
        ])
        #expect(StreamTransportMode.usbWired.displayName == "USB 有线")
        #expect(StreamTransportMode.routeLabel(transportTier: "usb_wired", routeTag: "Relay") == "USB-Wired")
        #expect(StreamTransportMode.routeLabel(transportTier: nil, routeTag: "WG-P2P-IPv6") == "IPv6 直连")
        #expect(StreamBitratePreset.allCases.map(\.rawValue) == [0, 10, 25, 50, 100, 200, 500])
        #expect(StreamBitratePreset.auto.displayName == "Auto")
        #expect(StreamBitratePreset.mbps500.displayName == "500 Mbps")

        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let mode = try decoder.decode(KfrRdTransportModeSetting.self, from: Data(
            #"{"mode":"auto","usb_interfaces":[{"name":"en5","ip":"169.254.1.2","kind":"usb_ncm"}]}"#.utf8))
        #expect(mode.mode == .auto)
        #expect(mode.usbInterfaces.first?.kind == .usbNcm)
        let bitrate = try decoder.decode(KfrRdStreamBitrateSetting.self,
            from: Data(#"{"bitrate_mbps":25,"chroma_444":true}"#.utf8))
        #expect(bitrate.bitrateMbps == 25)
        #expect(bitrate.chroma444)
    }
}
