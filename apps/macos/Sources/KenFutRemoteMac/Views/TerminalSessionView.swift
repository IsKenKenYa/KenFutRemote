import SwiftUI

struct TerminalSessionView: View {
    let service: KfrRdService
    let peerId: String
    let peerName: String
    let cachedPassword: String?
    let onAuthenticated: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var handle: UInt64?
    @State private var attempt = UUID()
    @State private var nextPassword: String?
    @State private var challenge: KfrRdAuthenticationChallenge?
    @State private var size = TerminalSize(terminal_id: 0, rows: 24, cols: 80)
    @State private var opened = false
    @State private var transcript = AttributedString()
    @State private var command = ""
    @State private var status = "正在连接远端终端…"
    @State private var errorMessage: String?
    @State private var sending = false

    private struct TerminalSize: Encodable, Equatable, Sendable {
        let terminal_id: Int32
        let rows: UInt16
        let cols: UInt16
    }

    private struct TerminalInput: Encodable, Sendable {
        let terminal_id: Int32
        let data: String
    }

    private struct TerminalID: Encodable, Sendable {
        let terminal_id: Int32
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
            GeometryReader { geometry in
                ScrollViewReader { proxy in
                    ScrollView {
                        Text(transcript)
                            .font(.system(size: 12, design: .monospaced))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Color.clear.frame(height: 1).id("终端末尾")
                    }
                    .padding(8)
                    .background(.black.opacity(0.08), in: .rect(cornerRadius: 8))
                    .onChange(of: transcript) { _, _ in proxy.scrollTo("终端末尾", anchor: .bottom) }
                }
                .onChange(of: geometry.size, initial: true) { _, size in resize(size) }
            }
            HStack {
                TextField("输入命令", text: $command)
                    .font(.system(.body, design: .monospaced))
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(sendCommand)
                    .onKeyPress(.tab) {
                        send("\t")
                        return .handled
                    }
                    .onKeyPress("c", phases: .down) { press in
                        guard press.modifiers == .control else { return .ignored }
                        send("\u{03}")
                        return .handled
                    }
                Button("发送", action: sendCommand)
                Button("Tab") { send("\t") }
                    .keyboardShortcut(.tab, modifiers: [])
                Button("中断命令") { send("\u{03}") }
                    .keyboardShortcut("c", modifiers: .control)
            }
            .disabled(!opened || sending)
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
        var parser = TerminalAnsiParser()
        var link: KfrRdSessionLink?
        var requestedTerminal = false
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
                    case .terminal(let output) where output.terminalId == size.terminal_id:
                        if output.closed {
                            status = opened ? "终端已关闭" : "远端未能打开终端"
                            opened = false
                            requestedTerminal = false
                            break terminalEvents
                        } else if let error = output.error, !error.isEmpty {
                            errorMessage = "远端终端报错，请检查对方设备的终端权限。"
                        } else {
                            opened = true
                            status = "已连接"
                            if !output.data.isEmpty {
                                let (nextParser, nextTranscript) = await TerminalAnsiParser.render(
                                    output.data, parser: parser, transcript: transcript
                                )
                                guard current == attempt, !Task.isCancelled else { break terminalEvents }
                                parser = nextParser
                                transcript = nextTranscript
                            }
                        }
                    default:
                        break
                    }
                    if event.type == .sessionState {
                        if event.state == "connected", !requestedTerminal {
                            challenge = nil
                            onAuthenticated(password)
                            status = "正在打开远端终端…"
                            try await call(openedLink.handle, .open, size)
                            requestedTerminal = true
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
            if current == attempt {
                errorMessage = error.localizedDescription
                status = "连接已停止"
            }
        }
        if let link {
            if requestedTerminal {
                do { try await call(link.handle, .close, TerminalID(terminal_id: size.terminal_id)) }
                catch {
                    if current == attempt && !Task.isCancelled { errorMessage = error.localizedDescription }
                }
            }
            await service.closeSession(link.handle)
        }
        if current == attempt {
            handle = nil
            opened = false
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

    private func resize(_ viewport: CGSize) {
        let newSize = TerminalSize(terminal_id: size.terminal_id,
            rows: UInt16(clamping: max(1, Int((viewport.height - 16) / 16))),
            cols: UInt16(clamping: max(1, Int((viewport.width - 16) / 8))))
        guard newSize != size else { return }
        size = newSize
        guard opened, let handle else { return }
        Task {
            do { try await call(handle, .resize, newSize) }
            catch { errorMessage = error.localizedDescription }
        }
    }

    private func sendCommand() {
        send(command.isEmpty ? "\n" : command + "\r", clearCommand: true)
    }

    private func send(_ text: String, clearCommand: Bool = false) {
        guard opened, let handle, !sending else { return }
        sending = true
        let submittedCommand = command
        let input = TerminalInput(terminal_id: size.terminal_id, data: text)
        Task {
            defer { sending = false }
            do {
                try await call(handle, .input, input)
                if clearCommand, command == submittedCommand { command = "" }
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }
}

struct TerminalAnsiParser: Sendable {
    private enum State: Sendable {
        case text, escape, escapeIntermediate, csi, controlString, controlStringEscape
    }

    private static let colors: [Color] = [
        .black, .red, .green, .yellow, .blue, .purple, .cyan, .white,
        .gray, .pink, .mint, .orange, .indigo, .purple, .teal, .white,
    ]
    private var state = State.text
    private var foreground: Int?
    private var parameters: [UInt8] = []
    private var text: [UInt8] = []

    static func render(_ data: Data, parser: Self, transcript: AttributedString) async -> (Self, AttributedString) {
        var parser = parser
        var transcript = transcript
        transcript.append(parser.parse(data))
        if transcript.characters.count > 65_536 {
            let end = transcript.endIndex
            let start = transcript.characters.index(end, offsetBy: -16_384)
            transcript = AttributedString(transcript[start..<end])
        }
        return (parser, transcript)
    }

    mutating func parse(_ data: Data) -> AttributedString {
        var output = AttributedString()
        for byte in data {
            switch state {
            case .text:
                if byte == 0x1B {
                    flush(into: &output)
                    state = .escape
                } else if byte >= 0x20 && byte != 0x7F || byte == 0x09 || byte == 0x0A || byte == 0x0D {
                    text.append(byte)
                }
            case .escape:
                switch byte {
                case 0x5B:
                    parameters.removeAll(keepingCapacity: true)
                    state = .csi
                case 0x5D, 0x50, 0x58, 0x5E, 0x5F: state = .controlString
                case 0x20...0x2F: state = .escapeIntermediate
                case 0x1B: break
                default: state = .text
                }
            case .escapeIntermediate:
                if byte == 0x1B { state = .escape }
                else if !(0x20...0x2F).contains(byte) { state = .text }
            case .csi:
                switch byte {
                case 0x40...0x7E:
                    if byte == 0x6D, parameters.count < 64 { applySGR() }
                    state = .text
                case 0x1B: state = .escape
                case 0x18, 0x1A: state = .text
                default:
                    if parameters.count < 64 { parameters.append(byte) }
                }
            case .controlString:
                if byte == 0x07 { state = .text }
                else if byte == 0x1B { state = .controlStringEscape }
            case .controlStringEscape:
                if byte == 0x5C || byte == 0x07 { state = .text }
                else if byte != 0x1B { state = .controlString }
            }
        }
        flush(into: &output, preservePartialUTF8: true)
        return output
    }

    private mutating func flush(into output: inout AttributedString, preservePartialUTF8: Bool = false) {
        guard !text.isEmpty else { return }
        var end = text.count
        if preservePartialUTF8, let lead = text.indices.reversed().prefix(4).first(where: { text[$0] & 0xC0 != 0x80 }) {
            let expected = switch text[lead] {
            case 0xC2...0xDF: 2
            case 0xE0...0xEF: 3
            case 0xF0...0xF4: 4
            default: 1
            }
            if end - lead < expected { end = lead }
        }
        guard end > 0 else { return }
        var run = AttributedString(String(decoding: text[..<end], as: UTF8.self))
        if let foreground { run.foregroundColor = Self.colors[foreground] }
        output.append(run)
        text.removeFirst(end)
    }

    private mutating func applySGR() {
        let fields = String(decoding: parameters, as: UTF8.self).split(separator: ";", omittingEmptySubsequences: false)
        if fields.isEmpty { foreground = nil }
        var remainingColorFields = 0
        for (index, field) in fields.enumerated() {
            if remainingColorFields > 0 {
                remainingColorFields -= 1
                continue
            }
            switch field.isEmpty ? 0 : Int(field) {
            case 0, 39: foreground = nil
            case let color? where (30...37).contains(color): foreground = color - 30
            case let color? where (90...97).contains(color): foreground = color - 82
            case 38, 48, 58:
                if index + 1 < fields.count {
                    remainingColorFields = fields[index + 1] == "2" ? 4 : 2
                }
            default: break
            }
        }
    }
}
