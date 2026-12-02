// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Opt-in structured diagnostics, rotating JSONL file logger (OFF by default),
// real DXGI/D3D11VA/QSV hardware profile snapshot, and 1-click redacted diagnostic bundle exporter
// matching macOS `MacDiagnosticsManager.swift` (`schemaVersion: 1`).

using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;
using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Diagnostics;

public sealed record WindowsCodecDiagnostic(
    string CodecName,
    bool HardwareEncode,
    bool HardwareDecode,
    string EncoderName,
    string DecoderName);

public sealed record WindowsHardwareProfileSnapshot(
    string CapturedAtISO8601,
    string OsVersion,
    int CpuCores,
    double MemoryGiB,
    double ProcessWorkingSetMiB,
    string GpuName,
    string GpuVendor,
    uint GpuVendorId,
    uint GpuDeviceId,
    string GpuAdapterLuid,
    double GpuDedicatedVramGiB,
    bool D3D11HardwareDeviceOk,
    string D3D11FeatureLevel,
    bool DirectFlipAllowTearing,
    int D3D11VideoDecoderProfileCount,
    string PrimaryDisplay,
    IReadOnlyList<WindowsCodecDiagnostic> Codecs,
    bool RustCoreLoaded,
    uint RustCoreAbiVersion,
    string? RustClientPolicyRule,
    ushort RustClientMaxFps,
    IReadOnlyList<string> RustClientDisabledCodecs,
    string? RustHostPolicyRule,
    ushort RustHostMaxFps,
    IReadOnlyList<string> RustHostDisabledCodecs);

public sealed record WindowsPerfSampleRecord(
    string TimestampISO8601,
    double RenderFps,
    double CaptureFps,
    double RenderMs,
    double CaptureMs,
    int Width,
    int Height,
    string PixelFormat,
    string JankCause,
    double FootprintMiB);

public sealed record WindowsDiagnosticLogEntry(
    string Id,
    string TimestampISO8601,
    string Level,
    string Category,
    string Message);

internal sealed record ExportedWindowsDiagnosticBundle(
    int SchemaVersion,
    string Platform,
    string AppVersion,
    WindowsHardwareProfileSnapshot Hardware,
    IReadOnlyList<WindowsPerfSampleRecord> RecentPerfSamples,
    IReadOnlyList<WindowsDiagnosticLogEntry> RecentLogs);

internal sealed class DiagnosticsPrefsDto
{
    public bool VerboseLoggingEnabled { get; set; }
    public bool PerfRecordingEnabled { get; set; }
}

public sealed partial class WindowsDiagnosticsManager
{
    private const int MaxRingLogs = 250;
    private const int MaxPerfSamples = 240;
    private const long MaxLogFileBytes = 4L * 1024 * 1024; // 4 MiB × 3 files

