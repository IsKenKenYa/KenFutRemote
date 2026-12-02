// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// OS-native Windows Named Pipe (`\\.\pipe\kfr-daemon`) length-prefixed JSON-RPC client
// and user-mode auto-managed `kfrd.exe` (:52888 LAN Direct IP listener) supervisor.

using System.Buffers.Binary;
using System.Diagnostics;
using System.IO.Pipes;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace KenFutRemote.WinUI.Bridge;

public sealed class DaemonIpcStatusDto
{
    [JsonPropertyName("running")] public bool Running { get; set; }
    [JsonPropertyName("pid")] public uint Pid { get; set; }
    [JsonPropertyName("platform")] public string Platform { get; set; } = "windows";
    [JsonPropertyName("bind_addr")] public string BindAddr { get; set; } = "";
    [JsonPropertyName("spki_sha256_hex")] public string SpkiSha256Hex { get; set; } = "";
    [JsonPropertyName("incoming_enabled")] public bool IncomingEnabled { get; set; }
    [JsonPropertyName("passcode_configured")] public bool PasscodeConfigured { get; set; }
    [JsonPropertyName("cert_path")] public string CertPath { get; set; } = "";
    [JsonPropertyName("key_path")] public string KeyPath { get; set; } = "";
}

public sealed class DaemonIpcResponseDto
{
    [JsonPropertyName("ok")] public bool Ok { get; set; }
    [JsonPropertyName("status")] public DaemonIpcStatusDto? Status { get; set; }
    [JsonPropertyName("error")] public string? Error { get; set; }
    [JsonPropertyName("authorized_sessions")] public List<string>? AuthorizedSessions { get; set; }
}

public sealed class DaemonIpcClient : IDisposable
{
    public const string DefaultPipeName = "kfr-daemon";
    private const int MaxFrameBytes = 64 * 1024;

    private readonly string _pipeName;
    private Process? _managedDaemonProcess;

    public bool OwnsDaemonProcess => _managedDaemonProcess is { HasExited: false };

    public DaemonIpcClient(string pipeName = DefaultPipeName)
    {
        _pipeName = pipeName;
    }

