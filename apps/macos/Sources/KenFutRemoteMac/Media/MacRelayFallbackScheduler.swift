// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Direct-2.5s probe -> automatic kfr-server RelayTicket fallback scheduler (with Force Relay debug switch).

import Foundation

public enum RouteConnectPlan: Sendable, Equatable {
    case direct
    case relay(RelayTicketPairResponseDTO)
    case failed(String)
}

public enum MacRelayFallbackScheduler {
    public static let directProbeTimeoutMs: UInt32 = 2_500

    /// 路由调度器：
    /// 1. 启用 Force Relay 时跳过直连探测，直接申请 RelayTicket；
    /// 2. 否则对直连地址执行最长 2.5 秒可达性探测，成功则走局域网/直连（enableE2ee = false）；
    /// 3. 直连不可达且已登录 kfr-server 时，自动申请配对 RelayTicket（服务端同步通知宿主并发 attach）切入中转。
    public static func decideRoute(
        forceRelay: Bool,
        hasDirectEndpoint: Bool,
        hasRelayAccount: Bool,
        probeDirect: @Sendable (UInt32) async -> Bool,
        requestRelayTicket: @Sendable () async throws -> RelayTicketPairResponseDTO
    ) async -> RouteConnectPlan {
        if forceRelay {
            guard hasRelayAccount else {
                return .failed("已开启「强制走中转调试」，但尚未登录 kfr-server 账号。请先在「设置 → 网络」登录服务器后再连接。")
            }
            do {
                let ticket = try await requestRelayTicket()
                return .relay(ticket)
            } catch {
                return .failed("申请中转票据失败：\(error.localizedDescription)")
            }
        }

        if hasDirectEndpoint {
            let reachable = await probeDirect(directProbeTimeoutMs)
            if reachable {
                return .direct
            }
            if hasRelayAccount {
                do {
                    let ticket = try await requestRelayTicket()
                    return .relay(ticket)
                } catch {
                    return .failed("直连探测（2.5s）超时且自动切换中转失败：\(error.localizedDescription)")
                }
            }
            return .direct
        }

        guard hasRelayAccount else {
            return .failed("该设备缺少直连地址且未登录 kfr-server，无法建立连接。")
        }
        do {
            let ticket = try await requestRelayTicket()
            return .relay(ticket)
        } catch {
            return .failed("申请中转票据失败：\(error.localizedDescription)")
        }
    }
}
