// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 原生 macOS 虚拟显示器控制器，基于 CoreGraphics 私有 CGVirtualDisplay 接口（适配自 Apache-2.0 ClawTank 与 MIT DeskPad）。

import CGVirtualDisplayShim
import CoreGraphics
import Foundation
import Observation
import os

enum VirtualDisplayPreset: String, CaseIterable, Codable, Identifiable, Sendable, Equatable {
    case hd1080 = "1920x1080_1x"
    case qhd1440Retina = "2560x1440_2x"
    case wqxga1600Retina = "2560x1600_2x"
    case uhd4kRetina = "3840x2160_2x"

    var id: String { rawValue }

    var displayName: String {
        switch self {
        case .hd1080: "1920×1080 (1x)"
        case .qhd1440Retina: "2560×1440 (Retina 2x)"
        case .wqxga1600Retina: "2560×1600 (Retina 2x)"
        case .uhd4kRetina: "3840×2160 (Retina 2x)"
        }
    }

    var shortLabel: String {
        switch self {
        case .hd1080: "1080p"
        case .qhd1440Retina: "2K Retina"
        case .wqxga1600Retina: "1600p Retina"
        case .uhd4kRetina: "4K Retina"
        }
    }

    var pixelWidth: Int {
        switch self {
        case .hd1080: 1920
        case .qhd1440Retina: 2560
        case .wqxga1600Retina: 2560
        case .uhd4kRetina: 3840
        }
    }

    var pixelHeight: Int {
        switch self {
        case .hd1080: 1080
        case .qhd1440Retina: 1440
        case .wqxga1600Retina: 1600
        case .uhd4kRetina: 2160
        }
    }

    var isHiDPI: Bool {
        switch self {
        case .hd1080: false
        case .qhd1440Retina, .wqxga1600Retina, .uhd4kRetina: true
        }
    }

    var scaleFactor: Int { isHiDPI ? 2 : 1 }

    /// 传入 CGVirtualDisplayMode 的逻辑点尺寸（HiDPI 模式下 WindowServer 要求传一半逻辑尺寸）。
    var logicalWidth: Int { pixelWidth / scaleFactor }
    var logicalHeight: Int { pixelHeight / scaleFactor }

    var modeWidth: UInt32 { UInt32(logicalWidth) }
    var modeHeight: UInt32 { UInt32(logicalHeight) }
    var hiDPIFlag: UInt32 { isHiDPI ? 1 : 0 }
    var refreshRateHz: Double { 60.0 }

    /// 按合理物理像素密度（Retina 约 220 PPI，标准屏约 110 PPI）估算面板毫米尺寸，让 macOS 选择正常缩放。
    var sizeInMillimeters: CGSize {
        let ppi = isHiDPI ? 220.0 : 110.0
        return CGSize(
            width: Double(pixelWidth) / ppi * 25.4,
            height: Double(pixelHeight) / ppi * 25.4
        )
    }

    /// macOS WindowServer 对 Retina -> 1x 原地切换存在尺寸异常，此类切换必须销毁重建。
    static func canResizeInPlace(from previous: VirtualDisplayPreset, to next: VirtualDisplayPreset) -> Bool {
        !(previous.isHiDPI && !next.isHiDPI)
    }
}

@MainActor
@Observable
final class MacVirtualDisplayController {
    private static let presetDefaultsKey = "kfr.virtualDisplayPreset"
    private nonisolated static let vendorID: UInt32 = 0x4B46   // "KF"
    private nonisolated static let productID: UInt32 = 0x5256  // "RV"
    private nonisolated static let maxFramebufferWidth: UInt32 = 3840
    private nonisolated static let maxFramebufferHeight: UInt32 = 2400

    /// 私有 CoreGraphics ObjC 实例没有 Sendable 标注；仅在 `displayQueue` 串行配置并在 `stateLock` 保护下持有与释放。
    private final class RetainedDisplay: @unchecked Sendable {
        let display: CGVirtualDisplay
        let displayID: CGDirectDisplayID
        var preset: VirtualDisplayPreset

