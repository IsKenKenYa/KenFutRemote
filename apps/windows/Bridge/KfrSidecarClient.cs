// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// P/Invoke client for `:52888` Sidecar (`kfr-sidecar-v1`) and PortForward (`kfr-portfwd-v1`) C ABI.

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace KenFutRemote.WinUI.Bridge;

public sealed record SidecarSessionContext(string Endpoint, string SpkiSha256Hex, string SessionId);

public sealed class SidecarRootVolumeDto
{
    [JsonPropertyName("label")] public string Label { get; set; } = "";
    [JsonPropertyName("path")] public string Path { get; set; } = "";
}

public sealed class SidecarFsEntryDto
{
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("path")] public string Path { get; set; } = "";
    [JsonPropertyName("is_dir")] public bool IsDir { get; set; }
    [JsonPropertyName("is_symlink")] public bool IsSymlink { get; set; }
    [JsonPropertyName("size_bytes")] public ulong SizeBytes { get; set; }
    [JsonPropertyName("modified_unix_secs")] public ulong ModifiedUnixSecs { get; set; }
}

public sealed class SidecarPtyPollDto
{
    [JsonPropertyName("ok")] public bool Ok { get; set; }
    [JsonPropertyName("output")] public string? Output { get; set; }
    [JsonPropertyName("exited")] public bool Exited { get; set; }
    [JsonPropertyName("exit_code")] public int? ExitCode { get; set; }
    [JsonPropertyName("error")] public string? Error { get; set; }
}

public sealed class SidecarPortForwardStatusDto
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("active")] public bool Active { get; set; }
    [JsonPropertyName("bytes_tx")] public ulong BytesTx { get; set; }
    [JsonPropertyName("bytes_rx")] public ulong BytesRx { get; set; }
    [JsonPropertyName("error")] public string? Error { get; set; }
}

public static class KfrSidecarClient
{
    private const string DllName = "kfr_core";

    internal static string ResolveRemoteHome(SidecarSessionContext context, DevicePlatform platform, CancellationToken cancellation)
    {
        if (platform != DevicePlatform.Windows)
        {
            var (roots, error) = ListRoots(context);
            if (error is not null) throw new IOException(error);
            return roots.FirstOrDefault(volume => volume.Label == "个人目录")?.Path
                ?? throw new IOException("远端未提供个人目录，请从文件传输面板选择目标目录。");
        }

        // Windows 的目录列表只提供盘符，从同一个认证会话读取远端用户目录。
        IntPtr pty = OpenPty(context, cols: 512);
        if (pty == IntPtr.Zero) throw new IOException("无法读取 Windows 用户目录，请检查远端控制权限。");
        try
        {
            string marker = $"KFR_HOME_{Guid.NewGuid():N}=";
            const string endMarker = ":END_KFR_HOME";
            if (!WritePty(pty, $"chcp 65001>nul & echo {marker}%USERPROFILE%{endMarker}\r\n"))
                throw new IOException("无法向远端读取用户目录，请检查连接。");

            var output = new StringBuilder();
            var deadline = Stopwatch.StartNew();
            while (deadline.Elapsed < TimeSpan.FromSeconds(4) && output.Length < 16_384)
            {
                cancellation.ThrowIfCancellationRequested();
                var poll = PollPty(pty, 200);
                if (poll is not { Ok: true }) break;
                output.Append(poll.Output);
                string response = output.ToString();
                int start = response.IndexOf(marker, StringComparison.Ordinal);
                while (start >= 0)
                {
                    start += marker.Length;
                    int end = response.IndexOf(endMarker, start, StringComparison.Ordinal);
                    if (end < 0) break;
                    string home = response[start..end];
                    if (Path.IsPathFullyQualified(home) && !home.Any(char.IsControl) &&
                        !home.Contains('%') && !home.Contains('\uFFFD')) return home;
                    start = response.IndexOf(marker, end + endMarker.Length, StringComparison.Ordinal);
                }
                if (poll.Exited) break;
            }
            throw new IOException("远端未返回有效的 Windows 用户目录，请从文件传输面板选择目标目录。");
        }
        finally { ClosePty(pty); }
    }

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern void kfr_core_string_free(IntPtr ptr);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_sidecar_list_roots(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string endpoint,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string spkiHex,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string sessionId);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_sidecar_list_dir(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string endpoint,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string spkiHex,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string sessionId,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string path,
        byte includeHidden);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_sidecar_download_file(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string endpoint,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string spkiHex,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string sessionId,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string remotePath,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string localPath);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_sidecar_upload_file(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string endpoint,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string spkiHex,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string sessionId,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string localPath,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string remotePath);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_sidecar_clipboard_stage(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string endpoint,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string spkiHex,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string sessionId,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string offerJson);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_sidecar_pty_open(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string endpoint,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string spkiHex,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string sessionId,
        ushort cols,
        ushort rows);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern int kfr_core_sidecar_pty_write(IntPtr handle, byte[] data, nuint len);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern int kfr_core_sidecar_pty_resize(IntPtr handle, ushort cols, ushort rows);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_sidecar_pty_poll(IntPtr handle, uint timeoutMs);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern void kfr_core_sidecar_pty_close(IntPtr handle);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_portfwd_start(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string endpoint,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string spkiHex,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string sessionId,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string ruleId,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string localBind,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string remoteHost,
        ushort remotePort);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_portfwd_status(IntPtr handle);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern void kfr_core_portfwd_stop(IntPtr handle);

