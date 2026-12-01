// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import SwiftUI

struct RemoteAssistView: View {
    @Bindable var store: AppStore
    @State private var targetAddress = "127.0.0.1:52888"
    @State private var passcode = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                VStack(alignment: .leading, spacing: 8) {
                    Text("局域网直连（LAN Direct IP）")
                        .font(.headline)
                    Text("无需公网服务器，直接通过 TLS 1.3 SPKI TOFU + 6 位口令连接局域网内的 Windows / macOS 被控端（默认端口 :52888）。")
                        .font(.caption)
                        .foregroundStyle(.secondary)

                    HStack(spacing: 10) {
                        TextField("主机地址（如 192.168.1.20:52888）", text: $targetAddress)
                            .textFieldStyle(.roundedBorder)
                        TextField("6 位口令", text: $passcode)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 110)
                        Button("直连") {
                            store.alertMessage = "LAN Direct IP (:52888) 引导将在 M2 接入，当前 M1 先通过 kfr-server 完成设备发现与中转。"
                        }
                        .buttonStyle(.borderedProminent)
                    }
                }
                .padding(20)
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
                )
            }
            .padding(28)
            .frame(maxWidth: 760)
            .frame(maxWidth: .infinity)
        }
    }
}
