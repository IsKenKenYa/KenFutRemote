using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Models;

public enum DevicePlatform { Windows, Macos, Linux, Ios, Android, HarmonyOs }

public sealed class DeviceItem
{
    public required string Id { get; init; }
    public required string DisplayName { get; init; }
    public required DevicePlatform Platform { get; init; }
    public bool IsOnline { get; init; }
    public bool IsFavorite { get; init; }
    public string? Alias { get; init; }
    public string? FormattedId { get; init; }
    public string? ResolutionHint { get; init; }

    public string PlatformDisplayName => Platform.DisplayName();
}

internal static class DevicePlatformNames
{
    public static string DisplayName(this DevicePlatform platform) => platform switch
    {
        DevicePlatform.Macos => "macOS",
        DevicePlatform.Linux => "Linux",
        DevicePlatform.Ios => "iOS",
        DevicePlatform.Android => "Android",
        DevicePlatform.HarmonyOs => "HarmonyOS",
        _ => "Windows",
    };
}

public sealed class ActiveStreamSession
{
    public required DeviceItem Device { get; init; }
    public KfrRdTarget? RdTarget { get; init; }
}
