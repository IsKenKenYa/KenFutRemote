// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Independent native PTY terminal panel backed by `:52888` `kfr-sidecar-v1` remote PTY or local shell.

import AppKit
import Foundation
import SwiftUI

struct TerminalSessionView: View {
    let device: DeviceItem
    let isLocalDevice: Bool
    let unifiedCore: KfrUnifiedCoreBridge?
    let sidecar: SidecarClientBridge
    let onClose: () -> Void

    @State private var outputLog: String = ""
    @State private var commandInput: String = ""
    @State private var isRunningCommand: Bool = false
    @State private var workingDirectory: String = FileManager.default.homeDirectoryForCurrentUser.path
    @State private var shellPath: String = ProcessInfo.processInfo.environment["SHELL"] ?? "/bin/zsh"
    @State private var remotePtyHandleBits: UInt?
    @State private var pollTask: Task<Void, Never>?
    @State private var activeWriteCount: Int = 0
    @State private var passcodeInput: String = ""
    @State private var needsPasscode: Bool = false

    private var canExecute: Bool {
        isLocalDevice || remotePtyHandleBits != nil
    }

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            if !isLocalDevice && needsPasscode {
                HStack(spacing: 8) {
                    Text("请输入 6 位验证码以启动远端 PTY：")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    SecureField("6 位验证码", text: $passcodeInput)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 120)
                    Button("连接") {
                        connectRemotePty(passcode: passcodeInput)
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(passcodeInput.count < 6)
                    Spacer()
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
            }
            Divider()
            ScrollViewReader { proxy in
                ScrollView {
                    Text(outputLog.isEmpty ? "已就绪 · \(device.displayName)\n输入命令后按回车执行。" : outputLog)
                        .font(.system(size: 12.5, design: .monospaced))
                        .foregroundStyle(Color(red: 0.88, green: 0.94, blue: 0.90))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .textSelection(.enabled)
                        .padding(14)
                        .id("terminal-bottom")
                }
                .background(Color(red: 0.08, green: 0.09, blue: 0.11))
                .onChange(of: outputLog) { _, _ in
                    proxy.scrollTo("terminal-bottom", anchor: .bottom)
                }
            }
            Divider()
            inputBar
        }
        .frame(minWidth: 760, minHeight: 500)
        .onAppear {
            if isLocalDevice {
                if outputLog.isEmpty {
                    outputLog = "本机终端已连接 · 工作目录 \(workingDirectory)\n"
                }
            } else {
                connectRemotePty(passcode: nil)
            }
        }
        .onDisappear {
            closeRemotePty()
        }
    }

    private var headerBar: some View {
        HStack(spacing: 12) {
            Image(systemName: KfrIcon.terminal.rawValue)
                .foregroundStyle(CcPalette.accentText)
            CcStatusDot(color: isLocalDevice || remotePtyHandleBits != nil ? CcPalette.success : CcPalette.textTertiary)
            VStack(alignment: .leading, spacing: 2) {
                Text("远程终端 · \(device.displayName)")
                    .font(.headline)
                Text("\(device.observedAddress ?? "本机") · \(isLocalDevice ? shellPath : "kfr-sidecar-v1 PTY")")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Button("清屏") {
                outputLog = ""
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button("关闭") {
                closeRemotePty()
                onClose()
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
    }

    private var inputBar: some View {
        HStack(spacing: 10) {
            Text("$")
                .font(.system(size: 13, weight: .bold, design: .monospaced))
                .foregroundStyle(CcPalette.accentText)
            TextField("输入 Shell 命令，例如 uname -a / ls -la", text: $commandInput)
                .textFieldStyle(.plain)
                .font(.system(size: 13, design: .monospaced))
                .onSubmit {
                    runCurrentCommand()
                }
            Button {
                runCurrentCommand()
            } label: {
                if isRunningCommand {
                    ProgressView()
                        .controlSize(.small)
                } else {
                    Text("执行")
                }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
            .disabled(!canExecute || isRunningCommand || commandInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(Color(nsColor: .controlBackgroundColor))
    }

    private func connectRemotePty(passcode: String?) {
        guard let endpoint = device.observedAddress, !endpoint.isEmpty else {
            outputLog += "设备缺少直连地址，请完成直连配对后重试。\n"
            return
        }
        guard let unifiedCore else {
            outputLog += "远程终端未就绪，请重新打开应用。\n"
            return
        }
        outputLog += "正在连接 \(device.displayName) 的终端…\n"
        let clientName = Host.current().localizedName ?? "KenFutRemote-Mac"
        let bridge = sidecar
        Task {
            let res = await unifiedCore.directConnect(
                endpointAddr: endpoint,
                passcode: passcode,
                pairPermanently: false,
                clientDisplayName: clientName
            )
            guard res.accepted, let sid = res.session_id, !res.spki_sha256_hex.isEmpty else {
                await MainActor.run {
                    if res.needs_passcode {
                        needsPasscode = true
                        outputLog += "请输入 6 位验证码以连接远程终端。\n"
                    } else {
                        outputLog += "认证失败 · \(res.error ?? res.reason ?? "未知错误")\n"
                    }
                }
                return
            }
            let ctx = SidecarSessionContext(
                endpoint: res.endpoint.isEmpty ? endpoint : res.endpoint,
                spkiSha256Hex: res.spki_sha256_hex,
                sessionId: sid
            )
            let handleBits: UInt? = await Task.detached {
                bridge.openPty(ctx: ctx, cols: 120, rows: 36).map { UInt(bitPattern: $0) }
            }.value
            await MainActor.run {
                if let handleBits {
                    needsPasscode = false
                    remotePtyHandleBits = handleBits
                    outputLog += "远程终端已连接 \(ctx.endpoint)\n"
                    startRemotePollLoop(handleBits: handleBits)
                } else {
                    outputLog += "无法启动远程终端，请检查远端控制权限。\n"
                }
            }
        }
    }

    private func startRemotePollLoop(handleBits: UInt) {
        pollTask?.cancel()
        let bridge = sidecar
        pollTask = Task.detached {
            while !Task.isCancelled {
                guard let ptr = UnsafeMutableRawPointer(bitPattern: handleBits) else { break }
                guard let poll = bridge.pollPty(ptr, timeoutMs: 120) else { break }
                if let text = poll.output, !text.isEmpty {
                    await MainActor.run {
                        outputLog += text
                    }
                }
                if poll.exited == true {
                    let code = poll.exit_code ?? 0
                    await MainActor.run {
                        outputLog += "\n远程终端已退出 · 退出码 \(code)\n"
                    }
                    break
                }
            }
        }
    }

    private func closeRemotePty() {
        let task = pollTask
        pollTask = nil
        task?.cancel()
        if let bits = remotePtyHandleBits {
            remotePtyHandleBits = nil
            let bridge = sidecar
            Task {
                // 等待轮询任务彻底退出 FFI 后再释放 PTY 句柄，避免关闭窗口时发生悬空访问。
                await task?.value
                while activeWriteCount > 0 {
                    try? await Task.sleep(nanoseconds: 10_000_000)
                }
                await Task.detached {
                    if let ptr = UnsafeMutableRawPointer(bitPattern: bits) {
                        bridge.closePty(ptr)
                    }
                }.value
            }
        }
    }

    private func runCurrentCommand() {
        let cmd = commandInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cmd.isEmpty, !isRunningCommand else { return }
        commandInput = ""
        if cmd == "clear" {
            outputLog = ""
            return
        }

        if let bits = remotePtyHandleBits {
            let bridge = sidecar
            activeWriteCount += 1
            Task {
                await Task.detached {
                    if let ptr = UnsafeMutableRawPointer(bitPattern: bits) {
                        _ = bridge.writePty(ptr, text: cmd + "\n")
                    }
                }.value
                activeWriteCount = max(0, activeWriteCount - 1)
            }
            return
        }

        guard isLocalDevice else { return }
        outputLog += "\n$ \(cmd)\n"
        isRunningCommand = true
        let shell = shellPath
        let cwd = workingDirectory
        Task.detached {
            let result = Self.executeShellCommand(shell: shell, workingDirectory: cwd, command: cmd)
            await MainActor.run {
                if !result.output.isEmpty {
                    outputLog += result.output
                    if !result.output.hasSuffix("\n") { outputLog += "\n" }
                }
                if result.exitCode != 0 {
                    outputLog += "退出码 \(result.exitCode)\n"
                }
                isRunningCommand = false
            }
        }
    }

    private nonisolated static func executeShellCommand(
        shell: String,
        workingDirectory: String,
        command: String
    ) -> (output: String, exitCode: Int32) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: shell)
        process.arguments = ["-c", command]
        process.currentDirectoryURL = URL(fileURLWithPath: workingDirectory)
        var env = ProcessInfo.processInfo.environment
        env["TERM"] = "xterm-256color"
        env["KFR_IN_MUX"] = "1"
        process.environment = env

        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        do {
            try process.run()
            process.waitUntilExit()
            let data = pipe.fileHandleForReading.readDataToEndOfFile()
            return (String(data: data, encoding: .utf8) ?? "", process.terminationStatus)
        } catch {
            return (error.localizedDescription, -1)
        }
    }
}
