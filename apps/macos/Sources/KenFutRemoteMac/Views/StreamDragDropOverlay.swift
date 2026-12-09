// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import SwiftUI
import UniformTypeIdentifiers

struct StreamDropDestination {
    let directory: String
    private let platform: DevicePlatform
    private let separator: String
    private static let windowsDeviceNames: Set<String> = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ]

    init(home: String, platform: DevicePlatform) throws {
        let isWindows = platform == .windows
        let separator = isWindows ? "\\" : "/"
        let hasDrive = home.first.map { $0.isASCII && $0.isLetter } == true && home.dropFirst().hasPrefix(":\\")
        let absolute = isWindows ? hasDrive || home.hasPrefix("\\\\") : home.hasPrefix("/")
        guard absolute, home.rangeOfCharacter(from: .controlCharacters) == nil else {
            throw StreamDropError.message("远端用户目录无效。请在文件传输面板中选择目标目录。")
        }
        self.platform = platform
        self.separator = separator
        directory = home + (home.hasSuffix(separator) ? "" : separator) + "Downloads"
    }

    func file(named name: String) throws -> String {
        let invalid = CharacterSet(charactersIn: platform == .windows ? #"/\:*?"<>|"# : "/")
            .union(.controlCharacters)
        guard !name.isEmpty, name != ".", name != "..",
              name.rangeOfCharacter(from: invalid) == nil,
              platform != .windows || (!name.hasSuffix(".") && !name.hasSuffix(" ")) else {
            throw StreamDropError.message("文件名无法用于远端 Downloads。请重命名后重试。")
        }
        if platform == .windows,
           let stem = name.split(separator: ".", omittingEmptySubsequences: false).first,
           Self.windowsDeviceNames.contains(stem.trimmingCharacters(in: .whitespaces).uppercased()) {
            throw StreamDropError.message("文件名由 Windows 保留。请重命名后重试。")
        }
        return directory + separator + name
    }
}

struct StreamDropProgress: Equatable {
    enum Phase: Equatable {
        case preparing
        case uploading(Int)
        case awaitingConfirmation(Int)
        case completed
        case submitted
        case failed(String)
    }

    let fileName: String
    private(set) var phase: Phase = .preparing
    private var totalBytes: UInt64 = 0

    init(fileName: String) { self.fileName = fileName }

    mutating func start(totalBytes: UInt64) {
        self.totalBytes = totalBytes
        phase = .uploading(0)
    }

    mutating func observe(bytes: UInt64) {
        guard case .uploading(let previous) = phase, totalBytes > 0 else { return }
        let fraction = Double(min(bytes, totalBytes)) / Double(totalBytes)
        phase = .uploading(max(previous, min(99, Int(fraction * 100))))
    }

    mutating func awaitConfirmation() {
        guard case .uploading(let percent) = phase else { return }
        phase = .awaitingConfirmation(percent)
    }

    mutating func complete() { phase = .completed }
    mutating func markSubmitted() { phase = .submitted }
    mutating func fail(_ message: String) { phase = .failed(message) }
}

struct StreamDragDropOverlay: ViewModifier {
    let enabled: Bool
    let rustCore: RustCoreDynamicClient?
    let context: SidecarSessionContext?
    let platform: DevicePlatform
    let allowsTransfer: Bool
    var sendRustDeskFiles: (@Sendable ([String]) throws -> Void)?
    var rustDeskProgress: Int?

    @State private var isTargeted = false
    @State private var progress: StreamDropProgress?
    @State private var uploadTask: Task<Void, Never>?

    @ViewBuilder
    func body(content: Content) -> some View {
        if enabled {
            dropTarget(content)
        } else {
            content
        }
    }

