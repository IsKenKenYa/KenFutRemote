// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 内置 GitHub Release 更新检查器（SemVer 对比、24 小时自动检查节流与手动触发）。

using System.Globalization;
using System.Net.Http;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace KenFutRemote.WinUI.Bridge;

internal enum UpdateCheckStatus
{
    UpToDate,
    UpdateAvailable,
    Failed,
}

internal sealed record AppUpdateCheckResult(
    UpdateCheckStatus Status,
    string CurrentVersion,
    string? LatestVersion,
    string? ReleaseTitle,
    string? DownloadUrl,
    string? ReleaseNotes,
    string Message,
    DateTimeOffset CheckedAtUtc);

internal static class AppUpdateChecker
{
    private const string LatestReleaseApiUrl = "https://api.github.com/repos/IsKenKenYa/KenFutRemote/releases/latest";
    private const string FallbackReleasesPageUrl = "https://github.com/IsKenKenYa/KenFutRemote/releases/latest";
    private static readonly TimeSpan AutoCheckInterval = TimeSpan.FromHours(24);
    private static readonly HttpClient Http = CreateHttpClient();
    private static readonly SemaphoreSlim CheckGate = new(1, 1);
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNameCaseInsensitive = true,
    };

    private sealed record GitHubReleaseAsset(
        [property: JsonPropertyName("name")] string? Name = null,
        [property: JsonPropertyName("browser_download_url")] string? BrowserDownloadUrl = null);

    private sealed record GitHubLatestRelease(
        [property: JsonPropertyName("tag_name")] string? TagName = null,
        [property: JsonPropertyName("name")] string? Name = null,
        [property: JsonPropertyName("html_url")] string? HtmlUrl = null,
        [property: JsonPropertyName("body")] string? Body = null,
        [property: JsonPropertyName("assets")] GitHubReleaseAsset[]? Assets = null);

    internal readonly record struct SemVer(int Major, int Minor, int Patch, string? Prerelease) : IComparable<SemVer>
    {
        public int CompareTo(SemVer other)
        {
            int c = Major.CompareTo(other.Major);
            if (c != 0) return c;
            c = Minor.CompareTo(other.Minor);
            if (c != 0) return c;
            c = Patch.CompareTo(other.Patch);
            if (c != 0) return c;

            bool leftPre = !string.IsNullOrEmpty(Prerelease);
            bool rightPre = !string.IsNullOrEmpty(other.Prerelease);
            if (!leftPre && !rightPre) return 0;
            if (!leftPre) return 1;
            if (!rightPre) return -1;

            string[] leftParts = Prerelease!.Split('.');
            string[] rightParts = other.Prerelease!.Split('.');
            int count = Math.Min(leftParts.Length, rightParts.Length);
            for (int i = 0; i < count; i++)
            {
                bool leftNum = int.TryParse(leftParts[i], NumberStyles.None, CultureInfo.InvariantCulture, out int ln);
                bool rightNum = int.TryParse(rightParts[i], NumberStyles.None, CultureInfo.InvariantCulture, out int rn);
                if (leftNum && rightNum)
                {
                    c = ln.CompareTo(rn);
                    if (c != 0) return c;
                }
                else if (leftNum != rightNum)
                {
                    return leftNum ? -1 : 1;
                }
                else
                {
                    c = string.CompareOrdinal(leftParts[i], rightParts[i]);
                    if (c != 0) return c;
                }
            }
            return leftParts.Length.CompareTo(rightParts.Length);
        }

        public override string ToString() =>
            string.IsNullOrEmpty(Prerelease) ? $"{Major}.{Minor}.{Patch}" : $"{Major}.{Minor}.{Patch}-{Prerelease}";
    }

    internal static string CurrentVersion =>
        typeof(AppUpdateChecker).Assembly.GetName().Version?.ToString(3) ?? "0.1.0";

    internal static AppUpdateCheckResult? LastResult { get; private set; }

    internal static bool ShouldAutoCheck(long lastCheckedUnixMs, DateTimeOffset? nowUtc = null)
    {
        if (lastCheckedUnixMs <= 0 || lastCheckedUnixMs > 253_402_300_799_999L) return true;
        DateTimeOffset now = nowUtc ?? DateTimeOffset.UtcNow;
        DateTimeOffset last = DateTimeOffset.FromUnixTimeMilliseconds(lastCheckedUnixMs);
        return now - last >= AutoCheckInterval;
    }

    internal static async Task<AppUpdateCheckResult?> CheckAutoIfDueAsync(
        long lastCheckedUnixMs,
        Action<long>? onCheckedUnixMs = null,
        CancellationToken cancellationToken = default)
    {
        if (!ShouldAutoCheck(lastCheckedUnixMs)) return LastResult;
        return await CheckForUpdatesAsync(onCheckedUnixMs, cancellationToken).ConfigureAwait(false);
    }

    internal static async Task<AppUpdateCheckResult> CheckForUpdatesAsync(
        Action<long>? onCheckedUnixMs = null,
        CancellationToken cancellationToken = default)
    {
        await CheckGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            string current = CurrentVersion;
            DateTimeOffset now = DateTimeOffset.UtcNow;
            try
            {
                using var response = await Http.GetAsync(LatestReleaseApiUrl, cancellationToken).ConfigureAwait(false);
                if (!response.IsSuccessStatusCode)
                {
                    string reason = (int)response.StatusCode == 404
                        ? "当前尚未发布正式版本。"
                        : $"无法连接更新服务（HTTP {(int)response.StatusCode}）。";
                    return StoreResult(new AppUpdateCheckResult(
                        UpdateCheckStatus.Failed, current, null, null, null, null, reason, now));
                }

                await using var stream = await response.Content.ReadAsStreamAsync(cancellationToken).ConfigureAwait(false);
                var release = await JsonSerializer.DeserializeAsync<GitHubLatestRelease>(stream, JsonOptions, cancellationToken)
                    .ConfigureAwait(false);
                if (release is null || string.IsNullOrWhiteSpace(release.TagName))
                {
                    return StoreResult(new AppUpdateCheckResult(
                        UpdateCheckStatus.Failed, current, null, null, null, null, "发布信息格式无效，请稍后重试。", now));
                }

                if (!TryParseSemVer(current, out var currentVer) ||
                    !TryParseSemVer(release.TagName, out var latestVer))
                {
                    return StoreResult(new AppUpdateCheckResult(
                        UpdateCheckStatus.Failed, current, release.TagName.Trim(), release.Name,
                        ResolveDownloadUrl(release), release.Body, "无法解析版本号，请前往发布页查看。", now));
                }

                onCheckedUnixMs?.Invoke(now.ToUnixTimeMilliseconds());
                string latestText = latestVer.ToString();
                string downloadUrl = ResolveDownloadUrl(release);

                if (latestVer.CompareTo(currentVer) > 0)
                {
                    return StoreResult(new AppUpdateCheckResult(
                        UpdateCheckStatus.UpdateAvailable,
                        current,
                        latestText,
                        string.IsNullOrWhiteSpace(release.Name) ? $"v{latestText}" : release.Name.Trim(),
                        downloadUrl,
                        release.Body,
                        $"发现新版本 v{latestText}（当前 v{current}）",
                        now));
                }

                return StoreResult(new AppUpdateCheckResult(
                    UpdateCheckStatus.UpToDate,
                    current,
                    latestText,
                    release.Name,
                    downloadUrl,
                    release.Body,
                    $"已是最新版本（v{current}）",
                    now));
            }
            catch (TaskCanceledException) when (!cancellationToken.IsCancellationRequested)
            {
                return StoreResult(new AppUpdateCheckResult(
                    UpdateCheckStatus.Failed, current, null, null, null, null, "检查更新超时（8 秒），请检查网络后重试。", now));
            }
            catch (HttpRequestException ex)
            {
                string detail = ex.StatusCode is { } code
                    ? $"HTTP {(int)code}"
                    : "网络连接失败";
                return StoreResult(new AppUpdateCheckResult(
                    UpdateCheckStatus.Failed, current, null, null, null, null, $"检查更新失败（{detail}），请稍后重试。", now));
            }
            catch (JsonException)
            {
                return StoreResult(new AppUpdateCheckResult(
                    UpdateCheckStatus.Failed, current, null, null, null, null, "无法解析更新响应，请稍后重试。", now));
            }
        }
        finally
        {
            CheckGate.Release();
        }
    }

    internal static bool TryParseSemVer(string? raw, out SemVer version)
    {
        version = default;
        if (string.IsNullOrWhiteSpace(raw)) return false;
        string text = raw.Trim();
        if (text.StartsWith('v') || text.StartsWith('V')) text = text[1..];

        int buildIdx = text.IndexOf('+');
        if (buildIdx >= 0) text = text[..buildIdx];

        string? prerelease = null;
        int preIdx = text.IndexOf('-');
        if (preIdx >= 0)
        {
            prerelease = text[(preIdx + 1)..].Trim();
            if (prerelease.Length == 0) return false;
            text = text[..preIdx];
        }

        string[] parts = text.Split('.');
        if (parts.Length is < 2 or > 4) return false;
        if (!int.TryParse(parts[0], NumberStyles.None, CultureInfo.InvariantCulture, out int major) ||
            !int.TryParse(parts[1], NumberStyles.None, CultureInfo.InvariantCulture, out int minor))
            return false;

        int patch = 0;
        if (parts.Length >= 3 &&
            !int.TryParse(parts[2], NumberStyles.None, CultureInfo.InvariantCulture, out patch))
            return false;

        version = new SemVer(major, minor, patch, prerelease);
        return true;
    }

    internal static bool IsSafeHttpsUrl(string? url) =>
        !string.IsNullOrWhiteSpace(url) &&
        Uri.TryCreate(url.Trim(), UriKind.Absolute, out var uri) &&
        uri.Scheme == Uri.UriSchemeHttps;

    private static string ResolveDownloadUrl(GitHubLatestRelease release)
    {
        string archTag = RuntimeInformation.ProcessArchitecture == Architecture.Arm64 ? "arm64" : "x64";
        if (release.Assets is { Length: > 0 } assets)
        {
            GitHubReleaseAsset? bestMatch = null;
            int bestScore = -1;
            foreach (var asset in assets)
            {
                if (string.IsNullOrWhiteSpace(asset.Name) || !IsSafeHttpsUrl(asset.BrowserDownloadUrl))
                    continue;
                string lower = asset.Name.ToLowerInvariant();
                bool isInstaller = lower.EndsWith(".exe", StringComparison.Ordinal) ||
                                   lower.EndsWith(".msi", StringComparison.Ordinal) ||
                                   lower.EndsWith(".msix", StringComparison.Ordinal);
                if (!isInstaller) continue;
                int score = 1;
                if (lower.Contains("win", StringComparison.Ordinal)) score += 2;
                if (lower.Contains(archTag, StringComparison.Ordinal)) score += 4;
                if (lower.Contains("setup", StringComparison.Ordinal) || lower.Contains("installer", StringComparison.Ordinal)) score += 1;
                if (score > bestScore)
                {
                    bestScore = score;
                    bestMatch = asset;
                }
            }
            if (bestMatch?.BrowserDownloadUrl is { } assetUrl)
                return assetUrl.Trim();
        }
        return IsSafeHttpsUrl(release.HtmlUrl) ? release.HtmlUrl!.Trim() : FallbackReleasesPageUrl;
    }

    private static AppUpdateCheckResult StoreResult(AppUpdateCheckResult result)
    {
        LastResult = result;
        return result;
    }

    private static HttpClient CreateHttpClient()
    {
        var client = new HttpClient { Timeout = TimeSpan.FromSeconds(8) };
        client.DefaultRequestHeaders.UserAgent.ParseAdd("KenFutRemote");
        client.DefaultRequestHeaders.Accept.ParseAdd("application/vnd.github+json");
        return client;
    }
}
