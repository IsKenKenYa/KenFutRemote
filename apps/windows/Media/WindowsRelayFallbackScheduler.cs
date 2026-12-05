// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Direct-2.5s probe -> automatic RelayTicket fallback scheduler and Rust timing snapshot DTOs.

using System.Text.Json.Serialization;
using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Media;

public sealed class TimingPercentileDto
{
    [JsonPropertyName("p50")] public ulong P50 { get; set; }
    [JsonPropertyName("p90")] public ulong P90 { get; set; }
    [JsonPropertyName("p99")] public ulong P99 { get; set; }
}

public sealed class MediaTimingSnapshotDto
{
    [JsonPropertyName("samples")] public int Samples { get; set; }
    [JsonPropertyName("accepted")] public uint Accepted { get; set; }
    [JsonPropertyName("dropped")] public uint Dropped { get; set; }
    [JsonPropertyName("capture")] public TimingPercentileDto Capture { get; set; } = new();
    [JsonPropertyName("encode")] public TimingPercentileDto Encode { get; set; } = new();
    [JsonPropertyName("packetize")] public TimingPercentileDto Packetize { get; set; } = new();
    [JsonPropertyName("pacer")] public TimingPercentileDto Pacer { get; set; } = new();
    [JsonPropertyName("recv_to_assembly")] public TimingPercentileDto RecvToAssembly { get; set; } = new();
    [JsonPropertyName("decode")] public TimingPercentileDto Decode { get; set; } = new();
    [JsonPropertyName("render")] public TimingPercentileDto Render { get; set; } = new();
    [JsonPropertyName("last_jank")] public string LastJank { get; set; } = "Transport";

    public static string FormatUsAsMs(ulong us) => (us / 1000.0).ToString("F2");
}

public sealed record RouteDecision(
    bool UseRelay,
    RelayTicketPairResponseDto? RelayTicket,
    string? ErrorMessage,
    string? StunDirectEndpoint = null);

public static class WindowsRelayFallbackScheduler
{
    public const uint DirectProbeTimeoutMs = 2_500;

    /// <summary>
    /// 三段路由调度器（LAN 直连 → STUN UDP 打洞直连 → kfr-server Relay 兜底）：
    /// ForceRelay 开启时直接申请 RelayTicket；否则先执行 2.5s 直连探测，
    /// 超时后优先尝试 STUN 打洞，均失败且已登录 kfr-server 时自动申请配对票据并切换加密中转。
    /// </summary>
    public static async Task<RouteDecision> DecideRouteAsync(
        bool forceRelay,
        bool hasDirectEndpoint,
        bool hasRelayAccount,
        Func<uint, Task<bool>> probeDirectAsync,
        Func<Task<RelayTicketPairResponseDto>> requestRelayTicketAsync,
        Func<Task<string?>>? attemptStunPunchAsync = null)
    {
        if (forceRelay)
        {
            if (!hasRelayAccount)
                return new RouteDecision(false, null, "已开启「强制走中转调试」，但尚未登录 kfr-server 账号。请先在「设置 → 账户与网络」登录后重试。");
            try
            {
                var ticket = await requestRelayTicketAsync();
                return new RouteDecision(true, ticket, null);
            }
            catch (Exception ex)
            {
                return new RouteDecision(false, null, $"申请中转票据失败：{ex.Message}");
            }
        }

        if (hasDirectEndpoint)
        {
            // 没有中转账号也没有 STUN 打洞回调时，直连是唯一路径，跳过多余预检直接进入连接主路径。
            if (!hasRelayAccount && attemptStunPunchAsync is null)
                return new RouteDecision(false, null, null);
            bool reachable = await probeDirectAsync(DirectProbeTimeoutMs);
            if (reachable) return new RouteDecision(false, null, null);
            if (attemptStunPunchAsync is not null)
            {
                string? punched = await attemptStunPunchAsync();
                if (!string.IsNullOrWhiteSpace(punched))
                    return new RouteDecision(false, null, null, punched);
            }
            if (hasRelayAccount)
            {
                try
                {
                    var ticket = await requestRelayTicketAsync();
                    return new RouteDecision(true, ticket, null);
                }
                catch (Exception ex)
                {
                    return new RouteDecision(false, null, $"直连与 STUN 打洞均超时，且自动切换中转失败：{ex.Message}");
                }
            }
            return new RouteDecision(false, null, null);
        }

        if (attemptStunPunchAsync is not null)
        {
            string? punched = await attemptStunPunchAsync();
            if (!string.IsNullOrWhiteSpace(punched))
                return new RouteDecision(false, null, null, punched);
        }

        if (!hasRelayAccount)
            return new RouteDecision(false, null, "该设备缺少直连地址且未登录 kfr-server，无法建立连接。");
        try
        {
            var ticket = await requestRelayTicketAsync();
            return new RouteDecision(true, ticket, null);
        }
        catch (Exception ex)
        {
            return new RouteDecision(false, null, $"申请中转票据失败：{ex.Message}");
        }
    }
}