    private func dropTarget(_ content: Content) -> some View {
        content
            .onDrop(of: [.fileURL], isTargeted: $isTargeted, perform: receive)
            .overlay {
                if isTargeted, uploadTask == nil, sendRustDeskFiles != nil || (allowsTransfer && context != nil) {
                    RoundedRectangle(cornerRadius: CcRadius.panel)
                        .strokeBorder(CcPalette.accent.opacity(0.85), lineWidth: 1.5)
                        .padding(5)
                        .ignoresSafeArea()
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
            .overlay(alignment: .bottomTrailing) {
                if let progress {
                    StreamDropCapsule(progress: progress) {
                        self.progress = nil
                    }
                    .padding(16)
                }
            }
            .task(id: progress?.phase == .completed) {
                guard progress?.phase == .completed else { return }
                try? await Task.sleep(for: .seconds(2))
                if !Task.isCancelled { progress = nil }
            }
            .onDisappear { uploadTask?.cancel() }
            .onChange(of: rustDeskProgress) { _, percent in
                guard let percent, let phase = progress?.phase, sendRustDeskFiles != nil else { return }
                switch phase {
                case .submitted: progress?.start(totalBytes: 100)
                case .uploading: break
                default: return
                }
                if percent == 100 {
                    progress?.complete()
                } else {
                    progress?.observe(bytes: UInt64(percent))
                }
            }
    }

    private func receive(_ providers: [NSItemProvider]) -> Bool {
        guard !providers.isEmpty, uploadTask == nil else { return false }
        progress = StreamDropProgress(fileName: "文件上传")
        let sender = sendRustDeskFiles
        guard sender != nil || (allowsTransfer && context != nil) else {
            progress?.fail("请等待远端连接就绪并允许文件传输。")
            return false
        }

        let rustCore = rustCore
        let platform = platform
        uploadTask = Task {
            defer { uploadTask = nil }
            do {
                var urls: [URL] = []
                for provider in providers { urls.append(try await fileURL(from: provider)) }
                try Task.checkCancellation()
                if let sender {
                    let paths = urls.map(\.path)
                    try await Task.detached(priority: .utility) { try sender(paths) }.value
                    progress?.markSubmitted()
                    return
                }
                guard let context else { return }
                let transfer = Task.detached(priority: .utility) { [urls] in
                    let bridge = SidecarClientBridge(rustCore: rustCore)
                    let home = try bridge.remoteHome(ctx: context, platform: platform)
                    let destination = try StreamDropDestination(home: home, platform: platform)
                    let homeEntries = try bridge.listDirectory(ctx: context, path: home).get()
                    let hasDownloads = homeEntries.contains {
                        platform == .windows ? $0.name.caseInsensitiveCompare("Downloads") == .orderedSame : $0.name == "Downloads"
                    }
                    let existing = hasDownloads
                        ? try bridge.listDirectory(ctx: context, path: destination.directory, includeHidden: true).get()
                        : []
                    let files = try destination.plan(urls: urls, existing: existing)
                    for file in files {
                        try Task.checkCancellation()
                        try await upload(file, to: destination.directory, context: context, using: bridge)
                    }
                }
                try await withTaskCancellationHandler {
                    try await transfer.value
                } onCancel: {
                    transfer.cancel()
                }
            } catch {
                if !Task.isCancelled { progress?.fail(error.localizedDescription) }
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
                    continuation.resume(throwing: StreamDropError.message("请从 Finder 拖入本地文件。"))
                }
            }
        }
    }

    private nonisolated func upload(
        _ file: DroppedStreamFile,
        to directory: String,
        context: SidecarSessionContext,
        using bridge: SidecarClientBridge
    ) async throws {
        let hasAccess = file.url.startAccessingSecurityScopedResource()
        defer { if hasAccess { file.url.stopAccessingSecurityScopedResource() } }
        await MainActor.run { progress = StreamDropProgress(fileName: file.url.lastPathComponent) }
        let values = try file.url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
        guard values.isRegularFile == true, let size = values.fileSize, size >= 0 else {
            throw StreamDropError.message("请拖入普通文件。文件夹可在 Finder 中压缩后发送。")
        }
        await MainActor.run { progress?.start(totalBytes: UInt64(size)) }
        let observation = Task.detached(priority: .utility) {
            while !Task.isCancelled {
                try await Task.sleep(for: .seconds(1))
                let listing = bridge.listDirectory(ctx: context, path: directory, includeHidden: true)
                await MainActor.run {
                    guard !Task.isCancelled else { return }
                    switch listing {
                    case .success(let files):
                        if let entry = files.first(where: { $0.name == file.url.lastPathComponent }) {
                            progress?.observe(bytes: entry.size_bytes)
                        }
                    case .failure:
                        progress?.awaitConfirmation()
                    }
                }
                if case .failure = listing { return }
            }
        }
        defer { observation.cancel() }
        try Task.checkCancellation()
        let sent = try bridge.uploadFile(ctx: context, localPath: file.url.path, remotePath: file.remotePath).get()
        guard sent == UInt64(size) else {
            throw StreamDropError.message("上传期间文件大小发生变化，请检查远端文件后重试。")
        }
        try Task.checkCancellation()
        await MainActor.run { progress?.complete() }
    }
}

private struct DroppedStreamFile: Sendable {
    let url: URL
    let remotePath: String
}

private extension StreamDropDestination {
    func plan(urls: [URL], existing: [SidecarFsEntryDTO]) throws -> [DroppedStreamFile] {
        // 常见的远端卷按不区分大小写比较文件名。
        var names = Set(existing.map { $0.name.lowercased() })
        return try urls.map { url in
            let name = url.lastPathComponent
            let path = try file(named: name)
            guard names.insert(name.lowercased()).inserted else {
                throw StreamDropError.message("Downloads 或本批文件中已有同名文件「\(name)」。请重命名后重试。")
            }
            return DroppedStreamFile(url: url, remotePath: path)
        }
    }
}

private struct StreamDropCapsule: View {
    let progress: StreamDropProgress
    let dismiss: () -> Void

