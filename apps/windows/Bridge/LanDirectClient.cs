// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Decentralized UDP :52888 LAN Direct IP QUIC/TLS 1.3 SPKI TOFU bootstrap client
// invoking bundled `kfrd.exe` with passcode strictly in environment (`KFR_LAN_DIRECT_PASSCODE`), never in argv.

using System.Diagnostics;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace KenFutRemote.WinUI.Bridge;

public sealed class LanBootstrapResponseDto
{
    [JsonPropertyName("accepted")] public bool Accepted { get; set; }
    [JsonPropertyName("host_display_name")] public string HostDisplayName { get; set; } = "";
    [JsonPropertyName("host_platform")] public string HostPlatform { get; set; } = "windows";
    [JsonPropertyName("gamestream_port")] public ushort GameStreamPort { get; set; }
    [JsonPropertyName("spki_sha256_hex")] public string SpkiSha256Hex { get; set; } = "";
    [JsonPropertyName("session_id")] public string? SessionId { get; set; }
    [JsonPropertyName("reason")] public string? Reason { get; set; }
}

public sealed record LanBootstrapResult(
    bool Ok,
    LanBootstrapResponseDto? Response,
    string? ErrorMessage,
    bool IsSpkiMismatch);

public sealed class AssistPrefsDto
{
    public string LocalAssistId { get; set; } = "";
    public string CustomCode { get; set; } = "";
}

public sealed class LanDirectClient
{
    private static readonly JsonSerializerOptions JsonPretty = new() { WriteIndented = true };

    private readonly object _storeLock = new();
    private readonly string _appDataDir;
    private readonly string _pinStorePath;
    private readonly string _assistPrefsPath;

    public string PinStorePath => _pinStorePath;

