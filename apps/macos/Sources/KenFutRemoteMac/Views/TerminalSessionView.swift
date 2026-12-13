import AppKit
import SwiftTerm
import SwiftUI

struct TerminalSize: Encodable, Equatable, Sendable {
    static let terminalID: Int32 = 0
    let terminal_id = TerminalSize.terminalID
    let rows: UInt16
    let cols: UInt16

    init?(columns: Int, rows: Int) {
        guard columns > 0, rows > 0, let cols = UInt16(exactly: columns),
              let rows = UInt16(exactly: rows) else { return nil }
        self.cols = cols
        self.rows = rows
    }
}

struct TerminalInput: Encodable, Sendable {
    let terminal_id = TerminalSize.terminalID
    let data: String

    init?(_ bytes: ArraySlice<UInt8>) {
        guard !bytes.isEmpty, let data = String(bytes: bytes, encoding: .utf8) else { return nil }
        self.data = data
    }
}

struct TerminalSessionView: View {
    let service: KfrRdService
    let peerId: String
    let peerName: String
    let cachedPassword: String?
    var onAuthenticated: ((String) -> Void)? = nil
    @Environment(\.dismiss) private var dismiss
    @State private var handle: UInt64?
    @State private var attempt = UUID()
    @State private var nextPassword: String?
    @State private var challenge: KfrRdAuthenticationChallenge?
    @State private var surface = TerminalSurface()
    @State private var size: TerminalSize?
    @State private var opened = false
    @State private var status = "正在连接远端终端…"
    @State private var errorMessage: String?
    @State private var commands: AsyncStream<Command>.Continuation?

    private enum Command: Sendable {
        case input(TerminalInput)
        case resize(TerminalSize)
    }

    private struct TerminalID: Encodable, Sendable {
        let terminal_id = TerminalSize.terminalID
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("远程终端 · \(peerName)", systemImage: "terminal")
                    .font(.headline)
                Spacer()
                Text(status).foregroundStyle(.secondary)
                Button("关闭") { dismiss() }
            }
            RemoteTerminalView(surface: surface, input: send, resize: resize)
                .id(attempt)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .accessibilityLabel("远程终端")
            if let errorMessage {
                Text(errorMessage).font(.footnote).foregroundStyle(CcPalette.danger)
            }
        }
        .padding(16)
        .frame(minWidth: 680, minHeight: 420)
        .task(id: attempt) { await connect(attempt: attempt) }
        .sheet(item: $challenge) { (challenge: KfrRdAuthenticationChallenge) in
            SessionAuthenticationSheet(challenge: challenge, submit: { code, trusted in
                try await authenticate(challenge, code: code, trusted: trusted)
            }, cancel: { dismiss() })
            .id(challenge.id)
        }
    }

    private func connect(attempt current: UUID) async {
        errorMessage = nil
        status = "正在连接远端终端…"
        let password = nextPassword ?? cachedPassword ?? ""
        nextPassword = nil
        let (events, outgoing) = AsyncStream<Command>.makeStream()
        var link: KfrRdSessionLink?
        var openingSize: TerminalSize?
        var commandTask: Task<Void, Never>?
        do {
            let openedLink = try await service.openSession(peerId: peerId, password: password, mode: .terminal)
            link = openedLink
            guard openedLink.supportsTerminal else { throw KfrRdBridgeError.missingSymbol("kfr_rd_session_terminal_call") }
            if current == attempt && !Task.isCancelled {
                handle = openedLink.handle
                terminalEvents: for await event in openedLink.events where event.sessionHandle == openedLink.handle {
                    guard current == attempt, !Task.isCancelled else { break }
                    switch event.payload {
                    case .authentication(let required):
                        opened = false
                        status = "等待身份验证"
                        challenge = required
                    case .terminal(let output) where output.terminalId == TerminalSize.terminalID:
                        if output.closed {
                            status = opened ? "终端已关闭" : "远端未能打开终端"
                            opened = false
                            openingSize = nil
                            break terminalEvents
                        } else if let error = output.error, !error.isEmpty {
                            errorMessage = "远端终端报错，请检查对方设备的终端权限。"
                        } else {
                            if !opened {
                                opened = true
                                status = "已连接"
                                if let size, size != openingSize { outgoing.yield(.resize(size)) }
                            }
                            if !output.data.isEmpty { await surface.feed(output.data) }
                        }
                    default:
                        break
                    }
                    if event.type == .sessionState {
                        if event.state == "connected", openingSize == nil {
                            challenge = nil
                            onAuthenticated?(password)
                            status = "正在打开远端终端…"
                            guard let terminalSize = surface.gridSize ?? size ?? TerminalSize(columns: 80, rows: 24) else {
                                throw KfrRdBridgeError.invalidResponse("读取终端尺寸")
                            }
                            size = terminalSize
                            try await call(openedLink.handle, .open, terminalSize)
                            openingSize = terminalSize
                            guard current == attempt, !Task.isCancelled else { break }
                            commands = outgoing
                            commandTask = Task { await forward(events, handle: openedLink.handle, attempt: current) }
                        } else if event.state == "error", challenge != nil {
                            continue
                        } else if ["closed", "disconnected", "failed", "error"].contains(event.state ?? "") {
                            if challenge != nil { continue }
                            status = "远端会话已结束"
                            opened = false
                            break
                        }
                    }
                }
            }
        } catch {
            if current == attempt && !Task.isCancelled {
                errorMessage = error.localizedDescription
                status = "连接已停止"
            }
        }
        if current == attempt {
            commands = nil
            handle = nil
            opened = false
        }
        outgoing.finish()
        commandTask?.cancel()
        await commandTask?.value
        if let link {
            if openingSize != nil {
                do { try await call(link.handle, .close, TerminalID()) }
                catch {
                    if current == attempt && !Task.isCancelled { errorMessage = error.localizedDescription }
                }
            }
            await service.closeSession(link.handle)
        }
    }

    private func authenticate(_ challenge: KfrRdAuthenticationChallenge, code: String, trusted: Bool) async throws {
        guard let handle, self.challenge?.id == challenge.id else { return }
        if challenge.isTwoFactor {
            try await service.perform { try $0.submitTwoFactor(handle, code: code, trustDevice: trusted) }
            if self.challenge?.id == challenge.id { self.challenge = nil }
        } else {
            self.challenge = nil
            nextPassword = code
            attempt = UUID()
        }
    }

    private func call<T: Encodable & Sendable>(_ handle: UInt64, _ operation: KfrRdTerminalOperation, _ parameters: T) async throws {
        try await service.perform { try $0.terminalCall(handle, operation: operation, parameters: parameters) }
    }

    private func forward(_ events: AsyncStream<Command>, handle: UInt64, attempt current: UUID) async {
        for await event in events {
            guard current == attempt, !Task.isCancelled else { return }
            do {
                switch event {
                case .input(let input): try await call(handle, .input, input)
                case .resize(let size): try await call(handle, .resize, size)
                }
            } catch {
                if current == attempt && !Task.isCancelled { errorMessage = error.localizedDescription }
            }
        }
    }

    private func resize(_ newSize: TerminalSize) {
        guard newSize != size else { return }
        size = newSize
        if opened { commands?.yield(.resize(newSize)) }
    }

    private func send(_ bytes: ArraySlice<UInt8>) {
        guard opened, !bytes.isEmpty else { return }
        guard let input = TerminalInput(bytes) else {
            errorMessage = "终端输入需要使用 UTF-8 编码。"
            return
        }
        commands?.yield(.input(input))
    }
}

