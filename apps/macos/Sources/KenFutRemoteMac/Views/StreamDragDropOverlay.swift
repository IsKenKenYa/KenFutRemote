import SwiftUI
import UniformTypeIdentifiers

struct StreamDragDropOverlay: ViewModifier {
    let sendRustDeskFiles: (@Sendable ([String]) async throws -> Void)?
    @State private var targeted = false
    @State private var message: String?
    @State private var uploadTask: Task<Void, Never>?

    func body(content: Content) -> some View {
        content
            .onDrop(of: [.fileURL], isTargeted: $targeted, perform: receive)
            .overlay {
                if targeted, uploadTask == nil, sendRustDeskFiles != nil {
                    RoundedRectangle(cornerRadius: CcRadius.panel)
                        .strokeBorder(CcPalette.accent.opacity(0.85), lineWidth: 1.5)
                        .padding(5)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
            .overlay(alignment: .bottomTrailing) {
                if uploadTask != nil || message != nil {
                    HStack(spacing: 8) {
                        if uploadTask != nil { ProgressView().controlSize(.small) }
                        Text(message ?? "正在提交文件传输请求…")
                        if uploadTask == nil {
                            Button("关闭") { message = nil }
                                .buttonStyle(.borderless)
                        }
                    }
                    .font(.footnote)
                    .padding(12)
                    .background(.regularMaterial, in: .rect(cornerRadius: CcRadius.row))
                    .padding(16)
                }
            }
            .onDisappear { uploadTask?.cancel() }
    }

    private func receive(_ providers: [NSItemProvider]) -> Bool {
        guard !providers.isEmpty, uploadTask == nil else { return false }
        guard let sendRustDeskFiles else {
            message = "请先连接远端设备并开启控制。"
            return false
        }
        message = nil
        uploadTask = Task {
            defer { uploadTask = nil }
            do {
                var paths: [String] = []
                for provider in providers { paths.append(try await fileURL(from: provider).path) }
                try Task.checkCancellation()
                try await sendRustDeskFiles(paths)
                if !Task.isCancelled { message = "已提交文件传输请求。" }
            } catch {
                if !Task.isCancelled { message = "无法提交文件传输，请检查文件权限和远端连接。" }
            }
        }
        return true
    }

    private func fileURL(from provider: NSItemProvider) async throws -> URL {
        try await withCheckedThrowingContinuation { continuation in
            _ = provider.loadDataRepresentation(for: .fileURL) { data, error in
                if let error {
                    continuation.resume(throwing: error)
                } else if let data, let url = URL(dataRepresentation: data, relativeTo: nil), url.isFileURL {
                    continuation.resume(returning: url)
                } else {
                    continuation.resume(throwing: CocoaError(.fileReadUnsupportedScheme))
                }
            }
        }
    }
}