        init(display: CGVirtualDisplay, preset: VirtualDisplayPreset) {
            self.display = display
            self.displayID = display.displayID
            self.preset = preset
        }
    }

    private struct DisplayBox: Sendable {
        var current: RetainedDisplay?
        var generation: UInt64 = 0
    }

    private enum OperationResult: Sendable {
        case success(CGDirectDisplayID)
        case stale
        case failure(String)
    }

    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let availabilityProbe: @Sendable () -> Bool
    @ObservationIgnored private let displayQueue = DispatchQueue(
        label: "com.iskenkenya.kfremote.virtual-display",
        qos: .userInitiated
    )
    @ObservationIgnored private let stateLock = OSAllocatedUnfairLock(initialState: DisplayBox())
    @ObservationIgnored private var pendingTask: Task<Bool, Never>?
    @ObservationIgnored private let logger = Logger(subsystem: "com.iskenkenya.kfremote", category: "virtual-display")

    private(set) var isActive = false
    private(set) var isUpdating = false
    private(set) var activePreset: VirtualDisplayPreset?
    private(set) var activeDisplayID: CGDirectDisplayID?
    private(set) var lastError: String?

    var preferredPreset: VirtualDisplayPreset {
        didSet {
            defaults.set(preferredPreset.rawValue, forKey: Self.presetDefaultsKey)
        }
    }

    var isAvailable: Bool {
        availabilityProbe()
    }

    init(
        defaults: UserDefaults = .standard,
        availabilityProbe: @escaping @Sendable () -> Bool = { NSClassFromString("CGVirtualDisplay") != nil }
    ) {
        self.defaults = defaults
        self.availabilityProbe = availabilityProbe
        if let saved = defaults.string(forKey: Self.presetDefaultsKey),
           let preset = VirtualDisplayPreset(rawValue: saved) {
            preferredPreset = preset
        } else {
            preferredPreset = .hd1080
        }
    }

    deinit {
        stateLock.withLock { box in
            box.generation &+= 1
            autoreleasepool {
                box.current = nil
            }
        }
    }

    @discardableResult
    func createOrResize(preset: VirtualDisplayPreset) async -> Bool {
        preferredPreset = preset
        lastError = nil

        guard isAvailable else {
            lastError = "当前 macOS 版本不支持原生虚拟显示器接口。"
            return false
        }

        if isActive, activePreset == preset, activeDisplayID != nil {
            return true
        }

        pendingTask?.cancel()
        let generation = stateLock.withLock { box -> UInt64 in
            box.generation &+= 1
            return box.generation
        }

        isUpdating = true
        let task = Task<Bool, Never> { [weak self, stateLock, displayQueue, logger] in
            guard let self else { return false }
            let result = await withCheckedContinuation { continuation in
                displayQueue.async { [weak self] in
                    let opResult = Self.createOrResizeOnQueue(
                        preset: preset,
                        expectedGeneration: generation,
                        stateLock: stateLock,
                        callbackQueue: displayQueue,
                        onUnexpectedTermination: { [weak self] terminatedGeneration in
                            Task { @MainActor [weak self] in
                                self?.handleUnexpectedTermination(generation: terminatedGeneration)
                            }
                        }
                    )
                    continuation.resume(returning: opResult)
                }
            }

            switch result {
            case .success(let displayID):
                guard !Task.isCancelled else { return false }
                let stillCurrent = stateLock.withLock { $0.generation == generation }
                guard stillCurrent else { return false }
                isActive = true
                activePreset = preset
                activeDisplayID = displayID
                lastError = nil
                isUpdating = false
                logger.info("虚拟显示器已就绪：displayID=\(displayID) preset=\(preset.rawValue)")
                return true

            case .stale:
                return false

            case .failure(let message):
                let stillCurrent = stateLock.withLock { $0.generation == generation }
                guard stillCurrent else { return false }
                isActive = false
                activePreset = nil
                activeDisplayID = nil
                lastError = message
                isUpdating = false
                logger.error("虚拟显示器操作失败：\(message)")
                return false
            }
        }
        pendingTask = task
        return await task.value
    }

