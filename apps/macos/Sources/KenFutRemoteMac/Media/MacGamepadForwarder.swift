// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 原生 GameController 手柄输入转发至 Moonlight/Apollo 会话（无手柄接入时零轮询开销）。

import Foundation
import GameController
import os

/// Moonlight / Limelight XInput 手柄按键位掩码（与 engine/kfr-moonlight Limelight.h 对齐）。
enum MoonlightGamepadFlags {
    static let up: UInt32 = 0x0001
    static let down: UInt32 = 0x0002
    static let left: UInt32 = 0x0004
    static let right: UInt32 = 0x0008
    static let play: UInt32 = 0x0010
    static let back: UInt32 = 0x0020
    static let leftStickClick: UInt32 = 0x0040
    static let rightStickClick: UInt32 = 0x0080
    static let leftShoulder: UInt32 = 0x0100
    static let rightShoulder: UInt32 = 0x0200
    static let special: UInt32 = 0x0400
    static let a: UInt32 = 0x1000
    static let b: UInt32 = 0x2000
    static let x: UInt32 = 0x4000
    static let y: UInt32 = 0x8000
}

struct GamepadInputState: Equatable, Sendable {
    let controllerNumber: UInt8
    let activeMask: UInt16
    let buttonFlags: UInt32
    let leftTrigger: UInt8
    let rightTrigger: UInt8
    let leftX: Int16
    let leftY: Int16
    let rightX: Int16
    let rightY: Int16

    static func buttonFlags(
        a: Bool = false,
        b: Bool = false,
        x: Bool = false,
        y: Bool = false,
        up: Bool = false,
        down: Bool = false,
        left: Bool = false,
        right: Bool = false,
        leftShoulder: Bool = false,
        rightShoulder: Bool = false,
        back: Bool = false,
        start: Bool = false,
        leftThumbstick: Bool = false,
        rightThumbstick: Bool = false,
        home: Bool = false
    ) -> UInt32 {
        var mask: UInt32 = 0
        if up { mask |= MoonlightGamepadFlags.up }
        if down { mask |= MoonlightGamepadFlags.down }
        if left { mask |= MoonlightGamepadFlags.left }
        if right { mask |= MoonlightGamepadFlags.right }
        if start { mask |= MoonlightGamepadFlags.play }
        if back { mask |= MoonlightGamepadFlags.back }
        if leftThumbstick { mask |= MoonlightGamepadFlags.leftStickClick }
        if rightThumbstick { mask |= MoonlightGamepadFlags.rightStickClick }
        if leftShoulder { mask |= MoonlightGamepadFlags.leftShoulder }
        if rightShoulder { mask |= MoonlightGamepadFlags.rightShoulder }
        if home { mask |= MoonlightGamepadFlags.special }
        if a { mask |= MoonlightGamepadFlags.a }
        if b { mask |= MoonlightGamepadFlags.b }
        if x { mask |= MoonlightGamepadFlags.x }
        if y { mask |= MoonlightGamepadFlags.y }
        return mask
    }

    static func encodeTrigger(_ value: Float) -> UInt8 {
        let clamped = min(max(value, 0), 1)
        return UInt8((clamped * Float(UInt8.max)).rounded())
    }

    static func encodeStickAxis(_ value: Float) -> Int16 {
        let clamped = min(max(value, -1), 1)
        if clamped < 0 {
            let scaled = (clamped * Float(Int32(Int16.max) + 1)).rounded()
            return Int16(max(Float(Int16.min), scaled))
        }
        return Int16((clamped * Float(Int16.max)).rounded())
    }

    static func activeMask(for slots: some Collection<UInt8>) -> UInt16 {
        var mask: UInt16 = 0
        for slot in slots where slot < 16 {
            mask |= (UInt16(1) << UInt16(slot))
        }
        return mask
    }

    static func from(controllerNumber: UInt8, activeMask: UInt16, gamepad: GCExtendedGamepad) -> GamepadInputState {
        let flags = buttonFlags(
            a: gamepad.buttonA.isPressed,
            b: gamepad.buttonB.isPressed,
            x: gamepad.buttonX.isPressed,
            y: gamepad.buttonY.isPressed,
            up: gamepad.dpad.up.isPressed,
            down: gamepad.dpad.down.isPressed,
            left: gamepad.dpad.left.isPressed,
            right: gamepad.dpad.right.isPressed,
            leftShoulder: gamepad.leftShoulder.isPressed,
            rightShoulder: gamepad.rightShoulder.isPressed,
            back: gamepad.buttonOptions?.isPressed == true,
            start: gamepad.buttonMenu.isPressed,
            leftThumbstick: gamepad.leftThumbstickButton?.isPressed == true,
            rightThumbstick: gamepad.rightThumbstickButton?.isPressed == true,
            home: gamepad.buttonHome?.isPressed == true
        )
        return GamepadInputState(
            controllerNumber: controllerNumber,
            activeMask: activeMask,
            buttonFlags: flags,
            leftTrigger: encodeTrigger(gamepad.leftTrigger.value),
            rightTrigger: encodeTrigger(gamepad.rightTrigger.value),
            leftX: encodeStickAxis(gamepad.leftThumbstick.xAxis.value),
            leftY: encodeStickAxis(gamepad.leftThumbstick.yAxis.value),
            rightX: encodeStickAxis(gamepad.rightThumbstick.xAxis.value),
            rightY: encodeStickAxis(gamepad.rightThumbstick.yAxis.value)
        )
    }

