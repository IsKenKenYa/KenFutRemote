import SwiftUI
import UniformTypeIdentifiers

struct StreamDragDropOverlay: ViewModifier {
    let service: KfrRdService
    let handle: UInt64?
    let canUpload: Bool
    var onActiveUploadChanged: ((Bool) -> Void)? = nil
    @State private var targeted = false
    @State private var message: String?
    @State private var errorMessage: String?
    @State private var uploadTask: Task<Void, Never>?
    @State private var actionTask: Task<Void, Never>?
    @State private var dismissTask: Task<Void, Never>?
    @State private var activeJobs: Set<Int32> = []
    @State private var progress: [Int32: KfrRdFileJob] = [:]
    @State private var overrides: [KfrRdFileOverride] = []

    private struct DirectoryRequest: Encodable, Sendable {
        let path = ""
        let is_remote = true
    }

    private struct UploadRequest: Encodable, Sendable {
        let path: String
        let to: String
    }

    private struct JobRequest: Encodable, Sendable {
        let job_id: Int32
    }

    private struct OverrideRequest: Encodable, Sendable {
        let job_id: Int32
        let file_num: Int32
        let need_override: Bool
        let is_upload: Bool
    }

    func body(content: Content) -> some View {
        content
            .onDrop(of: [.fileURL], isTargeted: $targeted, perform: receive)
            .overlay {
                if targeted, uploadTask == nil, handle != nil, canUpload {
                    RoundedRectangle(cornerRadius: CcRadius.panel)
                        .strokeBorder(CcPalette.accent.opacity(0.85), lineWidth: 1.5)
                        .padding(5)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
            .overlay(alignment: .bottomTrailing) {
                if uploadTask != nil || message != nil || errorMessage != nil {
                    transferStatus
                    .font(.footnote)
                    .padding(12)
                    .background(.regularMaterial, in: .rect(cornerRadius: CcRadius.row))
                    .padding(16)
                }
            }
            .onChange(of: handle) {
                let interrupted = uploadTask != nil
                reset()
                if interrupted { errorMessage = "文件传输已中断，请重新连接后重试。" }
            }
            .onDisappear { reset() }
    }

    private var transferStatus: some View {
        let finished = progress.values.reduce(0.0) { $0 + Double($1.finishedSize) }
        let total = progress.values.reduce(0.0) { $0 + Double($1.totalSize) }
        let speed = progress.values.reduce(0.0) { $0 + ($1.done ? 0 : $1.speed) }
        let pending = activeJobs.contains { (progress[$0]?.totalSize ?? 0) == 0 }
        return VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(message ?? (uploadTask == nil ? "文件传输" : "正在上传文件…"))
                if let handle, !activeJobs.isEmpty {
                    Button("取消") { cancel(handle) }
                        .disabled(actionTask != nil)
                } else if uploadTask == nil {
                    Button("关闭") { reset() }.buttonStyle(.borderless)
                }
            }
            if total > 0, !pending {
                ProgressView(value: min(finished, total), total: total)
            } else if uploadTask != nil {
                ProgressView().controlSize(.small)
            }
            if total > 0 || finished > 0 {
                let sent = FileTransferFormatting.size(finished)
                let size = FileTransferFormatting.size(total)
                Text(total > 0 ? "\(sent) / \(size) · \(FileTransferFormatting.speed(speed))"
                     : "\(sent) · \(FileTransferFormatting.speed(speed))")
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            }
            if let errorMessage {
                Text(errorMessage).foregroundStyle(CcPalette.danger)
            }
            if let request = overrides.first, let handle {
                Text("目标已存在：\(request.path)").lineLimit(2)
                HStack {
                    Button("跳过") { confirm(request, handle: handle, overwrite: false) }
                    Button("覆盖", role: .destructive) { confirm(request, handle: handle, overwrite: true) }
                }
                .disabled(actionTask != nil)
            }
        }
        .frame(width: 260, alignment: .leading)
    }

    private func receive(_ providers: [NSItemProvider]) -> Bool {
        guard !providers.isEmpty, uploadTask == nil else { return false }
        reset()
        guard let handle, canUpload else {
            errorMessage = "请先连接远端设备并开启控制。"
            return false
        }
        guard providers.count <= 64 else {
            errorMessage = "每次最多上传 64 个项目。"
            return false
        }
        uploadTask = Task { await upload(providers, handle: handle) }
        onActiveUploadChanged?(true)
        return true
    }