    [DllImport(DllName, CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kfr_core_local_ipc_call(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string? endpoint,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string requestJson);

    private static string? TakeString(IntPtr ptr)
    {
        if (ptr == IntPtr.Zero) return null;
        try { return Marshal.PtrToStringUTF8(ptr); }
        finally { kfr_core_string_free(ptr); }
    }

    public static (List<SidecarRootVolumeDto> Volumes, string? Error) ListRoots(SidecarSessionContext ctx)
    {
        string? json = TakeString(kfr_core_sidecar_list_roots(ctx.Endpoint, ctx.SpkiSha256Hex, ctx.SessionId));
        if (string.IsNullOrEmpty(json)) return (new(), "空响应");
        using var doc = JsonDocument.Parse(json);
        if (!doc.RootElement.GetProperty("ok").GetBoolean())
        {
            return (new(), doc.RootElement.TryGetProperty("error", out var err) ? err.GetString() : "列举远端卷失败");
        }
        var volumes = JsonSerializer.Deserialize<List<SidecarRootVolumeDto>>(doc.RootElement.GetProperty("volumes").GetRawText()) ?? new();
        return (volumes, null);
    }

    public static (List<SidecarFsEntryDto> Entries, string? Error) ListDirectory(SidecarSessionContext ctx, string path, bool includeHidden = false)
    {
        string? json = TakeString(kfr_core_sidecar_list_dir(ctx.Endpoint, ctx.SpkiSha256Hex, ctx.SessionId, path, includeHidden ? (byte)1 : (byte)0));
        if (string.IsNullOrEmpty(json)) return (new(), "空响应");
        using var doc = JsonDocument.Parse(json);
        if (!doc.RootElement.GetProperty("ok").GetBoolean())
        {
            return (new(), doc.RootElement.TryGetProperty("error", out var err) ? err.GetString() : "读取远端目录失败");
        }
        var entries = JsonSerializer.Deserialize<List<SidecarFsEntryDto>>(doc.RootElement.GetProperty("entries").GetRawText()) ?? new();
        return (entries, null);
    }

    public static (List<(string Name, ulong Size, string RemotePath)> Files, string? Error) StageClipboardFiles(
        SidecarSessionContext ctx, IReadOnlyList<string> localPaths)
    {
        string pathsJson = JsonSerializer.Serialize(localPaths);
        string? json = TakeString(kfr_core_sidecar_clipboard_stage(ctx.Endpoint, ctx.SpkiSha256Hex, ctx.SessionId, pathsJson));
        if (string.IsNullOrEmpty(json)) return (new(), "空响应");
        using var doc = JsonDocument.Parse(json);
        if (!doc.RootElement.GetProperty("ok").GetBoolean())
        {
            return (new(), doc.RootElement.TryGetProperty("error", out var err) ? err.GetString() : "推送剪贴板文件失败");
        }
        var outFiles = new List<(string, ulong, string)>();
        if (doc.RootElement.TryGetProperty("files", out var arr) && arr.ValueKind == JsonValueKind.Array)
        {
            foreach (var el in arr.EnumerateArray())
            {
                string name = el.TryGetProperty("name", out var np) ? (np.GetString() ?? "") : "";
                string remotePath = el.TryGetProperty("remote_path", out var rp) ? (rp.GetString() ?? "") : "";
                ulong size = el.TryGetProperty("size", out var sp) && sp.TryGetUInt64(out ulong s) ? s : 0;
                if (!string.IsNullOrWhiteSpace(name) && !string.IsNullOrWhiteSpace(remotePath))
                    outFiles.Add((name, size, remotePath));
            }
        }
        return (outFiles, null);
    }

    public static (ulong Bytes, string? Error) DownloadFile(SidecarSessionContext ctx, string remotePath, string localPath)
    {
        return ParseTransfer(TakeString(kfr_core_sidecar_download_file(ctx.Endpoint, ctx.SpkiSha256Hex, ctx.SessionId, remotePath, localPath)));
    }

    public static (ulong Bytes, string? Error) UploadFile(SidecarSessionContext ctx, string localPath, string remotePath)
    {
        return ParseTransfer(TakeString(kfr_core_sidecar_upload_file(ctx.Endpoint, ctx.SpkiSha256Hex, ctx.SessionId, localPath, remotePath)));
    }

    private static (ulong Bytes, string? Error) ParseTransfer(string? json)
    {
        if (string.IsNullOrEmpty(json)) return (0, "空响应");
        using var doc = JsonDocument.Parse(json);
        if (!doc.RootElement.GetProperty("ok").GetBoolean())
        {
            return (0, doc.RootElement.TryGetProperty("error", out var err) ? err.GetString() : "传输失败");
        }
        ulong bytes = doc.RootElement.TryGetProperty("bytes", out var b) ? b.GetUInt64() : 0;
        return (bytes, null);
    }

    public static IntPtr OpenPty(SidecarSessionContext ctx, ushort cols = 120, ushort rows = 36) =>
        kfr_core_sidecar_pty_open(ctx.Endpoint, ctx.SpkiSha256Hex, ctx.SessionId, cols, rows);

    public static bool WritePty(IntPtr handle, string text)
    {
        if (handle == IntPtr.Zero) return false;
        byte[] bytes = Encoding.UTF8.GetBytes(text);
        return kfr_core_sidecar_pty_write(handle, bytes, (nuint)bytes.Length) == 0;
    }

    public static bool ResizePty(IntPtr handle, ushort cols, ushort rows) =>
        handle != IntPtr.Zero && kfr_core_sidecar_pty_resize(handle, cols, rows) == 0;

    public static SidecarPtyPollDto? PollPty(IntPtr handle, uint timeoutMs = 100)
    {
        if (handle == IntPtr.Zero) return null;
        string? json = TakeString(kfr_core_sidecar_pty_poll(handle, timeoutMs));
        return string.IsNullOrEmpty(json) ? null : JsonSerializer.Deserialize<SidecarPtyPollDto>(json);
    }

    public static void ClosePty(IntPtr handle)
    {
        if (handle != IntPtr.Zero) kfr_core_sidecar_pty_close(handle);
    }

    public static IntPtr StartPortForward(SidecarSessionContext ctx, string ruleId, string localBind, string remoteHost, ushort remotePort) =>
        kfr_core_portfwd_start(ctx.Endpoint, ctx.SpkiSha256Hex, ctx.SessionId, ruleId, localBind, remoteHost, remotePort);

    public static SidecarPortForwardStatusDto? GetPortForwardStatus(IntPtr handle)
    {
        if (handle == IntPtr.Zero) return null;
        string? json = TakeString(kfr_core_portfwd_status(handle));
        if (string.IsNullOrEmpty(json)) return null;
        using var doc = JsonDocument.Parse(json);
        if (!doc.RootElement.GetProperty("ok").GetBoolean()) return null;
        return JsonSerializer.Deserialize<SidecarPortForwardStatusDto>(doc.RootElement.GetProperty("status").GetRawText());
    }

    public static void StopPortForward(IntPtr handle)
    {
        if (handle != IntPtr.Zero) kfr_core_portfwd_stop(handle);
    }

    public static string CallLocalIpc(string requestJson, string? endpoint = null)
    {
        return TakeString(kfr_core_local_ipc_call(endpoint, requestJson))
            ?? "{\"ok\":false,\"error\":\"null ipc response\"}";
    }
}
