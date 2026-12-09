// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Domain models mirroring apps/macos/Sources/KenFutRemoteMac/Models/DeviceModels.swift & crates/kfr-protocol.

using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Models;

public enum ConnectionRoute
{
    L1DirectUdp,
    L2QuicRelay,
    L3Tls443Fallback,
}

public enum VideoCodec
{
    H264,
    Hevc,
    Av1,
}

public sealed class DeviceItem
{
    public required string Id { get; init; }
    public required string DisplayName { get; init; }
    public required DevicePlatform Platform { get; init; }
    public bool IsOnline { get; init; }
    public ConnectionRoute Route { get; init; } = ConnectionRoute.L1DirectUdp;
    public string? ObservedAddress { get; init; }
    public string? LanDirectSpkiPin { get; init; }
    public string? LanDirectSessionId { get; init; }
    public string ResolutionHint { get; init; } = "2560x1440";
    public string? OwnerUsername { get; init; }
    public SharePermission? SharePermission { get; init; }
    public uint? MaxRelayBitrateKbps { get; init; }
    public string? GpuHint { get; init; }

    public bool IsShared => OwnerUsername is not null;

    public string PlatformDisplayName => Platform switch
    {
        DevicePlatform.Windows => "Windows",
        DevicePlatform.Macos => "macOS",
        DevicePlatform.Linux => "Linux",
        DevicePlatform.Ios => "iOS",
        DevicePlatform.Android => "Android",
        _ => "Unknown",
    };

    public string RouteShortLabel => Route switch
    {
        ConnectionRoute.L1DirectUdp => "L1 Direct",
        ConnectionRoute.L2QuicRelay => "L2 QUIC Relay",
        ConnectionRoute.L3Tls443Fallback => "L3 TLS 443",
        _ => "Unknown",
    };

    public string? ShareBadgeText => SharePermission switch
    {
        Bridge.SharePermission.ViewOnly => "仅看",
        Bridge.SharePermission.Control or Bridge.SharePermission.Admin => "可控",
        _ => null,
    };
}

public sealed class StreamSettings
{
    public static readonly int[] SupportedFrameRates = [60, 120, 144, 165, 240];
    public const int MinBitrateMbps = 4;
    public const int MaxBitrateMbps = 500;

    public VideoCodec Codec { get; set; } = VideoCodec.Av1;
    public int TargetFps { get; set; } = 120;
    public int BitrateKbps { get; set; } = 24_000;
    public string ServerUrl { get; set; } = "http://127.0.0.1:4432";

    /// <summary>静态画面时的目标帧率（1..15 帧/秒），画面一变或远端输入立刻回到 TargetFps。</summary>
    public ushort StaticFps { get; set; } = 5;

    public string CodecDisplayName => Codec switch
    {
        VideoCodec.H264 => "H.264",
        VideoCodec.Hevc => "HEVC",
        VideoCodec.Av1 => "AV1",
        _ => "HEVC",
    };

    public int BitrateMbps => BitrateKbps / 1000;
}

public sealed class ActiveStreamSession
{
    public KfrRdTarget? RdTarget { get; init; }
    public required string Id { get; init; }
    public required DeviceItem Device { get; init; }
    public required StreamSettings Settings { get; init; }
    public required SharePermission EffectivePermission { get; init; }
    public required ConnectionRoute NegotiatedRoute { get; init; }
    public DateTimeOffset ConnectedAt { get; init; } = DateTimeOffset.Now;
}
