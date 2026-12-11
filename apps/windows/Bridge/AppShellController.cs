using System.Text.Json;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;

namespace KenFutRemote.WinUI.Bridge;

internal sealed class AppShellController : IDisposable
{
    public const string LocalSelfId = "local-this-windows";

    public KfrRdBridgeClient RustDesk { get; } = new();
    public GpuDiagnosticReport GpuReport { get; } = IntelGpuDiagnostics.Run();
    public WindowsDiagnosticsManager Diagnostics { get; } = new();
    public IReadOnlyList<DeviceItem> RustDeskPeers { get; private set; } = [];
    public KeyboardMapping KeyboardMapping { get; private set; } = new();
    public ElementTheme AppTheme { get; private set; } = ElementTheme.Default;
    public bool AutoStartEnabled { get; set; } = true;
    public bool BlockLocalScreenOnControl { get; set; }
    public string CaptureResolution { get; set; } = "原始分辨率";
    public string StreamPreset { get; set; } = "balanced_60";
    public string PreferredCodec { get; set; } = "auto";
    public int TargetFps { get; set; } = 60;
    public event Action<KeyboardMapping>? KeyboardMappingChanged;
    public event Action<ElementTheme>? ThemeChanged;

    public static int PresetTargetFps(string preset) => preset switch
    {
        "smooth_144" => 144,
        "ultra_240" => 240,
        _ => 60,
    };

    public void SetKeyboardMapping(KeyboardMapping mapping)
    {
        if (KeyboardMapping == mapping) return;
        KeyboardMapping = mapping;
        KeyboardMappingChanged?.Invoke(mapping);
    }

    public void SetAppTheme(ElementTheme theme)
    {
        if (AppTheme == theme) return;
        AppTheme = theme;
        ThemeChanged?.Invoke(theme);
    }

    public DeviceItem LocalDeviceItem => new()
    {
        Id = LocalSelfId,
        DisplayName = Environment.MachineName,
        Platform = DevicePlatform.Windows,
        IsOnline = true,
        ResolutionHint = GpuReport.PrimaryDisplay.DisplayLabel,
    };

    public async Task RefreshRustDeskPeersAsync()
    {
        var result = await Task.Run(() => RustDesk.Call<RustDeskPeerList>("list_peers", "读取设备列表"));
        RustDeskPeers = result.Peers.Select(peer =>
        {
            if (string.IsNullOrWhiteSpace(peer.Id)) throw new InvalidDataException("设备列表包含空设备 ID。");
            return new DeviceItem
            {
                Id = peer.Id, DisplayName = peer.Label, Platform = ParsePlatform(peer.Platform),
                IsOnline = peer.Online,
            };
        }).ToArray();
    }

    public async Task ChangeRustDeskPeerAsync(string method, object parameters)
    {
        await Task.Run(() => RustDesk.Call<JsonElement>(method, "更新设备列表", parameters));
        await RefreshRustDeskPeersAsync();
    }

    public ActiveStreamSession CreateSession(DeviceItem device, string password, KfrRdSessionMode mode) => new()
    {
        Device = device,
        RdTarget = new KfrRdTarget(device.Id, password, mode),
    };

    public ActiveStreamSession CreateLocalPreview() => new() { Device = LocalDeviceItem };

    private static DevicePlatform ParsePlatform(string? platform) => platform?.ToLowerInvariant() switch
    {
        "macos" or "mac os" => DevicePlatform.Macos,
        "linux" => DevicePlatform.Linux,
        "ios" => DevicePlatform.Ios,
        "android" => DevicePlatform.Android,
        "harmonyos" or "harmony os" or "openharmony" or "hmos" => DevicePlatform.HarmonyOs,
        _ => DevicePlatform.Windows,
    };

    public void Dispose() => RustDesk.Dispose();
}
