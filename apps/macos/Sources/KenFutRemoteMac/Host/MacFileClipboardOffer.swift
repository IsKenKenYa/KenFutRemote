// SPDX-License-Identifier: AGPL-3.0-only
// Ported from CrossDesk `apps/desktop/src/platform/macos/clipboard_file_offer.mm` (commit cc2ca42)
// Copyright (c) CrossDesk Contributors (GPL-3.0-only; combined under GPLv3 §13 / AGPLv3 §13)
//
// macOS Finder native file clipboard offer:
// 1. Writes a private hidden marker file URL to `NSPasteboard.general`.
// 2. Watches filesystem creation events via `FSEventStream` (with `kFSEventStreamCreateFlagNoDefer`).
// 3. When the user pastes in Finder (`Cmd+V`), detects the pasted marker by `(st_dev, st_ino)` + token,
//    unlinks the marker, materializes remote files on demand via Sidecar, and atomically places them
//    into the paste target directory via `renameatx_np(..., RENAME_EXCL)` with safe numeric deduplication.

import AppKit
import CoreServices
import Darwin
import Foundation

public struct MacClipboardFileEntry: Sendable, Equatable {
    public let name: String
    public let size: UInt64

    public init(name: String, size: UInt64) {
        self.name = name
        self.size = size
    }
}

public final class MacClipboardFilePromise: @unchecked Sendable {
    public let id: String
    public let entries: [MacClipboardFileEntry]
    private let materializeHandler: @Sendable () async throws -> [URL]

    public init(
        id: String = UUID().uuidString,
        entries: [MacClipboardFileEntry],
        materialize: @escaping @Sendable () async throws -> [URL]
    ) {
        self.id = id
        self.entries = entries
        self.materializeHandler = materialize
    }

    public func materialize() async throws -> [URL] {
        try await materializeHandler()
    }
}

public final class MacFileClipboardOfferController: @unchecked Sendable {
    private final class OfferState: @unchecked Sendable {
        let promise: MacClipboardFilePromise
        let token: String
        let markerName: String
        let stagingDir: URL
        let sourceDevice: dev_t
        let sourceInode: ino_t
        let onLog: (@Sendable (String) -> Void)?
        private let lock = NSLock()
        private var consumed = false

        init(
            promise: MacClipboardFilePromise,
            token: String,
            markerName: String,
            stagingDir: URL,
            sourceDevice: dev_t,
            sourceInode: ino_t,
            onLog: (@Sendable (String) -> Void)?
        ) {
            self.promise = promise
            self.token = token
            self.markerName = markerName
            self.stagingDir = stagingDir
            self.sourceDevice = sourceDevice
            self.sourceInode = sourceInode
            self.onLog = onLog
        }

        func claimPasteOnce() -> Bool {
            lock.lock()
            defer { lock.unlock() }
            if consumed { return false }
            consumed = true
            return true
        }
    }

    private let lock = NSLock()
    private var activeState: OfferState?
    private var eventStream: FSEventStreamRef?
    private var pasteboardChangeCount: Int = 0
    private var retainedContextPtr: UnsafeMutableRawPointer?
    private let onLog: (@Sendable (String) -> Void)?

    public init(onLog: (@Sendable (String) -> Void)? = nil) {
        self.onLog = onLog
    }

    deinit {
        clear()
    }

    /// 净化远端传入的文件名，防止路径穿越、空文件名或系统非法字符。
    public static func sanitizeFilename(_ raw: String) -> String {
        let base = URL(fileURLWithPath: raw).lastPathComponent
        var cleaned = ""
        cleaned.reserveCapacity(base.count)
        for scalar in base.unicodeScalars {
            if scalar.value < 0x20 || scalar == "/" || scalar == ":" || scalar == "\\" {
                cleaned.append("_")
            } else {
                cleaned.unicodeScalars.append(scalar)
            }
        }
        cleaned = cleaned.trimmingCharacters(in: CharacterSet(charactersIn: ". "))
        return cleaned.isEmpty ? "received_file" : cleaned
    }

