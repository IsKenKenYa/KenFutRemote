// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Atomic JSON persistence for user language, stream settings, incoming-assist preference,
// passcode policy, and saved LAN devices across app restarts and rebuilds
// (Windows counterpart to apps/macos/Sources/KenFutRemoteMac/Models/AppPreferencesStore.swift).

using System.Text;
using System.Text.Json;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Localization;

namespace KenFutRemote.WinUI.Models;

public sealed class SavedLanDeviceDto
{
    public string Id { get; set; } = "";
    public string DisplayName { get; set; } = "";
    public string Platform { get; set; } = "macos";
    public string HostIp { get; set; } = "";
    public ushort MediaPort { get; set; } = 52889;
    public string SpkiPin { get; set; } = "";
}

public sealed class WindowsAppPreferencesDto
{
    public string Language { get; set; } = AppStrings.ZhCn;
    public int CodecIndex { get; set; } = (int)VideoCodec.Hevc;
    public int TargetFps { get; set; } = 120;
    public int BitrateKbps { get; set; } = 24_000;
    public string ServerUrl { get; set; } = "http://127.0.0.1:4432";
    public bool IncomingAssistEnabled { get; set; }
    public int PasscodePolicyIndex { get; set; } = 2; // Both
    public string LastLanTargetAddress { get; set; } = "192.168.5.9:52888";
    public List<SavedLanDeviceDto> SavedLanDevices { get; set; } = [];
}

public sealed class WindowsPreferencesStore
{
    private static readonly JsonSerializerOptions JsonPretty = new() { WriteIndented = true };
    private readonly object _lock = new();
    private readonly string _prefsPath;

    public WindowsAppPreferencesDto Data { get; private set; }

    public WindowsPreferencesStore(string? baseDirectoryOverride = null)
    {
        string dir = baseDirectoryOverride
            ?? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "KenFutRemote");
        _prefsPath = Path.Combine(dir, "app-preferences.json");
        Data = Load();
    }

    public void Save()
    {
        lock (_lock)
        {
            try
            {
                string? dir = Path.GetDirectoryName(_prefsPath);
                if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                string tmp = _prefsPath + ".tmp";
                File.WriteAllText(tmp, JsonSerializer.Serialize(Data, JsonPretty), new UTF8Encoding(false));
                File.Move(tmp, _prefsPath, overwrite: true);
            }
            catch
            {
                // Best-effort UI preference persistence
            }
        }
    }

    public void UpsertLanDevice(DeviceItem device, string hostIp, string spkiPin)
    {
        lock (_lock)
        {
            Data.SavedLanDevices.RemoveAll(d => string.Equals(d.Id, device.Id, StringComparison.Ordinal));
            Data.SavedLanDevices.Add(new SavedLanDeviceDto
            {
                Id = device.Id,
                DisplayName = device.DisplayName,
                Platform = device.Platform.ToString().ToLowerInvariant(),
                HostIp = hostIp,
                MediaPort = 52889,
                SpkiPin = spkiPin,
            });
        }
        Save();
    }

    public void RemoveLanDevice(string deviceId)
    {
        lock (_lock)
        {
            if (Data.SavedLanDevices.RemoveAll(d => string.Equals(d.Id, deviceId, StringComparison.Ordinal)) > 0)
            {
                Save();
            }
        }
    }

    public List<DeviceItem> RestoreLanDevices()
    {
        var list = new List<DeviceItem>();
        foreach (var dto in Data.SavedLanDevices)
        {
            if (string.IsNullOrWhiteSpace(dto.Id) || string.IsNullOrWhiteSpace(dto.HostIp)) continue;
            var plat = dto.Platform.ToLowerInvariant() switch
            {
                "macos" => DevicePlatform.Macos,
                "windows" => DevicePlatform.Windows,
                "linux" => DevicePlatform.Linux,
                "ios" => DevicePlatform.Ios,
                "android" => DevicePlatform.Android,
                _ => DevicePlatform.Macos,
            };
            list.Add(new DeviceItem
            {
                Id = dto.Id,
                DisplayName = string.IsNullOrWhiteSpace(dto.DisplayName) ? dto.HostIp : dto.DisplayName,
                Platform = plat,
                IsOnline = true,
                Route = ConnectionRoute.L1DirectUdp,
                ObservedAddress = $"{dto.HostIp}:{(dto.MediaPort > 0 ? dto.MediaPort : 52889)}",
                LanDirectSpkiPin = dto.SpkiPin,
                LanDirectSessionId = null, // Re-authorized seamlessly via 6-digit code on next connect
                ResolutionHint = AppStrings.T("stage.lan_ready_hint"),
            });
        }
        return list;
    }

    private WindowsAppPreferencesDto Load()
    {
        try
        {
            if (!File.Exists(_prefsPath)) return new WindowsAppPreferencesDto();
            string raw = File.ReadAllText(_prefsPath, Encoding.UTF8);
            return JsonSerializer.Deserialize<WindowsAppPreferencesDto>(raw) ?? new WindowsAppPreferencesDto();
        }
        catch
        {
            return new WindowsAppPreferencesDto();
        }
    }
}