    public async Task<DaemonIpcResponseDto?> SendAsync(object requestPayload, int timeoutMs = 1500, CancellationToken ct = default)
    {
        using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeoutCts.CancelAfter(timeoutMs);

        try
        {
            using var pipe = new NamedPipeClientStream(".", _pipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
            await pipe.ConnectAsync(timeoutCts.Token);

            byte[] reqBytes = JsonSerializer.SerializeToUtf8Bytes(requestPayload);
            if (reqBytes.Length == 0 || reqBytes.Length > MaxFrameBytes)
            {
                return new DaemonIpcResponseDto { Ok = false, Error = "IPC payload out of bounds" };
            }

            byte[] lenPrefix = new byte[4];
            BinaryPrimitives.WriteUInt32BigEndian(lenPrefix, (uint)reqBytes.Length);
            await pipe.WriteAsync(lenPrefix, timeoutCts.Token);
            await pipe.WriteAsync(reqBytes, timeoutCts.Token);
            await pipe.FlushAsync(timeoutCts.Token);

            byte[] respLenBuf = new byte[4];
            await pipe.ReadExactlyAsync(respLenBuf, timeoutCts.Token);
            int respLen = checked((int)BinaryPrimitives.ReadUInt32BigEndian(respLenBuf));
            if (respLen <= 0 || respLen > MaxFrameBytes)
            {
                return new DaemonIpcResponseDto { Ok = false, Error = $"Invalid IPC reply length {respLen}" };
            }

            byte[] respBytes = new byte[respLen];
            await pipe.ReadExactlyAsync(respBytes, timeoutCts.Token);
            return JsonSerializer.Deserialize<DaemonIpcResponseDto>(respBytes);
        }
        catch (Exception ex) when (ex is OperationCanceledException or IOException or TimeoutException)
        {
            return null;
        }
    }

    public async Task<DaemonIpcStatusDto?> GetStatusAsync(CancellationToken ct = default)
    {
        var resp = await SendAsync(new { op = "status" }, 800, ct);
        return resp is { Ok: true } ? resp.Status : null;
    }

    public async Task<DaemonIpcResponseDto> SetPasscodeAsync(string sixDigitCode, CancellationToken ct = default)
    {
        if (!LanDirectClient.IsValidSixDigitCode(sixDigitCode))
        {
            return new DaemonIpcResponseDto { Ok = false, Error = "口令必须为 6 位纯数字" };
        }
        var resp = await SendAsync(new { op = "set_passcode", passcode = sixDigitCode }, 2500, ct);
        return resp ?? new DaemonIpcResponseDto { Ok = false, Error = "无法连接到本地 kfrd IPC 管道" };
    }

    public async Task<DaemonIpcResponseDto> SetIncomingEnabledAsync(bool enabled, CancellationToken ct = default)
    {
        var resp = await SendAsync(new { op = "set_incoming_enabled", enabled }, 1500, ct);
        return resp ?? new DaemonIpcResponseDto { Ok = false, Error = "无法连接到本地 kfrd IPC 管道" };
    }

    public async Task<IReadOnlyList<string>> PollAuthorizedSessionsAsync(CancellationToken ct = default)
    {
        var resp = await SendAsync(new { op = "poll_authorized_sessions" }, 1000, ct);
        return resp is { Ok: true, AuthorizedSessions: { Count: > 0 } list } ? list : [];
    }

    public async Task<bool> ShutdownAsync(CancellationToken ct = default)
    {
        var resp = await SendAsync(new { op = "shutdown" }, 1000, ct);
        return resp is { Ok: true };
    }

    /// <summary>
    /// Attaches to an already-running `kfrd.exe` via Named Pipe IPC, or automatically starts
    /// a user-mode `kfrd.exe` listening on `0.0.0.0:52888` with persistent auto-generated TLS identity.
    /// When `startIncomingDisabled` is true (default for app-managed mode), the listener does NOT
    /// accept remote connections until the user explicitly opts in via `SetIncomingEnabledAsync(true)`.
    /// </summary>
    public async Task<(DaemonIpcStatusDto? Status, string? Error)> EnsureListeningAsync(
        string initialPasscode,
        string bindAddress = "0.0.0.0:52888",
        bool startIncomingDisabled = true,
        CancellationToken ct = default)
    {
        // 1. Check if kfrd is already listening (e.g. Windows Service or previously launched daemon)
        var existing = await GetStatusAsync(ct);
        if (existing is { Running: true })
        {
            return (existing, null);
        }

        // 2. Spawn user-mode kfrd.exe automatically with zero manual cert setup
        string? kfrdPath = LanDirectClient.LocateKfrdBinary();
        if (kfrdPath is null)
        {
            return (null, "未找到 kfrd.exe，请先构建 kfr-daemon");
        }
        if (!LanDirectClient.IsValidSixDigitCode(initialPasscode))
        {
            return (null, "初始口令必须为 6 位纯数字");
        }

        var psi = new ProcessStartInfo
        {
            FileName = kfrdPath,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardError = true,
            RedirectStandardOutput = true,
        };
        psi.ArgumentList.Add("--lan-direct-bind");
        psi.ArgumentList.Add(bindAddress);
        psi.ArgumentList.Add("--skip-host-check");
        psi.ArgumentList.Add("--ipc-endpoint");
        psi.ArgumentList.Add($@"\\.\pipe\{_pipeName}");
        if (startIncomingDisabled)
        {
            psi.ArgumentList.Add("--lan-direct-start-disabled");
        }
        psi.Environment["KFR_LAN_DIRECT_PASSCODE"] = initialPasscode;

        try
        {
            _managedDaemonProcess = Process.Start(psi);
        }
        catch (Exception ex)
        {
            return (null, $"拉起 kfrd.exe 失败：{ex.Message}");
        }

        // Poll Named Pipe IPC until kfrd finishes auto-cert + Argon2id init (typically ~150-350ms)
        for (int attempt = 0; attempt < 25; attempt++)
        {
            await Task.Delay(120, ct);
            if (_managedDaemonProcess is { HasExited: true })
            {
                string err = "";
                try { err = await _managedDaemonProcess.StandardError.ReadToEndAsync(ct); } catch { }
                return (null, string.IsNullOrWhiteSpace(err) ? $"kfrd.exe 提前退出（code {_managedDaemonProcess.ExitCode}）" : err.Trim());
            }

            var status = await GetStatusAsync(ct);
            if (status is { Running: true })
            {
                return (status, null);
            }
        }

        return (null, "等待 kfrd.exe Named Pipe IPC 就绪超时");
    }

    /// <summary>
    /// Resolves the actual shareable LAN endpoint from the daemon's live BindAddr
    /// (replaces wildcard 0.0.0.0 / :: with the host's LAN IPv4 while preserving the real bound port).
    /// </summary>
    public static string ResolveShareEndpoint(DaemonIpcStatusDto? status)
    {
        string fallbackIp = GetLocalLanIpv4Addresses().FirstOrDefault() ?? "127.0.0.1";
        if (status is null || string.IsNullOrWhiteSpace(status.BindAddr))
        {
            return $"{fallbackIp}:52888";
        }
        if (IPEndPoint.TryParse(status.BindAddr, out var ep))
        {
            bool isWildcard = ep.Address.Equals(IPAddress.Any) || ep.Address.Equals(IPAddress.IPv6Any);
            string host = isWildcard ? fallbackIp : ep.Address.ToString();
            return ep.AddressFamily == AddressFamily.InterNetworkV6 && !isWildcard
                ? $"[{host}]:{ep.Port}"
                : $"{host}:{ep.Port}";
        }
        return status.BindAddr;
    }

    public static List<string> GetLocalLanIpv4Addresses()
    {
        var ips = new List<string>();
        try
        {
            foreach (var ni in NetworkInterface.GetAllNetworkInterfaces())
            {
                if (ni.OperationalStatus != OperationalStatus.Up) continue;
                if (ni.NetworkInterfaceType is NetworkInterfaceType.Loopback or NetworkInterfaceType.Tunnel) continue;
                foreach (var ua in ni.GetIPProperties().UnicastAddresses)
                {
                    if (ua.Address.AddressFamily != AddressFamily.InterNetwork) continue;
                    string ip = ua.Address.ToString();
                    if (ip.StartsWith("169.254.", StringComparison.Ordinal)) continue;
                    ips.Add(ip);
                }
            }
        }
        catch
        {
            // Best-effort LAN IP hint
        }
        return ips;
    }

    public void Dispose()
    {
        if (_managedDaemonProcess is { HasExited: false } proc)
        {
            try
            {
                _ = ShutdownAsync().Wait(600);
                if (!proc.WaitForExit(800))
                {
                    proc.Kill(entireProcessTree: true);
                }
            }
            catch
            {
                // Ignore shutdown errors
            }
            proc.Dispose();
            _managedDaemonProcess = null;
        }
    }
}