    static func released(controllerNumber: UInt8, activeMask: UInt16) -> GamepadInputState {
        GamepadInputState(
            controllerNumber: controllerNumber,
            activeMask: activeMask,
            buttonFlags: 0,
            leftTrigger: 0,
            rightTrigger: 0,
            leftX: 0,
            leftY: 0,
            rightX: 0,
            rightY: 0
        )
    }
}

@MainActor
final class MacGamepadForwarder {
    private static let maxControllers: UInt8 = 4

    private var activeLink: KfrRdSessionLink?
    private var connectObserver: NSObjectProtocol?
    private var disconnectObserver: NSObjectProtocol?
    private var controllerSlots: [ObjectIdentifier: (controller: GCController, slot: UInt8)] = [:]
    private var lastSentStates: [UInt8: GamepadInputState] = [:]
    private let sessionUnsupported = OSAllocatedUnfairLock(initialState: false)

    func start(link: KfrRdSessionLink) {
        if activeLink?.handle == link.handle { return }
        stop()
        activeLink = link
        sessionUnsupported.withLock { $0 = false }

        let center = NotificationCenter.default
        connectObserver = center.addObserver(
            forName: .GCControllerDidConnect,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.syncControllers()
            }
        }
        disconnectObserver = center.addObserver(
            forName: .GCControllerDidDisconnect,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.syncControllers()
            }
        }

        syncControllers()
    }

    func stop() {
        let center = NotificationCenter.default
        if let connectObserver { center.removeObserver(connectObserver) }
        if let disconnectObserver { center.removeObserver(disconnectObserver) }
        connectObserver = nil
        disconnectObserver = nil

        for entry in controllerSlots.values {
            entry.controller.extendedGamepad?.valueChangedHandler = nil
        }
        controllerSlots.removeAll()
        lastSentStates.removeAll()
        activeLink = nil
    }

    private func syncControllers() {
        guard activeLink != nil else { return }
        let connected = GCController.controllers()
        let connectedIds = Set(connected.map(ObjectIdentifier.init))

        let disconnectedIds = controllerSlots.keys.filter { !connectedIds.contains($0) }
        var releasedSlots: [UInt8] = []
        for id in disconnectedIds {
            if let removed = controllerSlots.removeValue(forKey: id) {
                removed.controller.extendedGamepad?.valueChangedHandler = nil
                lastSentStates.removeValue(forKey: removed.slot)
                releasedSlots.append(removed.slot)
            }
        }
        if !releasedSlots.isEmpty {
            let mask = GamepadInputState.activeMask(for: controllerSlots.values.map(\.slot))
            for slot in releasedSlots {
                send(GamepadInputState.released(controllerNumber: slot, activeMask: mask))
            }
        }

        for controller in connected {
            attachController(controller)
        }
    }

    private func attachController(_ controller: GCController) {
        guard activeLink != nil, let gamepad = controller.extendedGamepad else { return }
        let identifier = ObjectIdentifier(controller)
        guard controllerSlots[identifier] == nil else { return }

        let usedSlots = Set(controllerSlots.values.map(\.slot))
        guard let nextSlot = (0..<Self.maxControllers).first(where: { !usedSlots.contains($0) }) else {
            return
        }

        controllerSlots[identifier] = (controller: controller, slot: nextSlot)
        controller.handlerQueue = .main
        gamepad.valueChangedHandler = { [weak self] _, _ in
            MainActor.assumeIsolated {
                self?.handleGamepadChange(slot: nextSlot)
            }
        }
        handleGamepadChange(slot: nextSlot)
    }

    private func handleGamepadChange(slot: UInt8) {
        guard activeLink != nil,
              let gamepad = controllerSlots.values.first(where: { $0.slot == slot })?.controller.extendedGamepad else {
            return
        }
        let mask = GamepadInputState.activeMask(for: controllerSlots.values.map(\.slot))
        let state = GamepadInputState.from(controllerNumber: slot, activeMask: mask, gamepad: gamepad)
        guard lastSentStates[slot] != state else { return }
        lastSentStates[slot] = state
        send(state)
    }

    private func send(_ state: GamepadInputState) {
        guard let link = activeLink else { return }
        guard !sessionUnsupported.withLock({ $0 }) else { return }
        let unsupportedLock = sessionUnsupported
        link.inputQueue.async {
            guard !unsupportedLock.withLock({ $0 }) else { return }
            do {
                try link.bridge.sendGamepadEvent(
                    link.handle,
                    controllerNumber: state.controllerNumber,
                    activeMask: state.activeMask,
                    buttonFlags: state.buttonFlags,
                    leftTrigger: state.leftTrigger,
                    rightTrigger: state.rightTrigger,
                    leftX: state.leftX,
                    leftY: state.leftY,
                    rightX: state.rightX,
                    rightY: state.rightY
                )
            } catch {
                // 非 Moonlight/Apollo 会话（如普通 RustDesk 会话）不支持手柄事件，本会话静默停止转发。
                unsupportedLock.withLock { $0 = true }
            }
        }
    }
}
