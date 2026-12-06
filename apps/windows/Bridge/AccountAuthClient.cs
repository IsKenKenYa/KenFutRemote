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

public sealed class RelayTicketDto
{
    [JsonPropertyName("ticket_id")] public string TicketId { get; set; } = "";
    [JsonPropertyName("session_id")] public string SessionId { get; set; } = "";
    [JsonPropertyName("host_device_id")] public string HostDeviceId { get; set; } = "";
    [JsonPropertyName("client_device_id")] public string ClientDeviceId { get; set; } = "";
    [JsonPropertyName("role")] public string Role { get; set; } = "";
    [JsonPropertyName("max_bitrate_kbps")] public uint MaxBitrateKbps { get; set; }
    [JsonPropertyName("expires_at_unix")] public long ExpiresAtUnix { get; set; }
}

public sealed class RelayTicketPairResponseDto
{
    [JsonPropertyName("session_id")] public string SessionId { get; set; } = "";
    [JsonPropertyName("relay_addr")] public string RelayAddr { get; set; } = "";
    [JsonPropertyName("relay_spki_pin_hex")] public string RelaySpkiPinHex { get; set; } = "";
    [JsonPropertyName("host_public_key_ed25519")] public string HostPublicKeyEd25519 { get; set; } = "";
    [JsonPropertyName("client_ticket")] public RelayTicketDto ClientTicket { get; set; } = new();
}

public sealed class AddressBookEntryDto
{
    [JsonPropertyName("user_id")] public string UserId { get; set; } = "";
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("alias")] public string Alias { get; set; } = "";
    [JsonPropertyName("group_name")] public string GroupName { get; set; } = "";
    [JsonPropertyName("tags")] public List<string> Tags { get; set; } = [];
    [JsonPropertyName("notes")] public string Notes { get; set; } = "";
    [JsonPropertyName("favorite")] public bool Favorite { get; set; }
    [JsonPropertyName("updated_at_unix")] public long UpdatedAtUnix { get; set; }
}

public sealed class RelayNodeDescriptorDto
{
    [JsonPropertyName("node_id")] public string NodeId { get; set; } = "";
    [JsonPropertyName("relay_addr")] public string RelayAddr { get; set; } = "";
    [JsonPropertyName("relay_spki_pin_hex")] public string RelaySpkiPinHex { get; set; } = "";
    [JsonPropertyName("region")] public string Region { get; set; } = "";
    [JsonPropertyName("healthy")] public bool Healthy { get; set; }
    [JsonPropertyName("active_sessions")] public ulong ActiveSessions { get; set; }
    [JsonPropertyName("max_sessions")] public ulong MaxSessions { get; set; }
    [JsonPropertyName("latency_hint_ms")] public uint LatencyHintMs { get; set; }
}

public sealed class SignalChallengeDto
{
    [JsonPropertyName("device_id")] public string DeviceId { get; set; } = "";
    [JsonPropertyName("nonce_hex")] public string NonceHex { get; set; } = "";
    [JsonPropertyName("expires_at_unix")] public long ExpiresAtUnix { get; set; }
}

public sealed class PresenceTokenDto
{
    [JsonPropertyName("token")] public string Token { get; set; } = "";
    [JsonPropertyName("expires_at_unix")] public long ExpiresAtUnix { get; set; }
}

public sealed class SignalEventMessageDto
{
    [JsonPropertyName("type")] public string Type { get; set; } = "";
    [JsonPropertyName("ticket_id")] public string? TicketId { get; set; }
    [JsonPropertyName("session_id")] public string? SessionId { get; set; }
    [JsonPropertyName("client_device_id")] public string? ClientDeviceId { get; set; }
}

public sealed class SignalAccessDecisionDto
{
    [JsonPropertyName("allowed")] public bool Allowed { get; set; }
    [JsonPropertyName("effective_permission")] public string? EffectivePermission { get; set; }
    [JsonPropertyName("is_owner")] public bool IsOwner { get; set; }
}

