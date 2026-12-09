using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace KenFutRemote.WinUI.Bridge;

public sealed record RustDeskServerConfig(
    [property: JsonPropertyName("id_server"), JsonRequired] string IdServer = "",
    [property: JsonPropertyName("relay_server"), JsonRequired] string RelayServer = "",
    [property: JsonPropertyName("api_server"), JsonRequired] string ApiServer = "",
    [property: JsonPropertyName("key"), JsonRequired] string Key = "")
{
    private static readonly UTF8Encoding Utf8 = new(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);

    public static bool TryParse(string? raw, out RustDeskServerConfig config)
    {
        config = new RustDeskServerConfig();
        if (string.IsNullOrWhiteSpace(raw)) return false;
        string text = raw.Trim();
        if (text.StartsWith('{')) return TryJson(text, out config);
        if (TryText(text, out config)) return true;

        string encoded = string.Concat(text.Where(character => !char.IsWhiteSpace(character)));
        foreach (string candidate in new[] { encoded, new string(encoded.Reverse().ToArray()) })
        {
            string normalized = candidate.Replace('-', '+').Replace('_', '/');
            if (normalized.Length % 4 == 1) continue;
            normalized = normalized.PadRight(normalized.Length + (4 - normalized.Length % 4) % 4, '=');
            try
            {
                if (TryJson(Utf8.GetString(Convert.FromBase64String(normalized)), out config)) return true;
            }
            catch (Exception error) when (error is FormatException or DecoderFallbackException) { continue; }
        }
        return false;
    }

    private static bool TryJson(string text, out RustDeskServerConfig config)
    {
        config = new RustDeskServerConfig();
        try
        {
            using JsonDocument document = JsonDocument.Parse(text);
            if (document.RootElement.ValueKind != JsonValueKind.Object) return false;
            var values = new Dictionary<string, string?>(StringComparer.OrdinalIgnoreCase);
            foreach (JsonProperty property in document.RootElement.EnumerateObject())
            {
                string? value = property.Value.ValueKind == JsonValueKind.String ? property.Value.GetString() : null;
                if (!values.TryAdd(property.Name, value)) return false;
            }
            return TryFields(values, out config);
        }
        catch (JsonException) { return false; }
    }

    private static bool TryText(string text, out RustDeskServerConfig config)
    {
        config = new RustDeskServerConfig();
        var values = new Dictionary<string, string?>(StringComparer.OrdinalIgnoreCase);
        foreach (string line in text.Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries))
        {
            if (string.IsNullOrWhiteSpace(line)) continue;
            int separator = line.IndexOfAny([':', '：', '=']);
            if (separator < 0) return false;
            string label = line[..separator].Trim();
            if (label.Length == 0 || !values.TryAdd(label, line[(separator + 1)..].Trim())) return false;
        }
        return values.Count > 0 && TryFields(values, out config);
    }

    private static bool TryFields(IReadOnlyDictionary<string, string?> fields, out RustDeskServerConfig config)
    {
        config = new RustDeskServerConfig();
        if (!TryValue(fields, ["host", "id", "id_server", "custom-rendezvous-server", "ID 服务器"], out string host) ||
            !TryValue(fields, ["relay", "relay_server", "relay-server", "中继服务器"], out string relay) ||
            !TryValue(fields, ["api", "api_server", "api-server", "API 服务器"], out string api) ||
            !TryValue(fields, ["key", "公钥 Key"], out string key) || string.IsNullOrWhiteSpace(host) ||
            host.Contains('\0') || relay.Contains('\0') || api.Contains('\0') || key.Contains('\0')) return false;
        config = new RustDeskServerConfig(host.Trim(), relay.Trim(), api.Trim(), key.Trim());
        return true;
    }

    private static bool TryValue(
        IReadOnlyDictionary<string, string?> fields, string[] aliases, out string value)
    {
        string[] keys = aliases.Where(fields.ContainsKey).ToArray();
        value = "";
        if (keys.Length == 0) return true;
        if (keys.Length != 1 || fields[keys[0]] is not { } field) return false;
        value = field;
        return true;
    }
}
