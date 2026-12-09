// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Independent native TCP port forwarding panel backed by `:52888` `kfr-portfwd-v1`.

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

/// Serializes `portForwardStatus` polling and `stopPortForward` teardown so a handle is never freed mid-query.
private final class PortForwardHandleBox: @unchecked Sendable {
    private let lock = NSLock()
    private var handles: [String: UnsafeMutableRawPointer] = [:]

    func insert(id: String, handle: UnsafeMutableRawPointer) {
        lock.withLock { handles[id] = handle }
    }

    func pollAll(using bridge: SidecarClientBridge) -> [String: SidecarPortForwardStatusDTO] {
        lock.withLock {
            var out: [String: SidecarPortForwardStatusDTO] = [:]
            for (id, ptr) in handles {
                if let st = bridge.portForwardStatus(ptr) {
                    out[id] = st
                }
            }
            return out
        }
    }

    func stop(id: String, using bridge: SidecarClientBridge) {
        lock.withLock {
            if let ptr = handles.removeValue(forKey: id) {
                bridge.stopPortForward(ptr)
            }
        }
    }

    func stopAll(using bridge: SidecarClientBridge) {
        lock.withLock {
            let all = handles.values
            handles.removeAll()
            for ptr in all {
                bridge.stopPortForward(ptr)
            }
        }
    }
}

