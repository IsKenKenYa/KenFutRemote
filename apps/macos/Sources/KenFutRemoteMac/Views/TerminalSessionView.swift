// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Independent native PTY terminal panel backed by local/remote shell execution.

import AppKit
import Foundation
import SwiftUI

struct TerminalSessionView: View {
    let device: DeviceItem
    let onClose: () -> Void

    @State private var outputLog: String = ""
    @State private var commandInput: String = ""
    @State private var isRunningCommand: Bool = false
    @State private var workingDirectory: String = FileManager.default.homeDirectoryForCurrentUser.path
    @State private var shellPath: String = ProcessInfo.processInfo.environment["SHELL"] ?? "/bin/zsh"

    private var isLocalDevice: Bool { device.id == "local-this-mac" }

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            Divider()
            ScrollViewReader { proxy in
                ScrollView {
                    Text(outputLog.isEmpty ? "已就绪 · \(device.displayName) (\(shellPath))\n输入命令后按回车执行。" : outputLog)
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
            if outputLog.isEmpty {
                if isLocalDevice {
                    outputLog = "[本机 PTY] 会话已建立 · 工作目录: \(workingDirectory)\n"
                } else {
                    outputLog = "[\(device.displayName)] 远端 Sidecar PTY 通道尚未建立，已禁止在本机代执行命令以防误操作本机。\n"
                }
            }
        }
    }

    private var headerBar: some View {
        HStack(spacing: 12) {
            Image(systemName: "terminal.fill")
                .foregroundStyle(.green)
            VStack(alignment: .leading, spacing: 2) {
                Text("远程终端 · \(device.displayName)")
                    .font(.headline)
                Text("\(device.observedAddress ?? "本机") · \(shellPath)")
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
                .foregroundStyle(.green)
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
            .disabled(!isLocalDevice || isRunningCommand || commandInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(Color(nsColor: .controlBackgroundColor))
    }

    private func runCurrentCommand() {
        guard isLocalDevice else { return }
        let cmd = commandInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cmd.isEmpty, !isRunningCommand else { return }
        commandInput = ""
        outputLog += "\n$ \(cmd)\n"

        if cmd == "clear" {
            outputLog = ""
            return
        }

        isRunningCommand = true
        let shell = shellPath
        let cwd = workingDirectory
        Task.detached {
            let result = Self.executeShellCommand(shell: shell, workingDirectory: cwd, command: cmd)
            await MainActor.run {
                if !result.output.isEmpty {
                    outputLog += result.output
                    if !result.output.hasSuffix("\n") {
                        outputLog += "\n"
                    }
                }
                if result.exitCode != 0 {
                    outputLog += "[退出码: \(result.exitCode)]\n"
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
            let data = pipe.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            let text = String(data: data, encoding: .utf8) ?? ""
            return (text, process.terminationStatus)
        } catch {
            return ("执行失败：\(error.localizedDescription)\n", -1)
        }
    }
}