    /// 原子性地将已下载文件迁入目标粘贴目录；若目标已存在同名文件，则按 `name (2).ext` 递增，
    /// 绝不覆盖用户目录中的现有文件（对应 CrossDesk `renameatx_np(..., RENAME_EXCL)`）。
    public static func placeFileAtomically(
        from sourceURL: URL,
        toDirectory targetDir: URL,
        preferredName: String
    ) throws -> URL {
        let safeName = sanitizeFilename(preferredName)
        let ext = (safeName as NSString).pathExtension
        let stem = ext.isEmpty ? safeName : (safeName as NSString).deletingPathExtension

        let maxAttempts = 256
        for attempt in 1...maxAttempts {
            let candidateName: String
            if attempt == 1 {
                candidateName = safeName
            } else if ext.isEmpty {
                candidateName = "\(stem) (\(attempt))"
            } else {
                candidateName = "\(stem) (\(attempt)).\(ext)"
            }
            let destURL = targetDir.appendingPathComponent(candidateName)
            let rc = renameatx_np(
                AT_FDCWD,
                sourceURL.path,
                AT_FDCWD,
                destURL.path,
                UInt32(RENAME_EXCL)
            )
            if rc == 0 {
                return destURL
            }
            let err = errno
            if err == EEXIST {
                continue
            }
            if err == EXDEV {
                // 跨卷时先复制到目标目录隐藏临时文件，再用 RENAME_EXCL 原子切入。
                let tmpDest = targetDir.appendingPathComponent(".kfr-part-\(UUID().uuidString)")
                try FileManager.default.copyItem(at: sourceURL, to: tmpDest)
                let moveRc = renameatx_np(AT_FDCWD, tmpDest.path, AT_FDCWD, destURL.path, UInt32(RENAME_EXCL))
                if moveRc == 0 {
                    try? FileManager.default.removeItem(at: sourceURL)
                    return destURL
                }
                let moveErr = errno
                try? FileManager.default.removeItem(at: tmpDest)
                if moveErr == EEXIST {
                    continue
                }
                throw POSIXError(POSIXErrorCode(rawValue: moveErr) ?? .EIO)
            }
            throw POSIXError(POSIXErrorCode(rawValue: err) ?? .EIO)
        }
        throw POSIXError(.EEXIST)
    }

    /// 检查某个新建文件是否为 Finder 粘贴出来的 marker，若是则删除 marker 并触发按需拉取与落盘。
    public static func matchPastedMarker(
        candidatePath: String,
        markerName: String,
        token: String,
        sourceDevice: dev_t,
        sourceInode: ino_t
    ) -> URL? {
        let url = URL(fileURLWithPath: candidatePath)
        guard url.lastPathComponent.contains(markerName) else { return nil }
        var st = stat()
        guard stat(candidatePath, &st) == 0 else { return nil }
        if st.st_dev == sourceDevice && st.st_ino == sourceInode {
            return nil
        }
        guard let data = try? Data(contentsOf: url),
              let content = String(data: data, encoding: .utf8),
              content == token
        else {
            return nil
        }
        return url
    }

    /// 默认仅监听用户高频粘贴目录（Desktop / Downloads / Documents 与临时目录），避免全盘 `/` 监听开销。
    public static func defaultWatchPaths() -> [String] {
        let fm = FileManager.default
        let home = fm.homeDirectoryForCurrentUser
        let candidates = [
            home.appendingPathComponent("Desktop").path,
            home.appendingPathComponent("Downloads").path,
            home.appendingPathComponent("Documents").path,
            fm.temporaryDirectory.path,
        ]
        var seen = Set<String>()
        var existing: [String] = []
        for path in candidates where seen.insert(path).inserted {
            var isDir: ObjCBool = false
            if fm.fileExists(atPath: path, isDirectory: &isDir), isDir.boolValue {
                existing.append(path)
            }
        }
        return existing.isEmpty ? [home.path] : existing
    }

