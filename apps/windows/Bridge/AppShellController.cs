using System.Text.Json;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;

namespace KenFutRemote.WinUI.Bridge;

internal sealed class AppShellController : IDisposable
{
    public const string LocalSelfId = "local-this-windows";
    private WinUiPreferences _preferences;
    private Task _pendingSave = Task.CompletedTask;
    private readonly SemaphoreSlim _startupChange = new(1);
    private string? _localDeviceDisplayId;

    public KfrRdBridgeClient RustDesk { get; } = new();
    public GpuDiagnosticReport GpuReport { get; } = IntelGpuDiagnostics.Run();
    public WindowsDiagnosticsManager Diagnostics { get; } = new();
    public IReadOnlyList<DeviceItem> RustDeskPeers { get; private set; } = [];
    public KeyboardMapping KeyboardMapping => _preferences.KeyboardMapping;
    public ElementTheme AppTheme => _preferences.AppTheme;
    public bool AutoStartEnabled { get; private set; }
    public bool BlockLocalScreenOnControl
    {
        get => _preferences.BlockLocalScreenOnControl;
        set
        {
            if (BlockLocalScreenOnControl == value) return;
            SavePreferences(_preferences with { BlockLocalScreenOnControl = value });
            IncomingPrivacyPreferenceChanged?.Invoke();
        }
    }
    public string StreamPreset => _preferences.StreamPreset;
    public string PreferredCodec
    {
        get => _preferences.PreferredCodec;
        set => SavePreferences(_preferences with { PreferredCodec = value });
    }
    public int TargetFps => _preferences.TargetFps;
    public string? StartupPreferenceError { get; }
    public event Action<KeyboardMapping>? KeyboardMappingChanged;
    public event Action<ElementTheme>? ThemeChanged;
    public event Action? PreferenceSaveFailed;
    public event Action? IncomingPrivacyPreferenceChanged;

    public AppShellController()
    {
        _preferences = new WinUiPreferences
        {
            VerboseLoggingEnabled = Diagnostics.VerboseLoggingEnabled,
            PerfRecordingEnabled = Diagnostics.PerfRecordingEnabled,
        };
        try
        {
            _preferences = WinUiPreferences.Load();
            Diagnostics.VerboseLoggingEnabled = _preferences.VerboseLoggingEnabled;
            Diagnostics.PerfRecordingEnabled = _preferences.PerfRecordingEnabled;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            StartupPreferenceError = "无法读取 Windows 设置，请检查设置文件后重启应用。";
        }
        try { AutoStartEnabled = WinUiPreferences.ReadAutoStart(); }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Security.SecurityException)
        {
            StartupPreferenceError = $"{StartupPreferenceError} 无法读取开机启动设置，请检查注册表权限。".Trim();
        }
    }

    private Task SavePreferences(WinUiPreferences next, Action? apply = null)
    {
        if (_preferences == next) return _pendingSave;
        _preferences = next;
        // 在后台按界面变更顺序保存完整设置。
        _pendingSave = _pendingSave.ContinueWith(_ =>
        {
            apply?.Invoke();
            try { next.Save(); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                PreferenceSaveFailed?.Invoke();
            }
        }, CancellationToken.None, TaskContinuationOptions.None, TaskScheduler.Default);
        return _pendingSave;
    }

    public async Task SetAutoStartEnabledAsync(bool enabled)
    {
        await _startupChange.WaitAsync();
        try { AutoStartEnabled = await Task.Run(() => WinUiPreferences.WriteAutoStart(enabled)); }
        finally { _startupChange.Release(); }
    }

    public Task SetDiagnosticsPreferenceAsync(bool enabled, bool performance) =>
        SavePreferences(performance
            ? _preferences with { PerfRecordingEnabled = enabled }
            : _preferences with { VerboseLoggingEnabled = enabled },
            () =>
            {
                if (performance) Diagnostics.PerfRecordingEnabled = enabled;
                else Diagnostics.VerboseLoggingEnabled = enabled;
            });

    public void SetStreamPreference(string preset, int targetFps) =>
        SavePreferences(_preferences with { StreamPreset = preset, TargetFps = targetFps });

    public static int PresetTargetFps(string preset, int displayRefreshHz = 60) => preset switch
    {
        "auto" => Math.Clamp(displayRefreshHz, 60, 240),
        "smooth_144" => 144,
        "ultra_240" => 240,
        _ => 60,
    };

    public static string ResolveEffectivePreset(string preset, int displayRefreshHz) =>
        preset != "auto" ? preset : displayRefreshHz switch
        {
            >= 165 => "ultra_240",
            >= 100 => "smooth_144",
            _ => "balanced_60",
        };

    public void SetKeyboardMapping(KeyboardMapping mapping)
    {
        if (KeyboardMapping == mapping) return;
        SavePreferences(_preferences with { KeyboardMapping = mapping });
        KeyboardMappingChanged?.Invoke(mapping);
    }

    public void SetAppTheme(ElementTheme theme)
    {
        if (AppTheme == theme) return;
        SavePreferences(_preferences with { AppTheme = theme });
        ThemeChanged?.Invoke(theme);
    }

    public DeviceItem LocalDeviceItem => new()
    {
        Id = LocalSelfId,
        DisplayName = Environment.MachineName,
        Platform = DevicePlatform.Windows,
        IsOnline = true,
        FormattedId = _localDeviceDisplayId,
        ResolutionHint = GpuReport.PrimaryDisplay.DisplayLabel,
    };

    public async Task RefreshRustDeskPeersAsync()
    {
        RustDeskPeers = await Task.Run(() => RustDesk.Call<RustDeskPeerList>("list_peers", "读取设备列表").Peers.Select(peer =>
        {
            if (string.IsNullOrWhiteSpace(peer.Id)) throw new InvalidDataException("设备列表包含空设备 ID。");
            return new DeviceItem
            {
                Id = peer.Id, DisplayName = peer.Label, Platform = ParsePlatform(peer.Platform),
                IsOnline = peer.Online, IsFavorite = peer.Favorite, Alias = peer.Alias,
                FormattedId = peer.FormattedId,
            };
        }).ToArray());
    }

    public async Task<KfrRdLocalIdentity> RefreshLocalIdentityAsync()
    {
        var identity = await Task.Run(RustDesk.GetLocalIdentity);
        _localDeviceDisplayId = identity.DisplayDeviceId;
        return identity;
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

    public async Task CloseAsync()
    {
        await _pendingSave;
        await Task.Run(Dispose);
    }

    public void Dispose() => RustDesk.Dispose();
}
