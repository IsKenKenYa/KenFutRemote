@frozen public struct KfrRdInputEvent: Equatable, Sendable {
    public var kind: UInt32
    public var code: UInt32
    public var flags: UInt32
    public var reserved: UInt32
    public var a: Double
    public var b: Double

    public init(kind: UInt32, code: UInt32 = 0, flags: UInt32 = 0, a: Double = 0, b: Double = 0) {
        self.kind = kind
        self.code = code
        self.flags = flags
        self.reserved = 0
        self.a = a
        self.b = b
    }
}

public enum KfrRdInputEventKind {
    public static let mouseMoveAbs: UInt32 = 0
    public static let mouseMoveRel: UInt32 = 1
    public static let mouseButton: UInt32 = 2
    public static let mouseWheel: UInt32 = 3
    public static let key: UInt32 = 4
    public static let releaseAll: UInt32 = 5
}

extension StreamInputEvent {
    var binaryEvent: KfrRdInputEvent? {
        switch self {
        case .move(let x, let y):
            .init(kind: KfrRdInputEventKind.mouseMoveAbs, a: x, b: y)
        case .moveRelative(let dx, let dy):
            .init(kind: KfrRdInputEventKind.mouseMoveRel, a: dx, b: dy)
        case .button(let code, let pressed):
            .init(kind: KfrRdInputEventKind.mouseButton, code: UInt32(bitPattern: code), flags: pressed ? 1 : 0)
        case .wheel(let dx, let dy):
            .init(kind: KfrRdInputEventKind.mouseWheel, a: Double(dx), b: Double(dy))
        case .key(let code, let pressed, let modifiers):
            .init(kind: KfrRdInputEventKind.key, code: UInt32(code),
                  flags: (UInt32(modifiers & 0x0f) << 8) | (pressed ? 1 : 0))
        case .releaseAll:
            .init(kind: KfrRdInputEventKind.releaseAll)
        case .text, .sas:
            nil
        }
    }
}

extension KfrRdInputEvent {
    func legacyEvent() throws -> StreamInputEvent? {
        let pressed = (flags & 1) != 0
        switch kind {
        case KfrRdInputEventKind.mouseMoveAbs:
            return .move(a, b)
        case KfrRdInputEventKind.mouseButton where code <= 4:
            return .button(Int32(code), pressed)
        case KfrRdInputEventKind.mouseWheel:
            if let dx = Int32(exactly: a), let dy = Int32(exactly: b) { return .wheel(dx, dy) }
        case KfrRdInputEventKind.key where code > 0 && code <= UInt16.max:
            return .key(UInt16(code), pressed, UInt8((flags >> 8) & 0x0f))
        case KfrRdInputEventKind.releaseAll:
            // 旧组件只认识逐个松开事件，StreamInputRouter 已将它们送出。
            return nil
        default:
            break
        }
        throw KfrRdBridgeError.invalidText
    }
}

struct StreamInputBatchCoalescer {
    enum Transmission: Equatable, Sendable {
        case binary([KfrRdInputEvent])
        case text(String)
        case sas

        func send(on bridge: KfrRdBridge, handle: UInt64) throws {
            switch self {
            case .binary(let events): try bridge.sendInputEvents(handle, events)
            case .text(let text): try bridge.sendInput(handle, StreamInputEvent.text(text).rustDeskJSON())
            case .sas: try bridge.sendSas(handle)
            }
        }
    }

    static let motionInterval: Duration = .milliseconds(3)
    private var pendingMove: KfrRdInputEvent?
    var hasPendingMove: Bool { pendingMove != nil }

    mutating func append(_ event: StreamInputEvent) -> [Transmission] {
        if var binary = event.binaryEvent {
            let isRelative = binary.kind == KfrRdInputEventKind.mouseMoveRel
            if isRelative || binary.kind == KfrRdInputEventKind.mouseMoveAbs {
                if let pendingMove, pendingMove.kind != binary.kind {
                    self.pendingMove = binary
                    return [.binary([pendingMove])]
                }
                if isRelative, let pendingMove {
                    binary.a += pendingMove.a
                    binary.b += pendingMove.b
                }
                pendingMove = binary
                return []
            }

            var batch = takePendingMove()
            batch.append(binary)
            return [.binary(batch)]
        }
        let batch = takePendingMove()
        let fallback: Transmission
        switch event {
        case .text(let text): fallback = .text(text)
        case .sas: fallback = .sas
        default: return []
        }
        return batch.isEmpty ? [fallback] : [.binary(batch), fallback]
    }

    mutating func flush() -> [Transmission] {
        let batch = takePendingMove()
        return batch.isEmpty ? [] : [.binary(batch)]
    }

    private mutating func takePendingMove() -> [KfrRdInputEvent] {
        guard let pendingMove else { return [] }
        self.pendingMove = nil
        return [pendingMove]
    }
}