    var body: some View {
        HStack(spacing: 9) {
            Image(systemName: symbol)
                .foregroundStyle(tint)
            VStack(alignment: .leading, spacing: 3) {
                Text(progress.fileName).font(.caption.weight(.semibold)).lineLimit(1)
                if case .failed(let error) = progress.phase {
                    Text(error).font(.caption2).fixedSize(horizontal: false, vertical: true)
                }
            }
            switch progress.phase {
            case .preparing:
                ProgressView().controlSize(.small).accessibilityLabel("正在准备上传")
            case .uploading(let percent):
                Text("\(percent)%").monospacedDigit().frame(minWidth: 32, alignment: .trailing)
            case .awaitingConfirmation(let percent):
                Text("\(percent)% · 等待确认").monospacedDigit()
            case .completed:
                Text("100%").monospacedDigit().accessibilityLabel("上传完成")
            case .submitted:
                Text("已提交文件传输请求").font(.caption)
            case .failed:
                Button(action: dismiss) { Image(systemName: "xmark.circle.fill") }
                    .buttonStyle(.plain)
                    .accessibilityLabel("关闭上传错误")
            }
        }
        .font(.caption)
        .foregroundStyle(.white)
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .frame(maxWidth: 380, alignment: .trailing)
        .fixedSize(horizontal: true, vertical: false)
        .modifier(CcGlassSurface(shape: RoundedRectangle(cornerRadius: CcRadius.row),
                                 material: .ultraThinMaterial, tint: CcPalette.overlayBg, dark: true))
    }

    private var symbol: String {
        switch progress.phase {
        case .completed: "checkmark.circle.fill"
        case .failed: "exclamationmark.triangle.fill"
        default: "arrow.up.circle"
        }
    }

    private var tint: Color {
        switch progress.phase {
        case .completed: CcPalette.overlayLiveDot
        case .failed: CcPalette.warning
        default: CcPalette.accentText
        }
    }
}
