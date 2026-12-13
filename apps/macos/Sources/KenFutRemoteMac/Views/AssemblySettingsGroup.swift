import SwiftUI

struct AssemblySettingsGroup: View {
    let store: AppStore
    @State private var engine: PreferredStreamEngine?
    @State private var status: AssemblyStatus?
    @State private var saving = false
    @State private var errorMessage: String?
    @State private var installProgress: AssemblyInstallProgress?
    @State private var installFailed = false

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
                    subtitle: status.apollo.available && !store.canEnableIncomingControl && !status.apollo.running
                        ? "请授予屏幕录制权限并重启应用。" : nil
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
                    } else {
                        statusLabel("未安装", ready: false)
                    }
                }
                if !status.easytier.available || !status.apollo.available || installFailed {
                    MacFormDivider()
                    MacSettingsRow(title: "组件初始化") {
                        Button(installProgress.map { "\($0.message) · \($0.progress)%" }
                               ?? (installFailed ? "重试" : "一键下载并初始化组件")) {
                            install()
                        }
                        .buttonStyle(KfrActionButtonStyle())
                        .disabled(saving)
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

    private func install() {
        guard !saving else { return }
        installProgress = AssemblyInstallProgress(stage: "prepare", progress: 0, message: "正在准备")
        save {
            defer { installProgress = nil }
            do {
                status = try await store.rdService.installAssemblyComponents { update in
                    if installProgress != nil { installProgress = update }
                }
                installFailed = false
            } catch {
                installFailed = true
                if let (_, latest) = try? await store.rdService.getAssemblySettings() { status = latest }
                throw error
            }
        }
    }

    private func save(_ operation: @escaping @MainActor () async throws -> Void) {
        guard !saving else { return }
        saving = true
        errorMessage = nil
        Task {
            defer { saving = false }
            do {
                try await operation()
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }
}
