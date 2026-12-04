// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Independent native TCP port forwarding panel with Rust :47990 admin-port guardrail validation.

import Foundation
import SwiftUI

struct PortForwardRuleItem: Identifiable, Hashable {
    let id: String
    var localBind: String
    var remoteHost: String
    var remotePort: UInt16
    var active: Bool
    var bytesTx: UInt64
    var bytesRx: UInt64
}

struct PortForwardPanelView: View {
    let device: DeviceItem
    let rustCore: RustCoreDynamicClient?
    let onClose: () -> Void

    @State private var rules: [PortForwardRuleItem] = [
        PortForwardRuleItem(
            id: "ssh-default",
            localBind: "127.0.0.1:2222",
            remoteHost: "127.0.0.1",
            remotePort: 22,
            active: false,
            bytesTx: 0,
            bytesRx: 0
        ),
    ]
    @State private var newRuleId: String = ""
    @State private var newLocalBind: String = "127.0.0.1:8080"
    @State private var newRemoteHost: String = "127.0.0.1"
    @State private var newRemotePortText: String = "80"
    @State private var validationMessage: String?

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            Divider()
            addRuleBar
            if let validationMessage {
                Text(validationMessage)
                    .font(.caption)
                    .foregroundStyle(.orange)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
            }
            Divider()
            List {
                ForEach($rules) { $rule in
                    HStack(spacing: 12) {
                        Circle()
                            .fill(rule.active ? Color.green : Color.secondary.opacity(0.4))
                            .frame(width: 8, height: 8)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(rule.id)
                                .font(.subheadline.weight(.semibold))
                            Text("\(rule.localBind) → \(rule.remoteHost):\(rule.remotePort)")
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Toggle("启用", isOn: $rule.active)
                            .labelsHidden()
                            .toggleStyle(.switch)
                            .disabled(true)
                            .help("需在已连接的远端 QUIC 端口转发会话中启用")
                        Button(role: .destructive) {
                            rules.removeAll { $0.id == rule.id }
                        } label: {
                            Image(systemName: "trash")
                        }
                        .buttonStyle(.borderless)
                    }
                    .padding(.vertical, 4)
                }
            }
            .listStyle(.inset)
        }
        .frame(minWidth: 720, minHeight: 460)
    }

    private var headerBar: some View {
        HStack(spacing: 12) {
            Image(systemName: "point.3.connected.trianglepath.dotted")
                .foregroundStyle(.purple)
            VStack(alignment: .leading, spacing: 2) {
                Text("TCP 端口映射 · \(device.displayName)")
                    .font(.headline)
                Text("复用单端口 :52888 QUIC 可靠流 · 自动拦截管理端口 :47990")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Button("关闭") {
                onClose()
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
    }

    private var addRuleBar: some View {
        HStack(spacing: 8) {
            TextField("名称", text: $newRuleId)
                .frame(width: 90)
            TextField("本地监听", text: $newLocalBind)
                .frame(width: 150)
            TextField("远端主机", text: $newRemoteHost)
                .frame(width: 130)
            TextField("远端端口", text: $newRemotePortText)
                .frame(width: 80)
            Button("添加规则") {
                addRule()
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .textFieldStyle(.roundedBorder)
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }

    private func addRule() {
        validationMessage = nil
        guard let port = UInt16(newRemotePortText.trimmingCharacters(in: .whitespacesAndNewlines)), port > 0 else {
            validationMessage = "请输入 1 到 65535 之间的有效远端端口号。"
            return
        }
        if port == 47_990 || rustCore?.validatePortForward(remotePort: port) == -2 {
            validationMessage = "安全策略已拦截管理端口 :47990，禁止转发。"
            return
        }
        let ruleId = newRuleId.trimmingCharacters(in: .whitespacesAndNewlines)
        let finalId = ruleId.isEmpty ? "fwd-\(port)" : ruleId
        guard !rules.contains(where: { $0.id == finalId }) else {
            validationMessage = "规则名称「\(finalId)」已存在。"
            return
        }
        rules.append(
            PortForwardRuleItem(
                id: finalId,
                localBind: newLocalBind.trimmingCharacters(in: .whitespacesAndNewlines),
                remoteHost: newRemoteHost.trimmingCharacters(in: .whitespacesAndNewlines),
                remotePort: port,
                active: false,
                bytesTx: 0,
                bytesRx: 0
            )
        )
        validationMessage = "规则已通过安全策略校验并暂存于当前面板（关闭面板后清空，需在远端端口转发通道建立后激活）。"
        newRuleId = ""
    }
}