    private func upload(_ providers: [NSItemProvider], handle: UInt64) async {
        do {
            var urls: [URL] = []
            for provider in providers {
                urls.append(try await fileURL(from: provider))
                try Task.checkCancellation()
            }
            let events = try await service.perform { bridge in
                let events = bridge.eventStream { $0.sessionHandle == handle }
                _ = try bridge.fileCall(handle, operation: .readDirectory, parameters: DirectoryRequest())
                return events
            }
            var awaitingDirectory = true
            for await event in events {
                try Task.checkCancellation()
                if event.type == .sessionState,
                   ["closed", "disconnected", "failed", "error", "reconnecting"].contains(event.state ?? "") {
                    break
                }
                switch event.payload {
                case .directory(let directory) where awaitingDirectory && directory.isLocal == false:
                    awaitingDirectory = false
                    guard !directory.path.isEmpty else {
                        throw KfrRdBridgeError.invalidResponse("读取远端上传目录")
                    }
                    for url in urls {
                        try Task.checkCancellation()
                        let name = url.lastPathComponent
                        let request = UploadRequest(path: url.path,
                            to: FileTransferSplitView.join(directory.path, name, isRemote: true))
                        do {
                            guard !name.isEmpty, name != ".", name != "..", !name.contains("\\"),
                                  !name.contains(":") else { throw KfrRdBridgeError.invalidText }
                            let reply = try await call(handle, .upload, request)
                            try Task.checkCancellation()
                            guard reply.ok, let id = reply.jobId else {
                                throw KfrRdBridgeError.invalidResponse("提交文件上传")
                            }
                            activeJobs.insert(id)
                        } catch is CancellationError {
                            throw CancellationError()
                        } catch {
                            errorMessage = "部分文件未能提交，请检查文件名称、权限和连接。"
                        }
                    }
                    if activeJobs.isEmpty { finish(); return }
                case .fileJob(let job) where awaitingDirectory && job.id == 0 && job.error?.isEmpty == false:
                    throw KfrRdBridgeError.invalidResponse("读取远端上传目录")
                case .fileJob(let job) where activeJobs.contains(job.id):
                    progress[job.id] = job
                    if job.done {
                        activeJobs.remove(job.id)
                        overrides.removeAll { $0.jobId == job.id }
                        if job.error?.isEmpty == false {
                            errorMessage = "部分文件上传失败，请检查文件权限和连接。"
                        }
                        if activeJobs.isEmpty { finish(); return }
                    }
                case .fileOverride(let request) where activeJobs.contains(request.jobId):
                    if !overrides.contains(where: { $0.id == request.id }) { overrides.append(request) }
                default:
                    break
                }
            }
            try Task.checkCancellation()
            errorMessage = "文件传输已中断，请重新连接后重试。"
            finish()
        } catch is CancellationError {
            // 清理由取消操作或视图退出负责。
        } catch {
            guard !Task.isCancelled else { return }
            errorMessage = "无法上传文件，请检查远端目录、文件权限和连接。"
            finish()
        }
    }

    private func call<T: Encodable & Sendable>(_ handle: UInt64, _ op: KfrRdFileOperation, _ request: T) async throws
        -> KfrRdFileReply {
        try await service.perform { try $0.fileCall(handle, operation: op, parameters: request) }
    }

    private func cancel(_ handle: UInt64) {
        let ids = activeJobs.sorted()
        actionTask = Task {
            defer { if !Task.isCancelled { actionTask = nil } }
            for id in ids where activeJobs.contains(id) {
                do {
                    _ = try await call(handle, .cancel, JobRequest(job_id: id))
                    try Task.checkCancellation()
                    activeJobs.remove(id)
                    progress.removeValue(forKey: id)
                    overrides.removeAll { $0.jobId == id }
                } catch is CancellationError {
                    return
                } catch {
                    errorMessage = "无法取消部分文件，请重试。"
                }
            }
            if activeJobs.isEmpty {
                uploadTask?.cancel()
                finish(message: "文件传输已取消")
            }
        }
    }

    private func confirm(_ request: KfrRdFileOverride, handle: UInt64, overwrite: Bool) {
        actionTask = Task {
            defer { if !Task.isCancelled { actionTask = nil } }
            do {
                _ = try await call(handle, .confirmOverride, OverrideRequest(job_id: request.jobId,
                    file_num: request.fileNum, need_override: overwrite, is_upload: true))
                try Task.checkCancellation()
                overrides.removeAll { $0.id == request.id }
            } catch {
                if !Task.isCancelled { errorMessage = "无法提交覆盖选择，请重试。" }
            }
        }
    }

    private func finish(message: String = "文件传输完成") {
        uploadTask = nil
        onActiveUploadChanged?(false)
        actionTask?.cancel()
        actionTask = nil
        activeJobs.removeAll()
        overrides.removeAll()
        guard errorMessage == nil else { return }
        self.message = message
        dismissTask = Task {
            try? await Task.sleep(for: .seconds(3))
            if !Task.isCancelled { reset() }
        }
    }

    private func reset() {
        uploadTask?.cancel()
        uploadTask = nil
        onActiveUploadChanged?(false)
        actionTask?.cancel()
        actionTask = nil
        dismissTask?.cancel()
        dismissTask = nil
        activeJobs.removeAll()
        progress.removeAll()
        overrides.removeAll()
        message = nil
        errorMessage = nil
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