public sealed class SignalEventDto
{
    [JsonPropertyName("message")] public SignalEventMessageDto Message { get; set; } = new();
    [JsonPropertyName("access")] public SignalAccessDecisionDto? Access { get; set; }
    [JsonPropertyName("peer_public_key_ed25519")] public string? PeerPublicKeyEd25519 { get; set; }
    [JsonPropertyName("relay_addr")] public string? RelayAddr { get; set; }
    [JsonPropertyName("relay_spki_pin_hex")] public string? RelaySpkiPinHex { get; set; }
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
        string? totpCode = null,
        CancellationToken ct = default)
    {
        string baseUrl = ValidateServerUrl(serverUrl);
        var payload = new
        {
            tenant_id = string.IsNullOrWhiteSpace(tenantId) ? "default" : tenantId.Trim(),
            username = username.Trim(),
            password,
            totp_code = string.IsNullOrWhiteSpace(totpCode) ? null : totpCode.Trim(),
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

        var addressBook = new Dictionary<string, AddressBookEntryDto>(StringComparer.Ordinal);
        try
        {
            foreach (var entry in await ListAddressBookAsync(ct))
                addressBook[entry.DeviceId] = entry;
        }
        catch { /* 旧版服务端无地址簿接口时静默沿用基础设备列表 */ }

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

            string displayName = rec.DisplayName;
            string resolutionHint = "账号同步 · 原生串流";
            if (addressBook.TryGetValue(rec.Id, out var ab))
            {
                string baseName = string.IsNullOrWhiteSpace(ab.Alias) ? rec.DisplayName : ab.Alias;
                displayName = ab.Favorite ? $"★ {baseName}" : baseName;
                var parts = new List<string>();
                if (!string.IsNullOrWhiteSpace(ab.GroupName)) parts.Add(ab.GroupName);
                if (ab.Tags.Count > 0) parts.Add(string.Join(" / ", ab.Tags));
                if (parts.Count > 0) resolutionHint = string.Join(" · ", parts);
            }

            var item = new DeviceItem
            {
                Id = rec.Id,
                DisplayName = displayName,
                Platform = platform,
                IsOnline = online,
                Route = ConnectionRoute.L1DirectUdp,
                ObservedAddress = rec.LastObservedAddr,
                ResolutionHint = resolutionHint,
                OwnerUsername = isOwner ? null : rec.OwnerUserId,
                SharePermission = isOwner ? null : SharePermission.Control,
            };

            if (isOwner) owned.Add(item);
            else shared.Add(item);
        }

        owned.Sort((a, b) =>
        {
            bool fa = addressBook.TryGetValue(a.Id, out var ea) && ea.Favorite;
            bool fb = addressBook.TryGetValue(b.Id, out var eb) && eb.Favorite;
            int cmp = fb.CompareTo(fa);
            return cmp != 0 ? cmp : string.Compare(a.DisplayName, b.DisplayName, StringComparison.OrdinalIgnoreCase);
        });
        return (owned, shared);
    }

    public async Task<List<AddressBookEntryDto>> ListAddressBookAsync(CancellationToken ct = default)
    {
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Get, $"{baseUrl}/api/v1/me/address-book");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode) return [];
        await using var stream = await resp.Content.ReadAsStreamAsync(ct);
        return await JsonSerializer.DeserializeAsync<List<AddressBookEntryDto>>(stream, cancellationToken: ct) ?? [];
    }

    public async Task<AddressBookEntryDto?> UpsertAddressBookEntryAsync(
        string deviceId,
        string alias,
        string groupName,
        IReadOnlyList<string>? tags = null,
        string notes = "",
        bool favorite = false,
        CancellationToken ct = default)
    {
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Put, $"{baseUrl}/api/v1/me/address-book/{Uri.EscapeDataString(deviceId)}");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        req.Content = new StringContent(
            JsonSerializer.Serialize(new
            {
                alias,
                group_name = groupName,
                tags = tags ?? [],
                notes,
                favorite,
            }),
            Encoding.UTF8,
            "application/json");
        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode) return null;
        await using var stream = await resp.Content.ReadAsStreamAsync(ct);
        return await JsonSerializer.DeserializeAsync<AddressBookEntryDto>(stream, cancellationToken: ct);
    }

    public async Task<bool> RevokeMyDeviceAsync(string deviceId, CancellationToken ct = default)
    {
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{baseUrl}/api/v1/me/devices/{Uri.EscapeDataString(deviceId)}/revoke");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var resp = await Http.SendAsync(req, ct);
        return resp.IsSuccessStatusCode;
    }

    public sealed class TotpSetupResponseDto
    {
        [JsonPropertyName("secret_base32")] public string SecretBase32 { get; set; } = "";
        [JsonPropertyName("otpauth_uri")] public string OtpauthUri { get; set; } = "";
        [JsonPropertyName("enabled")] public bool Enabled { get; set; }
    }

    public async Task<TotpSetupResponseDto> SetupTotpAsync(CancellationToken ct = default)
    {
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{baseUrl}/api/v1/me/totp/setup");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var resp = await Http.SendAsync(req, ct);
        string body = await resp.Content.ReadAsStringAsync(ct);
        if (!resp.IsSuccessStatusCode)
            throw new InvalidOperationException($"初始化 2FA 失败（HTTP {(int)resp.StatusCode}）：{body}");
        return JsonSerializer.Deserialize<TotpSetupResponseDto>(body)
            ?? throw new InvalidOperationException("服务端返回的 2FA 密钥无效。");
    }

    public async Task EnableTotpAsync(string code, CancellationToken ct = default)
    {
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{baseUrl}/api/v1/me/totp/enable");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        req.Content = new StringContent(JsonSerializer.Serialize(new { code = code.Trim() }), Encoding.UTF8, "application/json");
        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode)
            throw new InvalidOperationException($"启用 2FA 失败（HTTP {(int)resp.StatusCode}）：{await resp.Content.ReadAsStringAsync(ct)}");
    }

    public async Task DisableTotpAsync(string code, CancellationToken ct = default)
    {
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Delete, $"{baseUrl}/api/v1/me/totp");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        req.Content = new StringContent(JsonSerializer.Serialize(new { code = code.Trim() }), Encoding.UTF8, "application/json");
        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode)
            throw new InvalidOperationException($"关闭 2FA 失败（HTTP {(int)resp.StatusCode}）：{await resp.Content.ReadAsStringAsync(ct)}");
    }

    public async Task<List<RelayNodeDescriptorDto>> ListRelayNodesAsync(CancellationToken ct = default)
    {
        if (CurrentSession is null) return [];
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Get, $"{baseUrl}/api/v1/relay/nodes");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode) return [];
        await using var stream = await resp.Content.ReadAsStreamAsync(ct);
        return await JsonSerializer.DeserializeAsync<List<RelayNodeDescriptorDto>>(stream, cancellationToken: ct) ?? [];
    }

    public async Task<RelayTicketPairResponseDto> RequestRelayTicketsAsync(
        string sessionId,
        string hostDeviceId,
        string clientDeviceId,
        CancellationToken ct = default)
    {
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{baseUrl}/api/v1/relay/tickets");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        req.Content = new StringContent(
            JsonSerializer.Serialize(new
            {
                session_id = sessionId,
                host_device_id = hostDeviceId,
                client_device_id = clientDeviceId,
            }),
            Encoding.UTF8,
            "application/json");
        using var resp = await Http.SendAsync(req, ct);
        string body = await resp.Content.ReadAsStringAsync(ct);
        if (!resp.IsSuccessStatusCode)
            throw new InvalidOperationException($"申请中转票据失败（HTTP {(int)resp.StatusCode}）：{body}");
        // 严格以服务端签发票据中的 RelayAddr 与 RelaySpkiPinHex 为唯一权威，避免被额外节点列表覆盖。
        return JsonSerializer.Deserialize<RelayTicketPairResponseDto>(body)
            ?? throw new InvalidOperationException("服务端返回的中转票据响应无效。");
    }

    public async Task RegisterMyDeviceAsync(
        string id,
        string displayName,
        string platform,
        string publicKeyEd25519,
        CancellationToken ct = default)
    {
        var (baseUrl, token) = await EnsureAccessTokenAsync(ct);
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{baseUrl}/api/v1/me/devices/register");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        req.Content = new StringContent(
            JsonSerializer.Serialize(new
            {
                id,
                display_name = displayName,
                platform,
                public_key_ed25519 = publicKeyEd25519,
            }),
            Encoding.UTF8,
            "application/json");
        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode && (int)resp.StatusCode != 409)
            throw new InvalidOperationException($"注册本机设备失败：HTTP {(int)resp.StatusCode}");
    }

    public async Task<PresenceTokenDto> AuthenticateDevicePresenceAsync(
        string deviceId,
        string publicKeyEd25519,
        Func<SignalChallengeDto, string?> signChallenge,
        CancellationToken ct = default)
    {
        if (CurrentSession is null) throw new InvalidOperationException("请先登录 kfr-server 账号。");
        string baseUrl = ValidateServerUrl(CurrentSession.ServerUrl);
        using var chContent = new StringContent(
            JsonSerializer.Serialize(new
            {
                type = "request_challenge",
                device_id = deviceId,
                public_key_ed25519 = publicKeyEd25519,
            }),
            Encoding.UTF8,
            "application/json");
        using var chResp = await Http.PostAsync($"{baseUrl}/api/v1/signal/challenge", chContent, ct);
        string chBody = await chResp.Content.ReadAsStringAsync(ct);
        if (!chResp.IsSuccessStatusCode)
            throw new InvalidOperationException($"请求信令挑战失败：HTTP {(int)chResp.StatusCode}");
        var challenge = JsonSerializer.Deserialize<SignalChallengeDto>(chBody)
            ?? throw new InvalidOperationException("信令挑战响应无效。");
        string? sig = signChallenge(challenge);
        if (string.IsNullOrEmpty(sig))
            throw new InvalidOperationException("无法使用本机 Ed25519 私钥签名信令挑战。");

        using var vContent = new StringContent(
            JsonSerializer.Serialize(new
            {
                type = "verify_challenge",
                device_id = deviceId,
                nonce_hex = challenge.NonceHex,
                signature_ed25519_hex = sig,
                lan_candidates = Array.Empty<string>(),
            }),
            Encoding.UTF8,
            "application/json");
        using var vResp = await Http.PostAsync($"{baseUrl}/api/v1/signal/verify", vContent, ct);
        string vBody = await vResp.Content.ReadAsStringAsync(ct);
        if (!vResp.IsSuccessStatusCode)
            throw new InvalidOperationException($"信令身份校验失败：HTTP {(int)vResp.StatusCode}");
        return JsonSerializer.Deserialize<PresenceTokenDto>(vBody)
            ?? throw new InvalidOperationException("在线凭证响应无效。");
    }

    public async Task<List<SignalEventDto>> PollSignalEventsAsync(
        string deviceId,
        string presenceToken,
        CancellationToken ct = default)
    {
        if (CurrentSession is null) throw new InvalidOperationException("请先登录 kfr-server 账号。");
        string baseUrl = ValidateServerUrl(CurrentSession.ServerUrl);
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{baseUrl}/api/v1/signal/events");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", presenceToken);
        req.Content = new StringContent(JsonSerializer.Serialize(new { device_id = deviceId }), Encoding.UTF8, "application/json");
        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode)
            throw new InvalidOperationException($"轮询信令队列失败：HTTP {(int)resp.StatusCode}");
        await using var stream = await resp.Content.ReadAsStreamAsync(ct);
        return await JsonSerializer.DeserializeAsync<List<SignalEventDto>>(stream, cancellationToken: ct) ?? [];
    }

    private async Task<(string BaseUrl, string AccessToken)> EnsureAccessTokenAsync(CancellationToken ct)
    {
        if (CurrentSession is null) throw new InvalidOperationException("请先登录 kfr-server 账号。");
        if (string.IsNullOrEmpty(_accessToken) || DateTimeOffset.UtcNow >= _accessTokenExpiresAt.AddSeconds(-30))
            await RefreshAsync(ct);
        return (ValidateServerUrl(CurrentSession.ServerUrl), _accessToken ?? "");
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
