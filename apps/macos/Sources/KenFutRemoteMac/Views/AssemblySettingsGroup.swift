import SwiftUI

struct AssemblySettingsGroup: View {
    let store: AppStore
    @State private var engine: PreferredStreamEngine?
    @State private var status: AssemblyStatus?
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        MacSettingsGroup(title: "超级拼装引擎") {
            if let engine, let status {
                MacSettingsRow(title: "优先引擎") {
                    Picker("优先引擎", selection: Binding(
                        get: { engine }, set: { choice in
                            guard choice != engine else { return }
                            save { self.engine = try await store.rdService.setPreferredEngine(choice) }
                        }
                    )) {
                        ForEach(PreferredStreamEngine.allCases, id: \.self) { choice in
                            Text(choice.title).tag(choice)
                        }
                    }
                    .labelsHidden()
                    .frame(width: 160)
                    .disabled(saving)
                }
                MacFormDivider()
                MacSettingsRow(title: "Moonlight 内核") {
                    statusLabel(status.moonlightAvailable ? "已就绪" : "不可用", ready: status.moonlightAvailable)
                }
                MacFormDivider()
                MacSettingsRow(title: "EasyTier P2P") {
                    statusLabel(
                        status.easytier.running ? "已运行" : (status.easytier.available ? "未运行" : "未安装"),
                        ready: status.easytier.running
                    )
                }
                MacFormDivider()
                MacSettingsRow(
                    title: "Apollo/Sunshine 宿主",
                    subtitle: status.apollo.available
                        ? (!store.canEnableIncomingControl && !status.apollo.running ? "请授予屏幕录制权限并重启应用。" : nil)
                        : "请安装 Sunshine 并重启应用。可用 scripts/setup-super-assembly.sh --check 确认。"
                ) {
                    if status.apollo.available {
                        Toggle("Apollo/Sunshine 宿主", isOn: Binding(
                            get: { status.apollo.running }, set: { enabled in
                                guard enabled != status.apollo.running else { return }
                                save {
                                    try store.requireIncomingControlPermission(enabling: enabled)
                                    self.status?.apollo = try await store.rdService.setApolloHostEnabled(enabled)
                                }
                            }
                        ))
                        .labelsHidden()
                        .toggleStyle(.switch)
                        .disabled(saving || (!store.canEnableIncomingControl && !status.apollo.running))
                    }
                }
            } else if errorMessage == nil {
                MacSettingsRow(title: "正在读取引擎状态") {
                    ProgressView().controlSize(.small)
                }
            }
            if let errorMessage {
                if status != nil { MacFormDivider() }
                MacSettingsRow(title: errorMessage) {
                    if status == nil {
                        Button("重试") { save { try await load() } }
                            .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                            .disabled(saving)
                    }
                }
            }
        }
        .task {
            do { try await load() }
            catch { if !Task.isCancelled { errorMessage = error.localizedDescription } }
        }
    }

    private func statusLabel(_ title: String, ready: Bool) -> some View {
        Label(title, systemImage: ready ? KfrIcon.checkCircle.rawValue : KfrIcon.info.rawValue)
            .font(CcType.footnote)
            .foregroundStyle(ready ? CcPalette.successText : CcPalette.textSecondary)
    }

    private func load() async throws {
        let (preferred, assembly) = try await store.rdService.getAssemblySettings()
        try Task.checkCancellation()
        engine = preferred
        status = assembly
    }

    private func save(_ operation: @escaping @MainActor () async throws -> Void) {
        guard !saving else { return }
        saving = true
        Task {
            defer { saving = false }
            do {
                try await operation()
                errorMessage = nil
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }
}
