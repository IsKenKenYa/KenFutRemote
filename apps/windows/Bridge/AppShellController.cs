using System.Collections.Concurrent;
using System.Runtime.InteropServices;
using System.Text.Json;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;

namespace KenFutRemote.WinUI.Bridge;

internal enum SleepPreventionMode { Off, Always, AcPowerOnly }

internal sealed class AppShellController : IDisposable
{
    public const string LocalSelfId = "local-this-windows";
    private readonly object _prefsGate = new();
    private WinUiPreferences _preferences;
    private Task _pendingSave = Task.CompletedTask;
    private readonly SemaphoreSlim _startupChange = new(1);
    private string? _localDeviceDisplayId;
    private readonly WindowsSleepAssertion _sleepAssertion;
    private bool _hasActiveSession;
    private bool _closing;

    public KfrRdBridgeClient RustDesk { get; } = new();
    public GpuDiagnosticReport GpuReport { get; } = IntelGpuDiagnostics.Run();
    public WindowsDiagnosticsManager Diagnostics { get; } = new();
    public IReadOnlyList<DeviceItem> RustDeskPeers { get; private set; } = [];
    public KeyboardMapping KeyboardMapping => _preferences.KeyboardMapping;
    public ElementTheme AppTheme => _preferences.AppTheme;
    public bool AutoStartEnabled { get; private set; }
    public SleepPreventionMode SleepPreventionMode
    {
        get => _preferences.SleepPreventionMode;
        set
        {
            if (_closing || SleepPreventionMode == value) return;
            SavePreferences(_preferences with { SleepPreventionMode = value });
            RefreshSleepPrevention();
        }
    }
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
    public bool Hdr10Enabled
    {
        get => _preferences.Hdr10Enabled;
        set
        {
            if (Hdr10Enabled == value) return;
            SavePreferences(_preferences with { Hdr10Enabled = value });
        }
    }
    public bool SetupChecklistDismissed => _preferences.SetupChecklistDismissed;
    public void DismissSetupChecklist()
    {
        if (SetupChecklistDismissed) return;
        SavePreferences(_preferences with { SetupChecklistDismissed = true });
    }
    public string StreamPreset => _preferences.StreamPreset;
    public string PreferredCodec
    {
        get => _preferences.PreferredCodec;
        set => SavePreferences(_preferences with { PreferredCodec = value });
    }
    public int TargetFps => _preferences.TargetFps;
    public long LastUpdateCheckUnixMs => _preferences.LastUpdateCheckUnixMs;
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
        _sleepAssertion = new WindowsSleepAssertion(Diagnostics);
        RefreshSleepPrevention();
    }

    public void SetActiveSessions(bool hasActiveSession)
    {
        if (_hasActiveSession == hasActiveSession) return;
        _hasActiveSession = hasActiveSession;
        RefreshSleepPrevention();
    }

    public void RefreshSleepPrevention()
    {
        if (!_closing) _sleepAssertion.Update(SleepPreventionMode, _hasActiveSession);
    }

    private Task SavePreferences(WinUiPreferences next, Action? apply = null) =>
        UpdatePreferences(_ => next, apply);

    private Task UpdatePreferences(Func<WinUiPreferences, WinUiPreferences> transform, Action? apply = null)
    {
        lock (_prefsGate)
        {
            var next = transform(_preferences);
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

    public string? GetWakeOnLanMac(string deviceId) =>
        !string.IsNullOrWhiteSpace(deviceId) &&
        _preferences.DeviceWakeOnLanMacs.TryGetValue(deviceId, out var mac) &&
        WakeOnLanAddress.Normalize(mac) is { } normalized
            ? normalized
            : null;

    public bool SetWakeOnLanMac(string deviceId, string? rawMac)
    {
        if (string.IsNullOrWhiteSpace(deviceId)) return false;
        string trimmed = (rawMac ?? "").Trim();
        var nextMacs = new Dictionary<string, string>(_preferences.DeviceWakeOnLanMacs, StringComparer.Ordinal);
        if (trimmed.Length == 0)
        {
            if (!nextMacs.Remove(deviceId)) return true;
            SavePreferences(_preferences with { DeviceWakeOnLanMacs = nextMacs });
            return true;
        }
        if (WakeOnLanAddress.Normalize(trimmed) is not { } normalized) return false;
        if (nextMacs.TryGetValue(deviceId, out var existing) &&
            string.Equals(existing, normalized, StringComparison.Ordinal))
            return true;
        nextMacs[deviceId] = normalized;
        SavePreferences(_preferences with { DeviceWakeOnLanMacs = nextMacs });
        return true;
    }

    public Task SendWakeOnLanAsync(string deviceId, string? broadcastIp = null, ushort port = 9)
    {
        string mac = GetWakeOnLanMac(deviceId)
            ?? throw new KfrRdBridgeException("请先为该设备配置 MAC 地址后再发送远程唤醒。");
        return Task.Run(() => RustDesk.SendWakeOnLan(mac, broadcastIp, port));
    }

    internal Task<AppUpdateCheckResult?> CheckForUpdatesIfDueAsync(CancellationToken cancellationToken = default) =>
        AppUpdateChecker.CheckAutoIfDueAsync(
            LastUpdateCheckUnixMs,
            unixMs => UpdatePreferences(prefs => prefs with { LastUpdateCheckUnixMs = unixMs }),
            cancellationToken);

    internal Task<AppUpdateCheckResult> CheckForUpdatesManualAsync(CancellationToken cancellationToken = default) =>
        AppUpdateChecker.CheckForUpdatesAsync(
            unixMs => UpdatePreferences(prefs => prefs with { LastUpdateCheckUnixMs = unixMs }),
            cancellationToken);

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
        _closing = true;
        await _pendingSave;
        await Task.Run(Dispose);
    }

    public void Dispose()
    {
        _sleepAssertion.Dispose();
        RustDesk.Dispose();
    }
}

