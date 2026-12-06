// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Pure formatter and Smart Paste parser for one-click connection passcode packs.

using System.Text.RegularExpressions;

namespace KenFutRemote.WinUI.Models;

public readonly record struct SmartPasteResult(string? Endpoint, string? Passcode)
{
    public bool HasBoth => !string.IsNullOrEmpty(Endpoint) && Passcode is { Length: 6 };
}

public static partial class ConnectionPasscodePack
{
    [GeneratedRegex(@"(?:连接地址|局域网地址|Address)\s*[:：]\s*(\[[^\]]+\](?::\d{1,5})?|[A-Za-z0-9._-]+(?::\d{1,5})?)(?=$|[\s|,;])", RegexOptions.IgnoreCase)]
    private static partial Regex LabeledEndpointRegex();

    [GeneratedRegex(@"(?:6\s*位验证码|验证码|Code)\s*[:：]\s*(\d{6})(?!\d)", RegexOptions.IgnoreCase)]
    private static partial Regex LabeledCodeRegex();

    public static string Format(string address, string passcode) =>
        $"KenFutRemote 连接地址: {address.Trim()} | 验证码: {passcode.Trim()}";

    public static SmartPasteResult ParseSmartPaste(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw)) return new SmartPasteResult(null, null);
        string trimmed = raw.Trim();

        int hashIdx = trimmed.LastIndexOf('#');
        if (hashIdx > 0 && hashIdx < trimmed.Length - 1)
        {
            string left = trimmed[..hashIdx].Trim();
            string right = trimmed[(hashIdx + 1)..].Trim();
            if (IsSixDigitCode(right) && IsLikelyEndpoint(left))
            {
                return new SmartPasteResult(left, right);
            }
        }

        var epMatch = LabeledEndpointRegex().Match(trimmed);
        var codeMatch = LabeledCodeRegex().Match(trimmed);
        string? rawEp = epMatch.Success ? epMatch.Groups[1].Value.Trim() : null;
        string? labeledEp = rawEp is not null && IsLikelyEndpoint(rawEp) ? rawEp : null;
        string? labeledCode = codeMatch.Success ? codeMatch.Groups[1].Value.Trim() : null;
        if (labeledEp is not null || labeledCode is not null)
        {
            return new SmartPasteResult(labeledEp, labeledCode);
        }

        string[] parts = trimmed.Split([' ', '\t', '\r', '\n', '|', ',', ';'], StringSplitOptions.RemoveEmptyEntries);
        if (parts.Length == 2)
        {
            if (IsLikelyEndpoint(parts[0]) && IsSixDigitCode(parts[1]))
            {
                return new SmartPasteResult(parts[0], parts[1]);
            }
            if (IsSixDigitCode(parts[0]) && IsLikelyEndpoint(parts[1]))
            {
                return new SmartPasteResult(parts[1], parts[0]);
            }
        }

        return new SmartPasteResult(null, null);
    }

    private static bool IsSixDigitCode(string s) =>
        s.Length == 6 && s.All(char.IsAsciiDigit);

    private static bool IsLikelyEndpoint(string s)
    {
        if (string.IsNullOrEmpty(s) || s.Length > 253 || s.Contains(' ')) return false;
        if (s.StartsWith('['))
        {
            int close = s.IndexOf(']');
            if (close < 0) return false;
            string after = s[(close + 1)..];
            if (after.Length == 0) return true;
            return after.StartsWith(':') && ushort.TryParse(after[1..], out ushort p) && p > 0;
        }
        int colon = s.LastIndexOf(':');
        if (colon > 0 && colon < s.Length - 1)
        {
            string host = s[..colon];
            return (host.Contains('.') || string.Equals(host, "localhost", StringComparison.OrdinalIgnoreCase))
                && ushort.TryParse(s[(colon + 1)..], out ushort p) && p > 0;
        }
        return s.Contains('.');
    }
}
