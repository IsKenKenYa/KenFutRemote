using System.Text.Json;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.Win32;

namespace KenFutRemote.WinUI.Bridge;

internal sealed record WinUiPreferences
{
    private const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string RunValue = "KenFutRemote";
    private static readonly string PreferencesPath = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "KenFutRemote", "winui-prefs.json");

    public ElementTheme AppTheme { get; init; } = ElementTheme.Default;
    public string StreamPreset { get; init; } = "auto";
    public int TargetFps { get; init; } = 0;
    public string PreferredCodec { get; init; } = "auto";
    public KeyboardMapping KeyboardMapping { get; init; } = new();
    public bool BlockLocalScreenOnControl { get; init; }
    public bool Hdr10Enabled { get; init; }
    public bool SetupChecklistDismissed { get; init; }
    public SleepPreventionMode SleepPreventionMode { get; init; } = SleepPreventionMode.Always;
    public bool VerboseLoggingEnabled { get; init; }
    public bool PerfRecordingEnabled { get; init; }
    public Dictionary<string, string> DeviceWakeOnLanMacs { get; init; } = new(StringComparer.Ordinal);
    public long LastUpdateCheckUnixMs { get; init; }

    internal static WinUiPreferences Load()
    {
        try
        {
            using var file = new FileStream(PreferencesPath, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete);
            return JsonSerializer.Deserialize<WinUiPreferences>(file, new JsonSerializerOptions { RespectNullableAnnotations = true })
                ?? throw new InvalidDataException("Windows 偏好设置为空。");
        }
        catch (Exception error) when (error is FileNotFoundException or DirectoryNotFoundException)
        {
            return new();
        }
    }

    internal void Save()
    {
        Directory.CreateDirectory(Path.GetDirectoryName(PreferencesPath)!);
        string temporary = $"{PreferencesPath}.{Guid.NewGuid():N}.tmp";
        try
        {
            using (var file = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                JsonSerializer.Serialize(file, this);
                file.Flush(flushToDisk: true);
            }
            File.Move(temporary, PreferencesPath, overwrite: true);
        }
        finally { File.Delete(temporary); }
    }

    internal static bool ReadAutoStart()
    {
        using var run = Registry.CurrentUser.OpenSubKey(RunKey);
        var value = (run?.GetValue(RunValue) as string)?.Trim();
        return value is not null && (string.Equals(value, StartupCommand(), StringComparison.OrdinalIgnoreCase) ||
            string.Equals(value, Environment.ProcessPath, StringComparison.OrdinalIgnoreCase));
    }

    internal static bool WriteAutoStart(bool enabled)
    {
        using var run = Registry.CurrentUser.OpenSubKey(RunKey, writable: true) ??
            (enabled ? Registry.CurrentUser.CreateSubKey(RunKey, writable: true) : null);
        if (enabled)
            (run ?? throw new IOException("无法打开开机启动注册表项。")).SetValue(RunValue, StartupCommand(), RegistryValueKind.String);
        else
            run?.DeleteValue(RunValue, throwOnMissingValue: false);
        return ReadAutoStart();
    }

    private static string StartupCommand() =>
        $"\"{Environment.ProcessPath ?? throw new IOException("无法读取当前应用路径。")}\"";
}
