// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import SwiftUI

struct SettingsView: View {
    @Bindable var store: AppStore

    var body: some View {
        Form {
            Section("视频串流参数") {
                Picker("编码格式", selection: $store.settings.codec) {
                    ForEach(VideoCodec.allCases) { codec in
                        Text(codec.displayName).tag(codec)
                    }
                }
                Picker("采集分辨率档位", selection: $store.settings.captureResolution) {
                    ForEach(CaptureResolutionPreset.allCases) { preset in
                        Text(preset.displayName).tag(preset)
                    }
                }
                Picker("目标帧率", selection: $store.settings.targetFps) {
                    ForEach(StreamSettings.supportedFrameRates, id: \.self) { fps in
                        Text("\(fps) FPS").tag(fps)
                    }
                }
                HStack {
                    Text("目标码率")
                    Slider(
                        value: Binding(
                            get: { Double(store.settings.bitrateKbps) / 1000.0 },
                            set: { store.settings.bitrateKbps = Int($0.rounded()) * 1000 }
                        ),
                        in: Double(StreamSettings.minBitrateMbps)...Double(StreamSettings.maxBitrateMbps),
                        step: 4
                    )
                    Text("\(Int(store.settings.bitrateMbps)) Mbps")
                        .monospacedDigit()
                        .frame(width: 76, alignment: .trailing)
                }
            }

            Section("信令与 QUIC 中转服务端 (kfr-server)") {
                TextField("服务端地址", text: $store.settings.serverUrl)
                    .textFieldStyle(.roundedBorder)
                TextField("用户 ID（用于拉取自有与好友共享设备）", text: $store.serverUserId)
                    .textFieldStyle(.roundedBorder)
                SecureField("Operator Admin Token（可选）", text: $store.serverAdminToken)
                    .textFieldStyle(.roundedBorder)

                HStack {
                    Button("保存设置") {
                        Task { await store.saveSettings(store.settings) }
                    }
                    .buttonStyle(.borderedProminent)

                    Button("同步服务端设备") {
                        Task { await store.syncFromServer() }
                    }
                    .disabled(store.isSyncing)

                    Spacer()

                    Text(store.serverSyncStatus)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .formStyle(.grouped)
        .padding(.horizontal, 12)
    }
}