    /// 向 macOS 剪贴板发布远端文件 offer，并启动 FSEventStream 监听 Finder 粘贴动作。
    @MainActor
    @discardableResult
    public func offer(_ promise: MacClipboardFilePromise, watchPaths: [String]? = nil) -> Bool {
        clear()
        guard !promise.entries.isEmpty else { return false }
        let resolvedWatchPaths = watchPaths ?? Self.defaultWatchPaths()

        let token = UUID().uuidString
        let markerName = ".kfr-paste-\(token)"
        let stagingDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kfr-paste-\(token)", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: stagingDir, withIntermediateDirectories: true)
            let markerURL = stagingDir.appendingPathComponent(markerName)
            try Data(token.utf8).write(to: markerURL, options: .atomic)
            var st = stat()
            guard stat(markerURL.path, &st) == 0 else {
                try? FileManager.default.removeItem(at: stagingDir)
                return false
            }

            let state = OfferState(
                promise: promise,
                token: token,
                markerName: markerName,
                stagingDir: stagingDir,
                sourceDevice: st.st_dev,
                sourceInode: st.st_ino,
                onLog: onLog
            )
            let unmanaged = Unmanaged.passRetained(state)
            var context = FSEventStreamContext(
                version: 0,
                info: unmanaged.toOpaque(),
                retain: nil,
                release: nil,
                copyDescription: nil
            )
            let cfPaths = resolvedWatchPaths as CFArray
            let flags = FSEventStreamCreateFlags(
                kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagNoDefer
            )
            guard let stream = FSEventStreamCreate(
                kCFAllocatorDefault,
                Self.fsEventsCallback,
                &context,
                cfPaths,
                FSEventStreamEventId(kFSEventStreamEventIdSinceNow),
                0.05,
                flags
            ) else {
                unmanaged.release()
                try? FileManager.default.removeItem(at: stagingDir)
                return false
            }

            FSEventStreamSetDispatchQueue(stream, DispatchQueue.main)
            guard FSEventStreamStart(stream) else {
                FSEventStreamInvalidate(stream)
                FSEventStreamRelease(stream)
                unmanaged.release()
                try? FileManager.default.removeItem(at: stagingDir)
                return false
            }

            let pb = NSPasteboard.general
            pb.clearContents()
            guard pb.writeObjects([markerURL as NSURL]) else {
                FSEventStreamStop(stream)
                FSEventStreamInvalidate(stream)
                FSEventStreamRelease(stream)
                unmanaged.release()
                try? FileManager.default.removeItem(at: stagingDir)
                return false
            }

            lock.lock()
            activeState = state
            eventStream = stream
            retainedContextPtr = unmanaged.toOpaque()
            pasteboardChangeCount = pb.changeCount
            lock.unlock()
            return true
        } catch {
            try? FileManager.default.removeItem(at: stagingDir)
            onLog?("发布 macOS 文件剪贴板 offer 失败：\(error.localizedDescription)")
            return false
        }
    }

    @MainActor
    public func ownsCurrentOffer(_ promiseId: String) -> Bool {
        lock.lock()
        let matches = activeState?.promise.id == promiseId && NSPasteboard.general.changeCount == pasteboardChangeCount
        lock.unlock()
        return matches
    }

    public func clear() {
        lock.lock()
        let stream = eventStream
        let ptr = retainedContextPtr
        let state = activeState
        let change = pasteboardChangeCount
        eventStream = nil
        retainedContextPtr = nil
        activeState = nil
        pasteboardChangeCount = 0
        lock.unlock()

        if let stream {
            FSEventStreamStop(stream)
            FSEventStreamInvalidate(stream)
            FSEventStreamRelease(stream)
        }
        if let ptr {
            Unmanaged<OfferState>.fromOpaque(ptr).release()
        }
        if let state {
            try? FileManager.default.removeItem(at: state.stagingDir)
            Task { @MainActor in
                if NSPasteboard.general.changeCount == change {
                    NSPasteboard.general.clearContents()
                }
            }
        }
    }

    private static let fsEventsCallback: FSEventStreamCallback = { _, info, numEvents, eventPaths, eventFlags, _ in
        guard let info else { return }
        let state = Unmanaged<OfferState>.fromOpaque(info).takeUnretainedValue()
        let rawPaths = eventPaths.assumingMemoryBound(to: UnsafePointer<CChar>.self)
        for idx in 0..<numEvents {
            guard (eventFlags[idx] & FSEventStreamEventFlags(kFSEventStreamEventFlagItemIsFile)) != 0 else {
                continue
            }
            let path = String(cString: rawPaths[idx])
            guard let pastedMarkerURL = matchPastedMarker(
                candidatePath: path,
                markerName: state.markerName,
                token: state.token,
                sourceDevice: state.sourceDevice,
                sourceInode: state.sourceInode
            ) else {
                continue
            }
            guard state.claimPasteOnce() else { return }
            let targetDir = pastedMarkerURL.deletingLastPathComponent()
            _ = Darwin.unlink(pastedMarkerURL.path)

            Task.detached(priority: .userInitiated) {
                do {
                    let downloaded = try await state.promise.materialize()
                    for (i, src) in downloaded.enumerated() {
                        let preferred = i < state.promise.entries.count
                            ? state.promise.entries[i].name
                            : src.lastPathComponent
                        _ = try MacFileClipboardOfferController.placeFileAtomically(
                            from: src,
                            toDirectory: targetDir,
                            preferredName: preferred
                        )
                    }
                    state.onLog?("Finder 文件剪贴板粘贴完成，共放置 \(downloaded.count) 个文件至 \(targetDir.path)")
                } catch {
                    state.onLog?("Finder 文件剪贴板按需拉取失败：\(error.localizedDescription)")
                }
            }
            return
        }
    }
}
