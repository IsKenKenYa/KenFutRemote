// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Self-hosted `kfr-server` Account Auth client (Argon2id register/login, Access+Refresh token rotation,
// `/api/v1/me/devices` sync) with Windows DPAPI (`crypt32.dll`) encrypted local token persistence.

using System.Net.Http;
using System.Net.Http.Headers;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using KenFutRemote.WinUI.Models;

namespace KenFutRemote.WinUI.Bridge;

public sealed class AuthUserDto
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("tenant_id")] public string TenantId { get; set; } = "default";
    [JsonPropertyName("username")] public string Username { get; set; } = "";
    [JsonPropertyName("role")] public string Role { get; set; } = "member";
}

public sealed class AuthTokenResponseDto
{
    [JsonPropertyName("user")] public AuthUserDto User { get; set; } = new();
    [JsonPropertyName("access_token")] public string AccessToken { get; set; } = "";
    [JsonPropertyName("refresh_token")] public string RefreshToken { get; set; } = "";
    [JsonPropertyName("expires_in_secs")] public long ExpiresInSecs { get; set; }
}

public sealed class SavedAccountSession
{
    public string ServerUrl { get; set; } = "";
    public AuthUserDto User { get; set; } = new();
    public string RefreshToken { get; set; } = "";
}

public sealed class AccountAuthClient
{
    private const uint CRYPTPROTECT_UI_FORBIDDEN = 0x1;

    [StructLayout(LayoutKind.Sequential)]
    private struct DATA_BLOB
    {
        public int cbData;
        public IntPtr pbData;
    }

