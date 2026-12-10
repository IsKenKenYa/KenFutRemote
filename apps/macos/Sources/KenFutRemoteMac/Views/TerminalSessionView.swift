import SwiftUI

struct TerminalSessionView: View {
    let service: KfrRdService
    let peerId: String
    let peerName: String
    @Environment(\.dismiss) private var dismiss
    @State private var handle: UInt64?
    @State private var attempt = UUID()
    @State private var nextPassword = ""
    @State private var challenge: KfrRdAuthenticationChallenge?
    @State private var size = TerminalSize(terminal_id: 0, rows: 24, cols: 80)
    @State private var opened = false
    @State private var transcript = ""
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
                        Text(verbatim: transcript)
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
                Button("发送", action: sendCommand).disabled(command.isEmpty)
                Button("中断命令") { send("\u{03}") }
            }
            .disabled(!opened || sending)
            if let errorMessage {
                Text(errorMessage).font(.footnote).foregroundStyle(CcPalette.danger)
            }
        }
        .padding(16)
        .frame(minWidth: 680, minHeight: 420)
        .task(id: attempt) { await connect(attempt: attempt) }
        .sheet(item: $challenge) { challenge in
            SessionAuthenticationSheet(challenge: challenge, submit: { code, trusted in
                try await authenticate(challenge, code: code, trusted: trusted)
            }, cancel: { dismiss() })
            .id(challenge.id)
        }
    }

    private func connect(attempt current: UUID) async {
        errorMessage = nil
        status = "正在连接远端终端…"
        let password = nextPassword
        nextPassword = ""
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
                            transcript.append(String(decoding: output.data, as: UTF8.self))
                            if transcript.utf8.count > 65_536 {
                                transcript = String(transcript.suffix(16_384))
                            }
                        }
                    default:
                        break
                    }
                    if event.type == .sessionState {
                        if event.state == "connected", !requestedTerminal {
                            challenge = nil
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
        guard !command.isEmpty else { return }
        send(command + "\r", clearCommand: true)
    }

    private func send(_ text: String, clearCommand: Bool = false) {
        guard opened, let handle, !sending else { return }
        sending = true
        let input = TerminalInput(terminal_id: size.terminal_id, data: text)
        Task {
            defer { sending = false }
            do {
                try await call(handle, .input, input)
                if clearCommand { command = "" }
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }
}