@MainActor
private final class TerminalSurface {
    weak var view: SwiftTerm.TerminalView?

    var gridSize: TerminalSize? {
        guard let terminal = view?.getTerminal() else { return nil }
        return TerminalSize(columns: terminal.cols, rows: terminal.rows)
    }

    func feed(_ data: Data) async {
        guard let view else { return }
        // 大段终端输出分段处理，留出时间处理窗口事件。
        let chunkBytes = 8_192
        var offset = data.startIndex
        while offset < data.endIndex, !Task.isCancelled {
            let end = min(offset + chunkBytes, data.endIndex)
            view.feed(byteArray: ArraySlice(data[offset..<end]))
            offset = end
            if offset < data.endIndex { await Task.yield() }
        }
    }
}

private struct RemoteTerminalView: NSViewRepresentable {
    let surface: TerminalSurface
    let input: (ArraySlice<UInt8>) -> Void
    let resize: (TerminalSize) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(input: input, resize: resize) }

    func makeNSView(context: Context) -> FocusedTerminalView {
        let view = FocusedTerminalView(frame: .zero)
        view.terminalDelegate = context.coordinator
        surface.view = view
        return view
    }

    func updateNSView(_ view: FocusedTerminalView, context: Context) {
        context.coordinator.input = input
        context.coordinator.resize = resize
    }

    final class FocusedTerminalView: SwiftTerm.TerminalView {
        override func performKeyEquivalent(with event: NSEvent) -> Bool {
            if window?.firstResponder === self,
               event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command,
               event.charactersIgnoringModifiers == "c" {
                if let text = getSelection(), !text.isEmpty {
                    let pasteboard = NSPasteboard.general
                    pasteboard.clearContents()
                    pasteboard.setString(text, forType: .string)
                }
                return true
            }
            return super.performKeyEquivalent(with: event)
        }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            guard let window else { return }
            DispatchQueue.main.async { [weak self, weak window] in
                guard let self, let window, self.window === window else { return }
                window.makeFirstResponder(self)
            }
        }
    }

    @MainActor
    final class Coordinator: @preconcurrency TerminalViewDelegate {
        var input: (ArraySlice<UInt8>) -> Void
        var resize: (TerminalSize) -> Void

        init(input: @escaping (ArraySlice<UInt8>) -> Void, resize: @escaping (TerminalSize) -> Void) {
            self.input = input
            self.resize = resize
        }

        func send(source: SwiftTerm.TerminalView, data: ArraySlice<UInt8>) { input(data) }

        func sizeChanged(source: SwiftTerm.TerminalView, newCols: Int, newRows: Int) {
            guard let size = TerminalSize(columns: newCols, rows: newRows) else { return }
            resize(size)
        }

        func setTerminalTitle(source: SwiftTerm.TerminalView, title: String) {}
        func hostCurrentDirectoryUpdate(source: SwiftTerm.TerminalView, directory: String?) {}
        func scrolled(source: SwiftTerm.TerminalView, position: Double) {}
        func rangeChanged(source: SwiftTerm.TerminalView, startY: Int, endY: Int) {}

        func clipboardCopy(source: SwiftTerm.TerminalView, content: Data) {
            guard let text = String(data: content, encoding: .utf8), !text.isEmpty else { return }
            let pasteboard = NSPasteboard.general
            pasteboard.clearContents()
            pasteboard.setString(text, forType: .string)
        }
    }
}