    private static readonly JsonSerializerOptions JsonPretty = new()
    {
        WriteIndented = true,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    private static readonly JsonSerializerOptions JsonCompact = new()
    {
        WriteIndented = false,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    private readonly object _ringLock = new();
    private readonly object _fileIoLock = new();
    private readonly List<WindowsDiagnosticLogEntry> _recentLogs = [];
    private readonly List<WindowsPerfSampleRecord> _recentPerfSamples = [];
    private readonly string _prefsPath;

    private bool _verboseLoggingEnabled;
    private bool _perfRecordingEnabled;

    public string AppDataDirectory { get; }
    public string LogDirectory { get; }
    public string ActiveLogFilePath => Path.Combine(LogDirectory, "kfr-windows.jsonl");
    public WindowsHardwareProfileSnapshot? HardwareProfile { get; private set; }
    public string? LastExportedPath { get; private set; }

    /// <summary>
    /// Manual opt-in toggle (OFF by default so normal streaming pays zero disk I/O or CPU cost).
    /// </summary>
    public bool VerboseLoggingEnabled
    {
        get => _verboseLoggingEnabled;
        set
        {
            if (_verboseLoggingEnabled == value) return;
            _verboseLoggingEnabled = value;
            SavePrefs();
            if (value)
            {
                Log("INFO", "diagnostics", "用户已手动开启详细诊断日志记录（4 MiB × 3 滚动 JSONL）", rustCore: null);
            }
        }
    }

    /// <summary>
    /// Manual opt-in toggle for 2Hz stream performance telemetry recording (OFF by default).
    /// </summary>
    public bool PerfRecordingEnabled
    {
        get => _perfRecordingEnabled;
        set
        {
            if (_perfRecordingEnabled == value) return;
            _perfRecordingEnabled = value;
            SavePrefs();
            if (value)
            {
                Log("INFO", "perf", "用户已手动开启串流性能指标记录（2Hz 低频采样）", rustCore: null);
            }
        }
    }

    public WindowsDiagnosticsManager(string? baseDirectoryOverride = null)
    {
        AppDataDirectory = baseDirectoryOverride
            ?? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "KenFutRemote");
        LogDirectory = Path.Combine(AppDataDirectory, "Logs");
        _prefsPath = Path.Combine(AppDataDirectory, "diagnostics-prefs.json");
        LoadPrefs();
    }

    public IReadOnlyList<WindowsDiagnosticLogEntry> GetRecentLogs()
    {
        lock (_ringLock)
        {
            return _recentLogs.ToArray();
        }
    }

    public IReadOnlyList<WindowsPerfSampleRecord> GetRecentPerfSamples()
    {
        lock (_ringLock)
        {
            return _recentPerfSamples.ToArray();
        }
    }

    public WindowsHardwareProfileSnapshot RefreshHardwareProfile(
        GpuDiagnosticReport gpuReport,
        RustCoreControllerClient? rustCore)
    {
        string gpuName = gpuReport.PrimaryGpu?.Description ?? "Unknown GPU";
        var clientVerdict = rustCore?.EvaluateGpuPolicy("client", "windows", gpuName);
        var hostVerdict = rustCore?.EvaluateGpuPolicy("host", "windows", gpuName);

        var codecs = gpuReport.Codecs
            .Select(c => new WindowsCodecDiagnostic(
                c.CodecName, c.HardwareEncode, c.HardwareDecode, c.EncoderName, c.DecoderName))
            .ToArray();

        double memGiB = GC.GetGCMemoryInfo().TotalAvailableMemoryBytes / (1024.0 * 1024.0 * 1024.0);

        var snapshot = new WindowsHardwareProfileSnapshot(
            CapturedAtISO8601: DateTimeOffset.UtcNow.ToString("O", CultureInfo.InvariantCulture),
            OsVersion: Environment.OSVersion.VersionString,
            CpuCores: Environment.ProcessorCount,
            MemoryGiB: Math.Round(memGiB, 2),
            ProcessWorkingSetMiB: Math.Round(CurrentFootprintMiB(), 2),
            GpuName: gpuName,
            GpuVendor: gpuReport.PrimaryGpu?.VendorName ?? "Unknown",
            GpuVendorId: gpuReport.PrimaryGpu?.VendorId ?? 0,
            GpuDeviceId: gpuReport.PrimaryGpu?.DeviceId ?? 0,
            GpuAdapterLuid: gpuReport.PrimaryGpu?.AdapterLuidHex ?? "0x0000000000000000",
            GpuDedicatedVramGiB: Math.Round(gpuReport.PrimaryGpu?.DedicatedVramGb ?? 0, 2),
            D3D11HardwareDeviceOk: gpuReport.D3D11HardwareDeviceOk,
            D3D11FeatureLevel: gpuReport.D3D11FeatureLevel,
            DirectFlipAllowTearing: gpuReport.AllowTearingDirectFlipReady,
            D3D11VideoDecoderProfileCount: gpuReport.D3D11VideoDecoderProfileCount,
            PrimaryDisplay: gpuReport.PrimaryDisplay.DisplayLabel,
            Codecs: codecs,
            RustCoreLoaded: rustCore?.IsLoaded ?? false,
            RustCoreAbiVersion: rustCore?.CoreAbiVersion ?? 0,
            RustClientPolicyRule: clientVerdict?.MatchedRuleId,
            RustClientMaxFps: clientVerdict?.MaxFps ?? 240,
            RustClientDisabledCodecs: clientVerdict?.DisableCodecs ?? [],
            RustHostPolicyRule: hostVerdict?.MatchedRuleId,
            RustHostMaxFps: hostVerdict?.MaxFps ?? 240,
            RustHostDisabledCodecs: hostVerdict?.DisableCodecs ?? []);

        HardwareProfile = snapshot;
        return snapshot;
    }

    /// <summary>
    /// Always records ERROR/WARN in memory ring; writes rotating disk JSONL only when opted in.
    /// Secrets are ALWAYS redacted via Rust `kfr_core_diagnostics_redact_json` + local regex fallback.
    /// </summary>
    public void Log(string level, string category, string rawMessage, RustCoreControllerClient? rustCore)
    {
        bool isHighPriority = level is "ERROR" or "WARN";
        if (!_verboseLoggingEnabled && !isHighPriority) return;

        string sanitized = RedactSecrets(rawMessage, rustCore);
        var entry = new WindowsDiagnosticLogEntry(
            Guid.NewGuid().ToString("D"),
            DateTimeOffset.UtcNow.ToString("O", CultureInfo.InvariantCulture),
            level,
            category,
            sanitized);

        lock (_ringLock)
        {
            _recentLogs.Add(entry);
            if (_recentLogs.Count > MaxRingLogs)
            {
                _recentLogs.RemoveRange(0, _recentLogs.Count - MaxRingLogs);
            }
        }

        if (_verboseLoggingEnabled)
        {
            AppendRotatingJsonl(entry);
        }
    }

    public void RecordPerfSample(
        double renderFps,
        double captureFps,
        double renderMs,
        double captureMs,
        int width,
        int height,
        string pixelFormat,
        string jankCause)
    {
        if (!_perfRecordingEnabled) return;

        double ramMiB = Math.Round(CurrentFootprintMiB(), 2);
        var sample = new WindowsPerfSampleRecord(
            DateTimeOffset.UtcNow.ToString("O", CultureInfo.InvariantCulture),
            Math.Round(renderFps, 1),
            Math.Round(captureFps, 1),
            Math.Round(renderMs, 2),
            Math.Round(captureMs, 2),
            width,
            height,
            pixelFormat,
            jankCause,
            ramMiB);

        lock (_ringLock)
        {
            _recentPerfSamples.Add(sample);
            if (_recentPerfSamples.Count > MaxPerfSamples)
            {
                _recentPerfSamples.RemoveRange(0, _recentPerfSamples.Count - MaxPerfSamples);
            }
        }

        if (_verboseLoggingEnabled)
        {
            var logEntry = new WindowsDiagnosticLogEntry(
                Guid.NewGuid().ToString("D"),
                sample.TimestampISO8601,
                "PERF",
                "stream",
                string.Format(
                    CultureInfo.InvariantCulture,
                    "render={0:F1} capture={1:F1} renderMs={2:F2}ms captureMs={3:F2}ms {4}x{5} {6} cause={7} ram={8:F1}MiB",
                    renderFps, captureFps, renderMs, captureMs, width, height, pixelFormat, jankCause, ramMiB));
            AppendRotatingJsonl(logEntry);
        }
    }

    public void ClearInMemoryBuffers()
    {
        lock (_ringLock)
        {
            _recentLogs.Clear();
            _recentPerfSamples.Clear();
        }
    }

    /// <summary>
    /// Exports a single redacted JSON diagnostic bundle (`schemaVersion: 1`) atomically.
    /// </summary>
    public string ExportDiagnosticBundle(
        GpuDiagnosticReport gpuReport,
        RustCoreControllerClient? rustCore)
    {
        var hw = RefreshHardwareProfile(gpuReport, rustCore);
        Directory.CreateDirectory(LogDirectory);

        string filename = $"kfr-diagnostic-{DateTime.Now:yyyyMMdd-HHmmss}.json";
        string outPath = Path.Combine(LogDirectory, filename);
        string tmpPath = outPath + ".tmp";

        // Sanitize all log entries BEFORE serialization so JSON structure/escaping can never be corrupted
        var sanitizedLogs = GetRecentLogs()
            .Select(l => l with { Message = RedactSecrets(l.Message, rustCore) })
            .ToArray();

        var bundle = new ExportedWindowsDiagnosticBundle(
            SchemaVersion: 1,
            Platform: "windows",
            AppVersion: typeof(WindowsDiagnosticsManager).Assembly.GetName().Version?.ToString(3) ?? "0.1.0",
            Hardware: hw,
            RecentPerfSamples: GetRecentPerfSamples(),
            RecentLogs: sanitizedLogs);

        string json = JsonSerializer.Serialize(bundle, JsonPretty);

        // Pass serialized JSON through Rust's JSON-aware redactor (never apply raw text regexes over JSON!)
        string finalJson = json;
        if (rustCore?.RedactDiagnostics(json) is string rustRedacted)
        {
            using var parsed = JsonDocument.Parse(rustRedacted);
            finalJson = JsonSerializer.Serialize(parsed.RootElement, JsonPretty);
        }

        lock (_fileIoLock)
        {
            File.WriteAllText(tmpPath, finalJson, new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
            File.Move(tmpPath, outPath, overwrite: true);
        }

        LastExportedPath = outPath;
        return outPath;
    }

    public static string RedactSecrets(string input, RustCoreControllerClient? rustCore = null)
    {
        if (string.IsNullOrEmpty(input)) return input;

        string text = rustCore?.RedactDiagnostics(input) ?? input;
        // Defense-in-depth fallback regex matching macOS MacDiagnosticsManager.redactSecrets
        text = BearerRegex().Replace(text, "$1<REDACTED>");
        text = Argon2Regex().Replace(text, "<REDACTED_ARGON2ID>");
        text = QuotedSecretDoubleRegex().Replace(text, "$1\"<REDACTED>\"");
        text = QuotedSecretSingleRegex().Replace(text, "$1'<REDACTED>'");
        text = BareSecretRegex().Replace(text, "$1<REDACTED>");
        return text;
    }

    private void AppendRotatingJsonl(WindowsDiagnosticLogEntry entry)
    {
        string line = JsonSerializer.Serialize(entry, JsonCompact) + "\n";
        ThreadPool.QueueUserWorkItem(_ =>
        {
            lock (_fileIoLock)
            {
                try
                {
                    Directory.CreateDirectory(LogDirectory);
                    string active = ActiveLogFilePath;
                    if (File.Exists(active) && new FileInfo(active).Length >= MaxLogFileBytes)
                    {
                        string old2 = Path.Combine(LogDirectory, "kfr-windows.2.jsonl");
                        string old1 = Path.Combine(LogDirectory, "kfr-windows.1.jsonl");
                        if (File.Exists(old2)) File.Delete(old2);
                        if (File.Exists(old1)) File.Move(old1, old2, overwrite: true);
                        File.Move(active, old1, overwrite: true);
                    }
                    File.AppendAllText(active, line, new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
                }
                catch
                {
                    // Never crash UI or streaming threads due to disk log errors
                }
            }
        });
    }

    private void LoadPrefs()
    {
        try
        {
            if (!File.Exists(_prefsPath)) return;
            string json = File.ReadAllText(_prefsPath, Encoding.UTF8);
            var dto = JsonSerializer.Deserialize<DiagnosticsPrefsDto>(json);
            if (dto is not null)
            {
                _verboseLoggingEnabled = dto.VerboseLoggingEnabled;
                _perfRecordingEnabled = dto.PerfRecordingEnabled;
            }
        }
        catch
        {
            _verboseLoggingEnabled = false;
            _perfRecordingEnabled = false;
        }
    }

    private void SavePrefs()
    {
        lock (_fileIoLock)
        {
            try
            {
                Directory.CreateDirectory(AppDataDirectory);
                string tmp = _prefsPath + ".tmp";
                var dto = new DiagnosticsPrefsDto
                {
                    VerboseLoggingEnabled = _verboseLoggingEnabled,
                    PerfRecordingEnabled = _perfRecordingEnabled,
                };
                File.WriteAllText(tmp, JsonSerializer.Serialize(dto, JsonPretty), new UTF8Encoding(false));
                File.Move(tmp, _prefsPath, overwrite: true);
            }
            catch
            {
                // Ignore persistence errors
            }
        }
    }

    private static double CurrentFootprintMiB()
    {
        try
        {
            using var proc = Process.GetCurrentProcess();
            return proc.WorkingSet64 / (1024.0 * 1024.0);
        }
        catch
        {
            return 0;
        }
    }

    [GeneratedRegex(@"(?i)(bearer\s+)[A-Za-z0-9._\-~+/=]+")]
    private static partial Regex BearerRegex();

    [GeneratedRegex(@"\$argon2id\$[^\s""']+")]
    private static partial Regex Argon2Regex();

    [GeneratedRegex(@"(?i)(""?(?:passcode|password|admin_token|ticket_id|token|otp|secret)""?\s*[:=]\s*)""[^""]*""")]
    private static partial Regex QuotedSecretDoubleRegex();

    [GeneratedRegex(@"(?i)(""?(?:passcode|password|admin_token|ticket_id|token|otp|secret)""?\s*[:=]\s*)'[^']*'")]
    private static partial Regex QuotedSecretSingleRegex();

    [GeneratedRegex(@"(?i)(""?(?:passcode|password|admin_token|ticket_id|token|otp|secret)""?\s*[:=]\s*)[^\s""',;}\]]+")]
    private static partial Regex BareSecretRegex();
}
