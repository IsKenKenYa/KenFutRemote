import Foundation
import os

actor KfrRdService {
    private struct ActiveSession: Sendable {
        let bridge: KfrRdBridge
        let video: KfrRdMacVideo?
        let inputQueue = DispatchQueue(label: "com.iskenkenya.kfremote.stream-input", qos: .userInteractive)

        func close(_ handle: UInt64) {
            inputQueue.sync {
                if video != nil { bridge.setVideoCallback(handle, nil, context: nil) }
                bridge.disconnect(handle)
            }
            video?.invalidate()
        }
    }

    private struct SessionRegistry {
        var sessions: [UInt64: ActiveSession] = [:]
        var isExiting = false
    }

    private var bridge: KfrRdBridge?
    private nonisolated let activeSessions = OSAllocatedUnfairLock(initialState: SessionRegistry())
    private nonisolated let openingSessions = DispatchGroup()
    nonisolated let sessionTeardownQueue = DispatchQueue(label: "com.iskenkenya.kfremote.session-teardown",
                                                         qos: .userInitiated)
    nonisolated let hostEvents: AsyncStream<KfrRdEvent>
    private let hostEventsContinuation: AsyncStream<KfrRdEvent>.Continuation

    init() {
        (hostEvents, hostEventsContinuation) = AsyncStream.makeStream()
    }

    func connection() throws -> KfrRdBridge {
        if let bridge { return bridge }
        let continuation = hostEventsContinuation
        let loaded = try KfrRdBridge.load { event in
            switch event.type {
            case .incomingRequest, .incomingConnected, .incomingClosed, .onlineState, .peersChanged:
                continuation.yield(event)
            default:
                break
            }
        }
        bridge = loaded
        return loaded
    }

    func serverConfig() throws -> RustDeskServerConfig { try connection().serverConfig() }

    func saveServerConfig(_ config: RustDeskServerConfig) throws -> RustDeskServerConfig {
        try connection().saveServerConfig(config)
    }

    func bootstrapServer(_ serverUrl: String) throws -> KfrRdBootstrapServerResponse {
        try connection().bootstrapServer(serverUrl)
    }

    func setStreamPreset(
        _ preset: StreamPreset,
        peerId: String? = nil,
        sessionHandle: UInt64? = nil
    ) throws -> KfrRdStreamPresetReply {
        try connection().setStreamPreset(preset, peerId: peerId, sessionHandle: sessionHandle)
    }

    func setPreferredCodec(
        _ codec: PreferredVideoCodec,
        peerId: String? = nil,
        sessionHandle: UInt64? = nil
    ) throws -> KfrRdPreferredCodecReply {
        try connection().setPreferredCodec(codec, peerId: peerId, sessionHandle: sessionHandle)
    }

    func permanentPasswordStatus() throws -> KfrRdPermanentPasswordStatus {
        try connection().permanentPasswordStatus()
    }

    func setPermanentPassword(_ password: String, verificationMethod: KfrRdVerificationMethod) throws {
        try connection().setPermanentPassword(password, verificationMethod: verificationMethod)
    }

    func setAllowSameAccount(_ enabled: Bool) throws {
        try connection().setAllowSameAccount(enabled)
    }

    func getAssemblySettings() throws -> (PreferredStreamEngine, AssemblyStatus) {
        let bridge = try connection()
        return try (bridge.getPreferredEngine(), bridge.getAssemblyStatus())
    }

    func installAssemblyComponents(
        onProgress: @escaping @MainActor @Sendable (AssemblyInstallProgress) -> Void
    ) async throws -> AssemblyStatus {
        let bridge = try connection()
        let updates = bridge.eventStream { $0.type == .assemblyInstallProgress }
        let progressTask = Task {
            for await update in updates {
                if case let .assemblyInstallProgress(progress)? = update.payload {
                    await onProgress(progress)
                }
            }
        }
        defer { progressTask.cancel() }
        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(with: Result { try bridge.call("install_assembly_components") })
            }
        }
    }

    func setPreferredEngine(_ engine: PreferredStreamEngine) throws -> PreferredStreamEngine {
        try connection().setPreferredEngine(engine)
    }

    func setApolloHostEnabled(_ enabled: Bool) throws -> AssemblyStatus.Sidecar {
        try connection().setApolloHostEnabled(enabled)
    }

    func sendWakeOnLan(mac: String, broadcastIp: String? = nil, port: UInt16 = 9) throws {
        try connection().sendWakeOnLan(mac: mac, broadcastIp: broadcastIp, port: port)
    }

    func diagnoseNetwork() async throws -> NetworkDiagnosisReport {
        let bridge = try connection()
        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(with: Result { try bridge.diagnoseNetwork() })
            }
        }
    }

    func perform<T: Sendable>(_ command: @Sendable (KfrRdBridge) throws -> T) throws -> T {
        try command(connection())
    }

    func openSession(peerId: String, password: String, mode: KfrRdSessionMode, video: KfrRdMacVideo? = nil) throws -> KfrRdSessionLink {
        try Task.checkCancellation()
        try activeSessions.withLock { registry in
            guard !registry.isExiting else { throw CancellationError() }
            openingSessions.enter()
        }
        defer { openingSessions.leave() }
        let bridge = try connection()
        let events = bridge.eventStream { $0.sessionHandle != nil }
        let handle = try bridge.connect(peerId: peerId, password: password, mode: mode)
        video?.attach(bridge: bridge, session: handle)
        let active = ActiveSession(bridge: bridge, video: video)
        activeSessions.withLock { $0.sessions[handle] = active }
        return KfrRdSessionLink(handle: handle, bridge: bridge, inputQueue: active.inputQueue, events: events,
            supportsFileTransfer: bridge.supportsFileTransfer, supportsTerminal: bridge.supportsTerminal)
    }

    nonisolated func closeSession(_ handle: UInt64) async {
        await withCheckedContinuation { continuation in
            sessionTeardownQueue.async {
                self.closeSessionSync(handle)
                continuation.resume()
            }
        }
    }

    nonisolated func closeSessionSync(_ handle: UInt64) {
        dispatchPrecondition(condition: .onQueue(sessionTeardownQueue))
        activeSessions.withLock { $0.sessions.removeValue(forKey: handle) }?.close(handle)
    }

    func shutdownForExit() async {
        let loaded = bridge
        await withCheckedContinuation { continuation in
            sessionTeardownQueue.async {
                self.closeAllSessionsSync()
                loaded?.shutdownNative()
                continuation.resume()
            }
        }
    }

    nonisolated func closeAllSessionsSync() {
        dispatchPrecondition(condition: .onQueue(sessionTeardownQueue))
        activeSessions.withLock { $0.isExiting = true }
        openingSessions.wait()
        let sessions = activeSessions.withLock { registry in
            let sessions = registry.sessions
            registry.sessions.removeAll()
            return sessions
        }
        for (handle, session) in sessions { session.close(handle) }
    }

    func localIdentity(rotatePassword: Bool) throws -> KfrRdLocalIdentity {
        let bridge = try connection()
        guard rotatePassword else { return try bridge.localIdentity() }
        let refreshed: KfrRdPassword = try bridge.call("refresh_one_time_password")
        let identity = try bridge.localIdentity()
        return KfrRdLocalIdentity(
            deviceId: identity.deviceId,
            oneTimePassword: refreshed.oneTimePassword,
            onlineState: identity.onlineState,
            accountUsername: identity.accountUsername,
            formattedId: identity.formattedId
        )
    }

    func listPeers() throws -> [KfrRdPeer] {
        let result: KfrRdPeerList = try connection().call("list_peers")
        return result.peers
    }

    func changePeer(_ method: String, id: String, alias: String? = nil, favorite: Bool? = nil) throws {
        struct Parameters: Encodable {
            let id: String
            let alias: String?
            let favorite: Bool?
        }
        let request = Parameters(id: id, alias: alias, favorite: favorite)
        let _: KfrRdEmptyResponse = try connection().call(method, json: KfrRdBridge.json(request))
    }

    func login(username: String, password: String, totpCode: String?) throws {
        struct Login: Encodable {
            let username: String
            let password: String
            let totp_code: String?
        }
        struct Response: Decodable {
            let accessToken: String
        }
        let wire = try KfrRdBridge.json(Login(username: username, password: password, totp_code: totpCode))
        let response: Response = try connection().call("api_login", json: wire)
        guard !response.accessToken.isEmpty else { throw KfrRdBridgeError.invalidResponse("登录 RustDesk") }
    }

    func logout() throws {
        let _: KfrRdEmptyResponse = try connection().call("api_logout")
    }
}

private struct KfrRdEmptyResponse: Decodable {}

struct KfrRdSessionLink: Sendable {
    let handle: UInt64
    let bridge: KfrRdBridge
    let inputQueue: DispatchQueue
    let events: AsyncStream<KfrRdEvent>
    let supportsFileTransfer: Bool
    let supportsTerminal: Bool
}