internal sealed class WindowsSleepAssertion : IDisposable
{
    private const uint EsContinuous = 0x80000000;
    private const uint EsSystemRequired = 0x00000001;
    private const byte AcConnected = 1;
    private readonly BlockingCollection<(SleepPreventionMode Mode, bool HasSession)> _updates = new();
    private readonly WindowsDiagnosticsManager _diagnostics;
    private readonly Thread _worker;

    internal WindowsSleepAssertion(WindowsDiagnosticsManager diagnostics)
    {
        _diagnostics = diagnostics;
        _worker = new Thread(Run) { IsBackground = true, Name = "KenFutRemote power" };
        _worker.Start();
    }

    internal void Update(SleepPreventionMode mode, bool hasSession) => _updates.Add((mode, hasSession));

    private void Run()
    {
        // Windows 将唤醒请求与调用线程绑定，设置和释放都在这里执行。
        bool held = false;
        foreach (var (mode, hasSession) in _updates.GetConsumingEnumerable())
        {
            bool required = mode switch
            {
                SleepPreventionMode.Off => hasSession,
                SleepPreventionMode.Always => true,
                SleepPreventionMode.AcPowerOnly => IsOnAcPower(),
                _ => false,
            };
            if (held != required && SetAssertion(required)) held = required;
        }
        if (held) SetAssertion(false);
    }

    private bool IsOnAcPower()
    {
        if (GetSystemPowerStatus(out var status)) return status.AcLineStatus == AcConnected;
        _diagnostics.Log("WARN", "power", $"无法读取当前电源（{Marshal.GetLastWin32Error()}）。");
        return false;
    }

    private bool SetAssertion(bool required)
    {
        if (SetThreadExecutionState(EsContinuous | (required ? EsSystemRequired : 0u)) != 0) return true;
        _diagnostics.Log("WARN", "power", required ? "无法防止本机休眠。" : "无法释放休眠限制。");
        return false;
    }

    public void Dispose()
    {
        _updates.CompleteAdding();
        _worker.Join();
        _updates.Dispose();
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct SystemPowerStatus
    {
        public byte AcLineStatus;
        public byte BatteryFlag;
        public byte BatteryLifePercent;
        public byte SystemStatusFlag;
        public uint BatteryLifeTime;
        public uint BatteryFullLifeTime;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetSystemPowerStatus(out SystemPowerStatus status);

    [DllImport("kernel32.dll")]
    private static extern uint SetThreadExecutionState(uint flags);
}