    func destroy() {
        pendingTask?.cancel()
        pendingTask = nil
        stateLock.withLock { box in
            box.generation &+= 1
            autoreleasepool {
                box.current = nil
            }
        }
        isActive = false
        isUpdating = false
        activePreset = nil
        activeDisplayID = nil
    }

    func toggle() async {
        if isActive {
            destroy()
        } else {
            _ = await createOrResize(preset: preferredPreset)
        }
    }

    func waitForPendingOperations() async {
        let currentTask = pendingTask
        _ = await currentTask?.value
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            displayQueue.async { continuation.resume() }
        }
    }

    private func handleUnexpectedTermination(generation: UInt64) {
        let matched = stateLock.withLock { box -> Bool in
            guard box.generation == generation else { return false }
            box.generation &+= 1
            autoreleasepool {
                box.current = nil
            }
            return true
        }
        guard matched else { return }
        isActive = false
        isUpdating = false
        activePreset = nil
        activeDisplayID = nil
    }

    private nonisolated static func createOrResizeOnQueue(
        preset: VirtualDisplayPreset,
        expectedGeneration: UInt64,
        stateLock: OSAllocatedUnfairLock<DisplayBox>,
        callbackQueue: DispatchQueue,
        onUnexpectedTermination: @escaping @Sendable (UInt64) -> Void
    ) -> OperationResult {
        let existing: (retained: RetainedDisplay?, isCurrent: Bool) =
            stateLock.withLock { box in
                guard box.generation == expectedGeneration else { return (nil, false) }
                return (box.current, true)
            }
        guard existing.isCurrent else { return .stale }

        let settings = makeSettings(for: preset)

        // 支持原地变更分辨率时直接 applySettings，避免窗口重新排列。
        if let retained = existing.retained,
           VirtualDisplayPreset.canResizeInPlace(from: retained.preset, to: preset) {
            let applied = autoreleasepool { retained.display.apply(settings) }
            if applied {
                let committed = stateLock.withLock { box -> Bool in
                    guard box.generation == expectedGeneration else { return false }
                    retained.preset = preset
                    return true
                }
                return committed ? .success(retained.displayID) : .stale
            }
        }

        // 先释放旧虚拟显示器，再创建新的实例。
        stateLock.withLock { box in
            guard box.generation == expectedGeneration else { return }
            autoreleasepool {
                box.current = nil
            }
        }

        let created: RetainedDisplay? = autoreleasepool {
            let descriptor = CGVirtualDisplayDescriptor()
            descriptor.queue = callbackQueue
            descriptor.name = "KenFutRemote Virtual Display"
            descriptor.maxPixelsWide = max(maxFramebufferWidth, UInt32(preset.pixelWidth))
            descriptor.maxPixelsHigh = max(maxFramebufferHeight, UInt32(preset.pixelHeight))
            descriptor.sizeInMillimeters = preset.sizeInMillimeters
            descriptor.vendorID = vendorID
            descriptor.productID = productID
            descriptor.serialNum = 1
            descriptor.terminationHandler = { _, _ in
                onUnexpectedTermination(expectedGeneration)
            }

            guard let display = CGVirtualDisplay(descriptor: descriptor),
                  display.displayID != kCGNullDirectDisplay,
                  display.apply(settings) else {
                return nil
            }
            return RetainedDisplay(display: display, preset: preset)
        }

        guard let retained = created else {
            return .failure("无法创建虚拟显示器，请确认当前系统桌面会话可用后重试。")
        }

        let committed = stateLock.withLock { box -> Bool in
            guard box.generation == expectedGeneration else { return false }
            box.current = retained
            return true
        }
        guard committed else {
            autoreleasepool { _ = retained }
            return .stale
        }
        return .success(retained.displayID)
    }

    private nonisolated static func makeSettings(for preset: VirtualDisplayPreset) -> CGVirtualDisplaySettings {
        let settings = CGVirtualDisplaySettings()
        settings.hiDPI = preset.hiDPIFlag
        settings.modes = [
            CGVirtualDisplayMode(
                width: preset.modeWidth,
                height: preset.modeHeight,
                refreshRate: preset.refreshRateHz
            )
        ]
        return settings
    }
}