    [DllImport("crypt32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool CryptProtectData(
        in DATA_BLOB pDataIn,
        string? szDataDescr,
        IntPtr pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        uint dwFlags,
        out DATA_BLOB pDataOut);

    [DllImport("crypt32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool CryptUnprotectData(
        in DATA_BLOB pDataIn,
        IntPtr ppszDataDescr,
        IntPtr pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        uint dwFlags,
        out DATA_BLOB pDataOut);

    [DllImport("kernel32.dll")]
    private static extern IntPtr LocalFree(IntPtr hMem);

    private static readonly HttpClient Http = new() { Timeout = TimeSpan.FromSeconds(8) };

    private readonly string _sessionPath;
    private string? _accessToken;
    private DateTimeOffset _accessTokenExpiresAt = DateTimeOffset.MinValue;

    public SavedAccountSession? CurrentSession { get; private set; }
    public bool IsSignedIn => CurrentSession is not null && !string.IsNullOrEmpty(CurrentSession.RefreshToken);

    public AccountAuthClient(string? baseDirectoryOverride = null)
    {
        string dir = baseDirectoryOverride
            ?? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "KenFutRemote");
        _sessionPath = Path.Combine(dir, "account-session.dpapi");
        CurrentSession = TryLoadDpapiSession();
    }

    public async Task<AuthTokenResponseDto> RegisterAsync(
        string serverUrl,
        string username,
        string password,
        string? inviteCode,
        string tenantId = "default",
        CancellationToken ct = default)
    {
        string baseUrl = ValidateServerUrl(serverUrl);
        var payload = new
        {
            tenant_id = string.IsNullOrWhiteSpace(tenantId) ? "default" : tenantId.Trim(),
            username = username.Trim(),
            password,
            invite_code = string.IsNullOrWhiteSpace(inviteCode) ? null : inviteCode.Trim(),
        };
        var dto = await PostAuthAsync($"{baseUrl}/api/v1/auth/register", payload, ct);
        PersistSession(baseUrl, dto);
        return dto;
    }

    public async Task<AuthTokenResponseDto> LoginAsync(
        string serverUrl,
        string username,
        string password,
        string tenantId = "default",
        CancellationToken ct = default)
    {
        string baseUrl = ValidateServerUrl(serverUrl);
        var payload = new
        {
            tenant_id = string.IsNullOrWhiteSpace(tenantId) ? "default" : tenantId.Trim(),
            username = username.Trim(),
            password,
        };
        var dto = await PostAuthAsync($"{baseUrl}/api/v1/auth/token", payload, ct);
        PersistSession(baseUrl, dto);
        return dto;
    }

    public async Task<AuthTokenResponseDto> RefreshAsync(CancellationToken ct = default)
    {
        if (CurrentSession is null || string.IsNullOrEmpty(CurrentSession.RefreshToken))
        {
            throw new InvalidOperationException("当前未登录任何 kfr-server 账号。");
        }
        string baseUrl = ValidateServerUrl(CurrentSession.ServerUrl);
        var dto = await PostAuthAsync(
            $"{baseUrl}/api/v1/auth/refresh",
            new { refresh_token = CurrentSession.RefreshToken },
            ct);
        PersistSession(baseUrl, dto);
        return dto;
    }

    /// <summary>
    /// Revokes the refresh token on the server and clears local DPAPI credentials.
    /// Returns true if the server confirmed revocation; false if only local sign-out succeeded.
    /// </summary>
    public async Task<bool> LogoutAsync(CancellationToken ct = default)
    {
        bool serverRevoked = false;
        if (CurrentSession is { } sess && !string.IsNullOrEmpty(sess.RefreshToken))
        {
            try
            {
                string baseUrl = ValidateServerUrl(sess.ServerUrl);
                using var content = new StringContent(
                    JsonSerializer.Serialize(new { refresh_token = sess.RefreshToken }),
                    Encoding.UTF8,
                    "application/json");
                using var resp = await Http.PostAsync($"{baseUrl}/api/v1/auth/logout", content, ct);
                serverRevoked = resp.IsSuccessStatusCode;
            }
            catch
            {
                serverRevoked = false;
            }
        }
        ClearLocalSession();
        return serverRevoked;
    }

    public async Task<(List<DeviceItem> Owned, List<DeviceItem> Shared)> ListMyDevicesAsync(CancellationToken ct = default)
    {
        if (CurrentSession is null)
        {
            throw new InvalidOperationException("请先登录 kfr-server 账号。");
        }

        if (string.IsNullOrEmpty(_accessToken) || DateTimeOffset.UtcNow >= _accessTokenExpiresAt.AddSeconds(-30))
        {
            await RefreshAsync(ct);
        }

        string baseUrl = ValidateServerUrl(CurrentSession.ServerUrl);
        using var req = new HttpRequestMessage(HttpMethod.Get, $"{baseUrl}/api/v1/me/devices");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", _accessToken);
        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode)
        {
            throw new InvalidOperationException($"拉取账号设备失败：HTTP {(int)resp.StatusCode}");
        }

        await using var stream = await resp.Content.ReadAsStreamAsync(ct);
        var records = await JsonSerializer.DeserializeAsync<List<ServerDeviceRecordDto>>(stream, cancellationToken: ct) ?? [];

        long now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
        var owned = new List<DeviceItem>();
        var shared = new List<DeviceItem>();
        string myUserId = CurrentSession.User.Id;

        foreach (var rec in records)
        {
            var platform = rec.Platform.ToLowerInvariant() switch
            {
                "windows" => DevicePlatform.Windows,
                "macos" => DevicePlatform.Macos,
                "linux" => DevicePlatform.Linux,
                "ios" => DevicePlatform.Ios,
                "android" => DevicePlatform.Android,
                _ => DevicePlatform.Linux,
            };
            bool online = rec.LastSeenUnix != 0 && (now - rec.LastSeenUnix) < 120;
            bool isOwner = string.Equals(rec.OwnerUserId, myUserId, StringComparison.Ordinal);

            var item = new DeviceItem
            {
                Id = rec.Id,
                DisplayName = rec.DisplayName,
                Platform = platform,
                IsOnline = online,
                Route = ConnectionRoute.L1DirectUdp,
                ObservedAddress = rec.LastObservedAddr,
                ResolutionHint = "账号同步 · 原生串流",
                OwnerUsername = isOwner ? null : rec.OwnerUserId,
                SharePermission = isOwner ? null : SharePermission.Control,
            };

            if (isOwner) owned.Add(item);
            else shared.Add(item);
        }

        return (owned, shared);
    }

    private async Task<AuthTokenResponseDto> PostAuthAsync(string url, object payload, CancellationToken ct)
    {
        using var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
        using var resp = await Http.PostAsync(url, content, ct);
        string body = await resp.Content.ReadAsStringAsync(ct);
        if (!resp.IsSuccessStatusCode)
        {
            string msg = body;
            try
            {
                using var doc = JsonDocument.Parse(body);
                if (doc.RootElement.TryGetProperty("error", out var errProp) && errProp.GetString() is string s)
                {
                    msg = s;
                }
            }
            catch { }
            throw new InvalidOperationException($"认证失败 (HTTP {(int)resp.StatusCode})：{msg}");
        }

        var dto = JsonSerializer.Deserialize<AuthTokenResponseDto>(body)
            ?? throw new InvalidOperationException("服务端返回的令牌响应无效。");
        return dto;
    }

