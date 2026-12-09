using System.Collections.Concurrent;
using System.Net.Http;
using System.Net.Security;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Web;

namespace KenFutRemote.WinUI.Bridge;

internal sealed class AccountServerUrl
{
    private readonly Uri _baseUri;
    public string ConfiguredUrl { get; }
    public string? Pin { get; }

    public AccountServerUrl(string raw)
    {
        if (!Uri.TryCreate(raw.Trim(), UriKind.Absolute, out var uri) || string.IsNullOrEmpty(uri.Host) ||
            !string.IsNullOrEmpty(uri.UserInfo) || !string.IsNullOrEmpty(uri.Fragment))
            throw new InvalidOperationException("服务端地址格式无效。");
        if (uri.Scheme != Uri.UriSchemeHttps && !(uri.Scheme == Uri.UriSchemeHttp && uri.IsLoopback))
            throw new InvalidOperationException("非本机回环地址必须使用 HTTPS 连接账号服务器。");

        ConfiguredUrl = uri.AbsoluteUri;
        var query = HttpUtility.ParseQueryString(uri.Query);
        if (query.GetValues(null)?.Contains("pin", StringComparer.OrdinalIgnoreCase) == true) throw InvalidPin();
        if (query.GetValues("pin") is { } pins)
        {
            if (uri.Scheme != Uri.UriSchemeHttps || pins.Length != 1)
                throw InvalidPin();
            string pin = pins[0].Trim().ToLowerInvariant();
            if (pin.StartsWith("sha256:", StringComparison.Ordinal)) pin = pin[7..].Trim();
            pin = pin.Replace(":", "", StringComparison.Ordinal);
            if (pin.Length != 64 || !pin.All(Uri.IsHexDigit)) throw InvalidPin();
            Pin = pin;
            query.Remove("pin");
            uri = new UriBuilder(uri) { Query = query.ToString() }.Uri;
        }
        _baseUri = uri;
    }

    public Uri Endpoint(string apiPath) => new UriBuilder(_baseUri)
    {
        Path = _baseUri.AbsolutePath.TrimEnd('/') + "/" + apiPath,
    }.Uri;

    private static InvalidOperationException InvalidPin() =>
        new("服务器地址的 pin 必须是 64 位十六进制 SHA-256 指纹，并使用 HTTPS。");
}

internal sealed class AccountServerTransport(string dataDirectory)
{
    private const string PinDirectory = "https-pins";
    private readonly ConcurrentDictionary<string, Lazy<HttpClient>> _clients = new(StringComparer.Ordinal);

    public async Task<HttpResponseMessage> SendAsync(AccountServerUrl server, HttpRequestMessage request, CancellationToken ct)
    {
        // 每个 pin 使用独立连接池，避免复用按另一组信任条件建立的连接。
        HttpClient client = _clients.GetOrAdd(server.Pin ?? "", pin => new Lazy<HttpClient>(() => CreateClient(pin))).Value;
        try
        {
            return await client.SendAsync(request, ct).ConfigureAwait(false);
        }
        catch (HttpRequestException ex) when (ex.GetBaseException() is CertificateTrustException failure)
        {
            throw new InvalidOperationException(failure.Message, ex);
        }
    }

    private HttpClient CreateClient(string pin)
    {
        var handler = new HttpClientHandler
        {
            AllowAutoRedirect = false,
            UseCookies = false,
            ServerCertificateCustomValidationCallback = (request, certificate, chain, errors) =>
                ValidateCertificate(request, certificate, chain, errors, pin),
        };
        return new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(8) };
    }

    private bool ValidateCertificate(HttpRequestMessage request, X509Certificate2? certificate, X509Chain? chain,
        SslPolicyErrors errors, string explicitPin)
    {
        if (certificate is null || request.RequestUri is not { } uri)
            throw new CertificateTrustException("服务器未提供可验证的证书。");
        string fileName = Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes($"{uri.IdnHost}:{uri.Port}"))) + ".txt";
        string path = Path.Combine(dataDirectory, PinDirectory, fileName);
        string? expected = explicitPin.Length == 0 ? ReadPin(path) : explicitPin;
        if (errors == SslPolicyErrors.None && expected is null) return true;
        string actual = Convert.ToHexStringLower(SHA256.HashData(certificate.PublicKey.ExportSubjectPublicKeyInfo()));
        if (expected is not null) MatchPin(expected, actual, fileName);
        if (errors == SslPolicyErrors.None) return true;

        const X509ChainStatusFlags untrusted = X509ChainStatusFlags.UntrustedRoot | X509ChainStatusFlags.PartialChain;
        bool acceptableChain = (errors & SslPolicyErrors.RemoteCertificateChainErrors) == 0 ||
            (chain is not null && chain.ChainStatus.Length > 0 &&
             chain.ChainStatus.All(status => (status.Status & ~untrusted) == 0));
        var allowedErrors = SslPolicyErrors.RemoteCertificateChainErrors;
        if (explicitPin.Length != 0 || (errors & SslPolicyErrors.RemoteCertificateChainErrors) != 0)
            allowedErrors |= SslPolicyErrors.RemoteCertificateNameMismatch;
        if (!acceptableChain || (errors & ~allowedErrors) != 0)
            throw new CertificateTrustException("无法验证服务器证书。请检查证书的主机名、有效期和用途。");

        if (expected is null) EnrollPin(path, fileName, actual);
        return true;
    }

    private static void EnrollPin(string path, string fileName, string pin)
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            string temporary = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
            try
            {
                File.WriteAllText(temporary, pin);
                try { File.Move(temporary, path); }
                catch (IOException) when (File.Exists(path))
                {
                    MatchPin(File.ReadAllText(path), pin, fileName);
                }
            }
            finally { File.Delete(temporary); }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            throw new CertificateTrustException("无法保存服务器证书指纹。请检查 KenFutRemote 数据目录的写入权限。");
        }
    }

    private static string? ReadPin(string path)
    {
        try { return File.ReadAllText(path); }
        catch (IOException ex) when (ex is FileNotFoundException or DirectoryNotFoundException) { return null; }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            throw new CertificateTrustException("无法读取服务器证书指纹。请检查 KenFutRemote 数据目录的读取权限。");
        }
    }

    private static void MatchPin(string expected, string actual, string fileName)
    {
        if (expected.Length != 64 || !expected.All(Uri.IsHexDigit))
            throw new CertificateTrustException($"保存的服务器证书指纹无效。请与管理员核对后移除 {PinDirectory}\\{fileName}。");
        if (!string.Equals(expected, actual, StringComparison.Ordinal))
            throw new CertificateTrustException(
                $"服务器证书指纹不一致（预期 {expected[..16]}，收到 {actual[..16]}）。可能存在中间人攻击。" +
                $"请向管理员核对完整指纹；确认更换后可更新 URL 的 pin，或移除数据目录中的 {PinDirectory}\\{fileName}。");
    }

    private sealed class CertificateTrustException(string message) : Exception(message) { }
}
