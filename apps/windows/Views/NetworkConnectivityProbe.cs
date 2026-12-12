using System.Diagnostics;
using System.Net;
using System.Net.Sockets;

namespace KenFutRemote.WinUI.Views;

internal static class NetworkConnectivityProbe
{
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(5);
    private static readonly HttpClient Http = new(new HttpClientHandler { AllowAutoRedirect = false });

    internal readonly record struct Result(string Message, bool Reachable);

    internal static Task<Result[]> CheckAsync(string server, string api, string id, string relay) =>
        Task.WhenAll(ProbeAsync(server.Length == 0 ? "API 服务器" : "服务器配置",
                server.Length == 0 ? api : server, (address, ct) => CheckHttpAsync(address, server.Length != 0, ct)),
            ProbeAsync("ID 服务器", id, (address, ct) => CheckTcpAsync(address, 21116, ct)),
            ProbeAsync("中继服务器", relay, (address, ct) => CheckTcpAsync(address, 21117, ct)));

    private static async Task<Result> ProbeAsync(string label, string address, Func<string, CancellationToken, Task> check)
    {
        if (address.Length == 0) return new($"{label}　未配置", false);
        using var deadline = new CancellationTokenSource(Timeout);
        long start = Stopwatch.GetTimestamp();
        try
        {
            await check(address, deadline.Token);
            return new($"{label}　{Stopwatch.GetElapsedTime(start).TotalMilliseconds:F0} ms", true);
        }
        catch (OperationCanceledException) when (deadline.IsCancellationRequested)
        {
            return new($"{label}　连接超时（5 秒）", false);
        }
        catch (FormatException)
        {
            return new($"{label}　地址格式无效", false);
        }
        catch (HttpRequestException error)
        {
            string reason = error.StatusCode is { } status ? $"HTTP {(int)status}" : error.HttpRequestError switch
            {
                HttpRequestError.NameResolutionError => "域名解析失败",
                HttpRequestError.SecureConnectionError => "TLS 验证或握手失败",
                HttpRequestError.ConnectionError => "无法建立连接",
                _ => "HTTP 请求失败",
            };
            return new($"{label}　{reason}", false);
        }
        catch (SocketException error)
        {
            string reason = error.SocketErrorCode switch
            {
                SocketError.HostNotFound or SocketError.NoData or SocketError.TryAgain => "域名解析失败",
                SocketError.ConnectionRefused => "连接被拒绝",
                SocketError.TimedOut => "连接超时",
                _ => $"连接失败（{error.SocketErrorCode}）",
            };
            return new($"{label}　{reason}", false);
        }
    }

    private static async Task CheckHttpAsync(string address, bool bootstrap, CancellationToken token)
    {
        if (!Uri.TryCreate(address, UriKind.Absolute, out var uri) ||
            uri.Scheme is not ("http" or "https") || uri.UserInfo.Length != 0)
            throw new FormatException();
        if (bootstrap)
        {
            if (uri.Query.Length != 0 || uri.Fragment.Length != 0) throw new FormatException();
            uri = new UriBuilder(uri) { Path = uri.AbsolutePath.TrimEnd('/') + "/api/v1/bootstrap" }.Uri;
        }
        using var response = await Http.GetAsync(uri, HttpCompletionOption.ResponseHeadersRead, token);
        response.EnsureSuccessStatusCode();
    }

    private static async Task CheckTcpAsync(string address, int defaultPort, CancellationToken token)
    {
        using var client = new TcpClient();
        if (IPAddress.TryParse(address, out var ip))
        {
            await client.ConnectAsync(ip, defaultPort, token);
            return;
        }
        if (!Uri.TryCreate($"tcp://{address}", UriKind.Absolute, out var uri) ||
            uri.HostNameType == UriHostNameType.Unknown || uri.UserInfo.Length != 0 ||
            uri.AbsolutePath != "/" || uri.Query.Length != 0 || uri.Fragment.Length != 0 || uri.Port == 0)
            throw new FormatException();
        await client.ConnectAsync(uri.IdnHost.Trim('[', ']'), uri.IsDefaultPort ? defaultPort : uri.Port, token);
    }
}