struct PortForwardPanelView: View {
    let device: DeviceItem
    let rustCore: RustCoreDynamicClient?
    let unifiedCore: KfrUnifiedCoreBridge?
    let sidecar: SidecarClientBridge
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
    @State private var handleBox = PortForwardHandleBox()
    @State private var sidecarSession: SidecarSessionContext?
    @State private var passcodeInput: String = ""
    @State private var needsPasscode: Bool = false
    @State private var newRuleId: String = ""
    @State private var newLocalBind: String = "127.0.0.1:8080"
    @State private var newRemoteHost: String = "127.0.0.1"
    @State private var newRemotePortText: String = "80"
    @State private var validationMessage: String?
    @State private var pollTask: Task<Void, Never>?

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            if needsPasscode {
                HStack(spacing: 8) {
                    Text("请输入 6 位验证码以认证端口映射通道：")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    SecureField("6 位验证码", text: $passcodeInput)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 120)
                    Button("认证") {
                        authenticateSession(passcode: passcodeInput)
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
            addRuleBar
            if let validationMessage {
                Text(validationMessage)
                    .font(CcType.footnote)
                    .foregroundStyle(CcPalette.warning)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
            }
            Divider()
            List {
                ForEach(rules) { rule in
                    HStack(spacing: 12) {
                        Circle()
                            .fill(rule.active ? CcPalette.success : CcPalette.textTertiary.opacity(0.4))
                            .frame(width: 8, height: 8)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(rule.id)
                                .font(.subheadline.weight(.semibold))
                            Text("\(rule.localBind) → \(rule.remoteHost):\(rule.remotePort)")
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                            if rule.active || rule.bytesTx > 0 || rule.bytesRx > 0 {
                                Text("TX \(rule.bytesTx) B · RX \(rule.bytesRx) B")
                                    .font(.caption2.monospacedDigit())
                                    .foregroundStyle(.tertiary)
                            }
                        }
                        Spacer()
                        Toggle("启用", isOn: Binding(
                            get: { rule.active },
                            set: { enabled in toggleRule(rule, enable: enabled) }
                        ))
                        .labelsHidden()
                        .toggleStyle(.switch)
                        .help("启用或停止 :52888 kfr-portfwd-v1 端口转发监听")
                        Button(role: .destructive) {
                            stopRuleHandle(id: rule.id)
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
        .onAppear {
            if device.observedAddress != nil {
                authenticateSession(passcode: nil)
            }
            startStatusPolling()
        }
        .onDisappear {
            pollTask?.cancel()
            pollTask = nil
            stopAllHandles()
        }
    }

    private var headerBar: some View {
        HStack(spacing: 12) {
            Image(systemName: KfrIcon.portForward.rawValue)
                .foregroundStyle(CcPalette.accentText)
            VStack(alignment: .leading, spacing: 2) {
                Text("TCP 端口映射 · \(device.displayName)")
                    .font(.headline)
                Text("复用单端口 :52888 kfr-portfwd-v1 可靠流 · 自动拦截管理端口 :47990")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Button("关闭") {
                stopAllHandles()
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

    private func authenticateSession(passcode: String?) {
        guard let endpoint = device.observedAddress, !endpoint.isEmpty, let unifiedCore else { return }
        let clientName = Host.current().localizedName ?? "KenFutRemote-Mac"
        Task {
            let res = await unifiedCore.directConnect(
                endpointAddr: endpoint,
                passcode: passcode,
                pairPermanently: false,
                clientDisplayName: clientName
            )
            await MainActor.run {
                if res.accepted, let sid = res.session_id, !res.spki_sha256_hex.isEmpty {
                    sidecarSession = SidecarSessionContext(
                        endpoint: res.endpoint.isEmpty ? endpoint : res.endpoint,
                        spkiSha256Hex: res.spki_sha256_hex,
                        sessionId: sid
                    )
                    needsPasscode = false
                    validationMessage = "已连接远端端口转发通道（\(res.endpoint)）"
                } else if res.needs_passcode {
                    needsPasscode = true
                    validationMessage = "需要 6 位验证码以认证远端端口转发通道。"
                } else {
                    validationMessage = "认证失败：\(res.error ?? res.reason ?? "未知错误")"
                }
            }
        }
    }

    private func toggleRule(_ rule: PortForwardRuleItem, enable: Bool) {
        if !enable {
            stopRuleHandle(id: rule.id)
            if let idx = rules.firstIndex(where: { $0.id == rule.id }) {
                rules[idx].active = false
            }
            return
        }
        guard let ctx = sidecarSession else {
            validationMessage = "请先完成远端设备认证，再启用端口转发规则。"
            return
        }
        let bridge = sidecar
        let box = handleBox
        Task.detached {
            let handle = bridge.startPortForward(
                ctx: ctx,
                ruleId: rule.id,
                localBind: rule.localBind,
                remoteHost: rule.remoteHost,
                remotePort: rule.remotePort
            )
            if let handle {
                box.insert(id: rule.id, handle: handle)
            }
            let started = handle != nil
            await MainActor.run {
                if started {
                    if let idx = rules.firstIndex(where: { $0.id == rule.id }) {
                        rules[idx].active = true
                    }
                    validationMessage = "端口转发已启动：\(rule.localBind) → \(rule.remoteHost):\(rule.remotePort)"
                } else {
                    validationMessage = "启动端口转发失败（请检查本地端口是否被占用或远端权限）。"
                }
            }
        }
    }

    private func stopRuleHandle(id: String) {
        let bridge = sidecar
        let box = handleBox
        Task.detached {
            box.stop(id: id, using: bridge)
        }
    }

    private func startStatusPolling() {
        pollTask?.cancel()
        let bridge = sidecar
        let box = handleBox
        pollTask = Task { @MainActor in
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { break }
                let stats: [String: SidecarPortForwardStatusDTO] = await Task.detached(priority: .utility) {
                    box.pollAll(using: bridge)
                }.value
                for (id, st) in stats {
                    if let idx = rules.firstIndex(where: { $0.id == id }) {
                        rules[idx].bytesTx = st.bytes_tx
                        rules[idx].bytesRx = st.bytes_rx
                        rules[idx].active = st.active
                    }
                }
            }
        }
    }

    private func stopAllHandles() {
        let bridge = sidecar
        let box = handleBox
        Task.detached {
            box.stopAll(using: bridge)
        }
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
        validationMessage = "规则已添加，拨动右侧开关即可通过 :52888 启动真实监听。"
        newRuleId = ""
    }
}