    public LanDirectClient(string? baseDirectoryOverride = null)
    {
        _appDataDir = baseDirectoryOverride
            ?? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "KenFutRemote");
        _pinStorePath = Path.Combine(_appDataDir, "lan-direct-pins.json");
        _assistPrefsPath = Path.Combine(_appDataDir, "assist-prefs.json");
    }

    public static string NormalizeEndpointKey(string rawAddress)
    {
        string trimmed = rawAddress.Trim();
        if (string.IsNullOrEmpty(trimmed)) return "";

        if (IPEndPoint.TryParse(trimmed, out var ep))
        {
            int port = ep.Port > 0 ? ep.Port : 52888;
            return ep.Address.AddressFamily == System.Net.Sockets.AddressFamily.InterNetworkV6
                ? $"[{ep.Address}]:{port}"
                : $"{ep.Address}:{port}";
        }
        if (IPAddress.TryParse(trimmed, out var ip))
        {
            return ip.AddressFamily == System.Net.Sockets.AddressFamily.InterNetworkV6
                ? $"[{ip}]:52888"
                : $"{ip}:52888";
        }
        return trimmed.Contains(':') ? trimmed : $"{trimmed}:52888";
    }

    public static string ExtractHostPart(string rawAddress)
    {
        string normalized = NormalizeEndpointKey(rawAddress);
        if (IPEndPoint.TryParse(normalized, out var ep))
        {
            return ep.Address.ToString();
        }
        int idx = normalized.LastIndexOf(':');
        return idx > 0 ? normalized[..idx] : normalized;
    }

    public static bool IsValidSixDigitCode(string? code) =>
        code is { Length: 6 } && code.All(c => c is >= '0' and <= '9');

    public static string GenerateSixDigitCode()
    {
        int n = RandomNumberGenerator.GetInt32(0, 1_000_000);
        return n.ToString("D6");
    }

    public (string AssistId, string CustomCode) LoadOrCreateAssistPrefs()
    {
        lock (_storeLock)
        {
            try
            {
                if (File.Exists(_assistPrefsPath))
                {
                    var dto = JsonSerializer.Deserialize<AssistPrefsDto>(File.ReadAllText(_assistPrefsPath, Encoding.UTF8));
                    if (dto is not null && dto.LocalAssistId.Length == 9 && dto.LocalAssistId.All(char.IsAsciiDigit))
                    {
                        return (dto.LocalAssistId, dto.CustomCode ?? "");
                    }
                }
            }
            catch
            {
                // Fall through to generate fresh Assist ID
            }

            string id = RandomNumberGenerator.GetInt32(100_000_000, 1_000_000_000).ToString("D9");
            SaveAssistPrefsLocked(id, "");
            return (id, "");
        }
    }

    public void SaveCustomCode(string assistId, string customCode)
    {
        lock (_storeLock)
        {
            SaveAssistPrefsLocked(assistId, customCode);
        }
    }

    private void SaveAssistPrefsLocked(string assistId, string customCode)
    {
        try
        {
            Directory.CreateDirectory(_appDataDir);
            string tmp = _assistPrefsPath + ".tmp";
            var dto = new AssistPrefsDto { LocalAssistId = assistId, CustomCode = customCode };
            File.WriteAllText(tmp, JsonSerializer.Serialize(dto, JsonPretty), new UTF8Encoding(false));
            File.Move(tmp, _assistPrefsPath, overwrite: true);
        }
        catch
        {
            // Ignore persistence errors
        }
    }

    public IReadOnlyDictionary<string, string> ListAllStoredPins()
    {
        lock (_storeLock)
        {
            try
            {
                return ReadPinMapStrictLocked();
            }
            catch
            {
                return new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            }
        }
    }

    public bool TryLoadStoredPin(string endpoint, out string? pin, out string? readError)
    {
        pin = null;
        readError = null;
        string key = NormalizeEndpointKey(endpoint);
        if (string.IsNullOrEmpty(key)) return true;
        lock (_storeLock)
        {
            try
            {
                var map = ReadPinMapStrictLocked();
                map.TryGetValue(key, out pin);
                return true;
            }
            catch (Exception ex)
            {
                readError = $"TOFU 指纹库不可读（{_pinStorePath}）：{ex.Message}";
                return false;
            }
        }
    }

    public string? LoadStoredPin(string endpoint)
    {
        return TryLoadStoredPin(endpoint, out string? pin, out _) ? pin : null;
    }

    public void SaveStoredPin(string endpoint, string spkiHex)
    {
        string key = NormalizeEndpointKey(endpoint);
        if (string.IsNullOrEmpty(key) || string.IsNullOrWhiteSpace(spkiHex)) return;
        lock (_storeLock)
        {
            var map = ReadPinMapStrictLocked();
            map[key] = spkiHex.Trim().ToLowerInvariant();
            WritePinMapLocked(map);
        }
    }

    public void ClearStoredPin(string endpoint)
    {
        string key = NormalizeEndpointKey(endpoint);
        if (string.IsNullOrEmpty(key)) return;
        lock (_storeLock)
        {
            var map = ReadPinMapStrictLocked();
            if (map.Remove(key))
            {
                WritePinMapLocked(map);
            }
        }
    }

    /// <summary>
    /// Opens the pin store directly so access/permission errors are never misclassified as missing.
    /// Treats only FileNotFoundException / DirectoryNotFoundException as first-use empty map,
    /// and validates every stored fingerprint is a 64-character hex SHA-256 string.
    /// </summary>
    private Dictionary<string, string> ReadPinMapStrictLocked()
    {
        string raw;
        try
        {
            raw = File.ReadAllText(_pinStorePath, Encoding.UTF8);
        }
        catch (FileNotFoundException)
        {
            return new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        }
        catch (DirectoryNotFoundException)
        {
            return new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        }

        var map = JsonSerializer.Deserialize<Dictionary<string, string?>>(raw)
            ?? throw new InvalidDataException("TOFU pin store JSON root is null.");

        var validated = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var (endpoint, pin) in map)
        {
            if (string.IsNullOrWhiteSpace(endpoint) || !IsValidSpkiHex(pin))
            {
                throw new InvalidDataException($"TOFU pin store contains an invalid fingerprint entry for '{endpoint}'.");
            }
            validated[endpoint] = pin!.Trim().ToLowerInvariant();
        }
        return validated;
    }

    private static bool IsValidSpkiHex(string? value)
    {
        if (string.IsNullOrWhiteSpace(value)) return false;
        string trimmed = value.Trim();
        return trimmed.Length == 64 && trimmed.All(Uri.IsHexDigit);
    }

    private void WritePinMapLocked(Dictionary<string, string> map)
    {
        Directory.CreateDirectory(_appDataDir);
        string tmp = _pinStorePath + ".tmp";
        File.WriteAllText(tmp, JsonSerializer.Serialize(map, JsonPretty), new UTF8Encoding(false));
        File.Move(tmp, _pinStorePath, overwrite: true);
    }

    public static string? LocateKfrdBinary()
    {
        var searchRoots = new List<string>();
        if (!string.IsNullOrEmpty(AppContext.BaseDirectory))
        {
            searchRoots.Add(AppContext.BaseDirectory);
        }
        string? asmDir = Path.GetDirectoryName(typeof(LanDirectClient).Assembly.Location);
        if (!string.IsNullOrEmpty(asmDir) && !searchRoots.Contains(asmDir, StringComparer.OrdinalIgnoreCase))
        {
            searchRoots.Add(asmDir);
        }

        var candidates = new List<string>();
        foreach (string root in searchRoots)
        {
            candidates.Add(Path.Combine(root, "kfrd.exe"));
            var dir = new DirectoryInfo(root);
            for (int i = 0; i < 8 && dir is not null; i++)
            {
                candidates.Add(Path.Combine(dir.FullName, "target", "release", "kfrd.exe"));
                candidates.Add(Path.Combine(dir.FullName, "target", "debug", "kfrd.exe"));
                dir = dir.Parent;
            }
        }

        return candidates.FirstOrDefault(File.Exists);
    }

    public async Task<LanBootstrapResult> ConnectAsync(
        string endpoint,
        string passcode,
        CancellationToken ct = default)
    {
        string trimmedEndpoint = endpoint.Trim();
        string trimmedCode = passcode.Trim();

        if (string.IsNullOrEmpty(trimmedEndpoint))
        {
            return new LanBootstrapResult(false, null, "请输入目标主机 IP（如 192.168.1.20:52888）。", false);
        }
        if (!IsValidSixDigitCode(trimmedCode))
        {
            return new LanBootstrapResult(false, null, "验证码必须为 6 位纯数字。", false);
        }

        string? kfrdPath = LocateKfrdBinary();
        if (kfrdPath is null)
        {
            return new LanBootstrapResult(
                false,
                null,
                "未找到 kfrd.exe 守护进程二进制，请先执行 `cargo build --release -p kfr-daemon --bin kfrd`。",
                false);
        }

        string normalizedKey = NormalizeEndpointKey(trimmedEndpoint);
        if (!TryLoadStoredPin(normalizedKey, out string? storedPin, out string? pinReadError))
        {
            return new LanBootstrapResult(
                false,
                null,
                $"安全中止：{pinReadError}。在修复或清理损坏的指纹文件前，已阻止发送验证码以避免绕过既有 TOFU 校验。",
                false);
        }

        var psi = new ProcessStartInfo
        {
            FileName = kfrdPath,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };
        psi.ArgumentList.Add("--lan-direct-connect");
        psi.ArgumentList.Add(trimmedEndpoint);
        psi.ArgumentList.Add("--platform");
        psi.ArgumentList.Add("windows");
        if (!string.IsNullOrEmpty(storedPin))
        {
            psi.ArgumentList.Add("--lan-direct-pin");
            psi.ArgumentList.Add(storedPin);
        }

        // Security invariant: pass 6-digit passcode strictly via environment variable, never in argv!
        psi.Environment["KFR_LAN_DIRECT_PASSCODE"] = trimmedCode;

        using var process = new Process { StartInfo = psi };
        try
        {
            if (!process.Start())
            {
                return new LanBootstrapResult(false, null, "无法启动 kfrd.exe 进程。", false);
            }
        }
        catch (Exception ex)
        {
            return new LanBootstrapResult(false, null, $"启动 kfrd.exe 失败：{ex.Message}", false);
        }

        using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeoutCts.CancelAfter(TimeSpan.FromSeconds(10));

        Task<string> stdoutTask = process.StandardOutput.ReadToEndAsync(timeoutCts.Token);
        Task<string> stderrTask = process.StandardError.ReadToEndAsync(timeoutCts.Token);

        try
        {
            await process.WaitForExitAsync(timeoutCts.Token);
        }
        catch (OperationCanceledException)
        {
            try { process.Kill(entireProcessTree: true); } catch { }
            return new LanBootstrapResult(false, null, "局域网直连引导超时（10 秒），请确认目标主机 :52888 UDP 端口可达且防火墙已放行。", false);
        }

        string stdout = (await stdoutTask).Trim();
        string stderr = (await stderrTask).Trim();

        if (process.ExitCode != 0)
        {
            string msg = string.IsNullOrEmpty(stderr) ? $"kfrd.exe 退出码 {process.ExitCode}" : stderr;
            bool isMismatch = msg.Contains("SPKI mismatch", StringComparison.OrdinalIgnoreCase)
                || msg.Contains("fingerprint", StringComparison.OrdinalIgnoreCase)
                || msg.Contains("pin", StringComparison.OrdinalIgnoreCase) && msg.Contains("mismatch", StringComparison.OrdinalIgnoreCase);
            return new LanBootstrapResult(false, null, msg, isMismatch);
        }

        try
        {
            var dto = JsonSerializer.Deserialize<LanBootstrapResponseDto>(stdout);
            if (dto is null)
            {
                return new LanBootstrapResult(false, null, "无法解析 kfrd.exe 返回的引导响应。", false);
            }

            // Persist TLS-verified SPKI fingerprint even when passcode is rejected (matching kfrd --lan-direct-pin-store),
            // so subsequent retries detect any certificate change between attempts.
            if (IsValidSpkiHex(dto.SpkiSha256Hex))
            {
                SaveStoredPin(normalizedKey, dto.SpkiSha256Hex);
            }

            return new LanBootstrapResult(true, dto, null, false);
        }
        catch (Exception ex)
        {
            return new LanBootstrapResult(false, null, $"解析引导 JSON 失败：{ex.Message}", false);
        }
    }
}