    private void PersistSession(string serverUrl, AuthTokenResponseDto dto)
    {
        _accessToken = dto.AccessToken;
        _accessTokenExpiresAt = DateTimeOffset.UtcNow.AddSeconds(Math.Max(60, dto.ExpiresInSecs));
        CurrentSession = new SavedAccountSession
        {
            ServerUrl = serverUrl,
            User = dto.User,
            RefreshToken = dto.RefreshToken,
        };

        byte[] plain = JsonSerializer.SerializeToUtf8Bytes(CurrentSession);
        byte[] encrypted = ProtectDpapi(plain);
        string? dir = Path.GetDirectoryName(_sessionPath);
        if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
        string tmp = _sessionPath + ".tmp";
        File.WriteAllBytes(tmp, encrypted);
        File.Move(tmp, _sessionPath, overwrite: true);
    }

    private void ClearLocalSession()
    {
        _accessToken = null;
        _accessTokenExpiresAt = DateTimeOffset.MinValue;
        CurrentSession = null;
        try
        {
            if (File.Exists(_sessionPath)) File.Delete(_sessionPath);
        }
        catch { }
    }

    private SavedAccountSession? TryLoadDpapiSession()
    {
        try
        {
            if (!File.Exists(_sessionPath)) return null;
            byte[] encrypted = File.ReadAllBytes(_sessionPath);
            byte[] plain = UnprotectDpapi(encrypted);
            return JsonSerializer.Deserialize<SavedAccountSession>(plain);
        }
        catch
        {
            return null;
        }
    }

    public static byte[] ProtectDpapi(byte[] plaintext)
    {
        IntPtr inPtr = Marshal.AllocHGlobal(plaintext.Length);
        try
        {
            Marshal.Copy(plaintext, 0, inPtr, plaintext.Length);
            var inBlob = new DATA_BLOB { cbData = plaintext.Length, pbData = inPtr };
            if (!CryptProtectData(in inBlob, "KenFutRemote Account Token", IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, CRYPTPROTECT_UI_FORBIDDEN, out var outBlob))
            {
                throw new InvalidOperationException($"DPAPI CryptProtectData failed: Win32={Marshal.GetLastWin32Error()}");
            }
            try
            {
                byte[] result = new byte[outBlob.cbData];
                Marshal.Copy(outBlob.pbData, result, 0, outBlob.cbData);
                return result;
            }
            finally
            {
                LocalFree(outBlob.pbData);
            }
        }
        finally
        {
            Marshal.FreeHGlobal(inPtr);
        }
    }

    public static byte[] UnprotectDpapi(byte[] ciphertext)
    {
        IntPtr inPtr = Marshal.AllocHGlobal(ciphertext.Length);
        try
        {
            Marshal.Copy(ciphertext, 0, inPtr, ciphertext.Length);
            var inBlob = new DATA_BLOB { cbData = ciphertext.Length, pbData = inPtr };
            if (!CryptUnprotectData(in inBlob, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, CRYPTPROTECT_UI_FORBIDDEN, out var outBlob))
            {
                throw new InvalidOperationException($"DPAPI CryptUnprotectData failed: Win32={Marshal.GetLastWin32Error()}");
            }
            try
            {
                byte[] result = new byte[outBlob.cbData];
                Marshal.Copy(outBlob.pbData, result, 0, outBlob.cbData);
                return result;
            }
            finally
            {
                LocalFree(outBlob.pbData);
            }
        }
        finally
        {
            Marshal.FreeHGlobal(inPtr);
        }
    }

    private static string ValidateServerUrl(string serverUrl)
    {
        string trimmed = serverUrl.Trim().TrimEnd('/');
        if (!Uri.TryCreate(trimmed, UriKind.Absolute, out var uri))
        {
            throw new InvalidOperationException("服务端地址格式无效。");
        }
        if (string.Equals(uri.Scheme, "https", StringComparison.OrdinalIgnoreCase))
        {
            return trimmed;
        }
        if (string.Equals(uri.Scheme, "http", StringComparison.OrdinalIgnoreCase) && uri.IsLoopback)
        {
            return trimmed;
        }
        throw new InvalidOperationException("安全限制：非本机回环地址必须使用 https:// 连接 kfr-server，禁止明文 HTTP 传输账号密码与令牌。");
    }
}
