using System.Text;
using System.Text.Json;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.NativeStream;
using KenFutRemote.WinUI.Views;
using Xunit;

namespace KenFutRemote.WinUI.Tests;

public sealed class BridgeAndDoctorTests
{
    [Fact]
    public void SessionCapabilities_ResolveDefaultsAndPreserveLiveTransportSwitch()
    {
        Assert.True(KfrRdSessionCapabilities.DefaultRustDesk.LiveTransportSwitch);
        Assert.True(KfrRdSessionCapabilities.DefaultRustDesk.LiveFpsSwitch);
        Assert.False(KfrRdSessionCapabilities.DefaultMoonlight.LiveTransportSwitch);
        Assert.False(KfrRdSessionCapabilities.DefaultMoonlight.LiveFpsSwitch);
        Assert.True(KfrRdSessionCapabilities.DefaultMoonlight.Gamepad);

        Assert.Equal(
            KfrRdSessionCapabilities.DefaultMoonlight,
            KfrRdSessionCapabilities.Resolve(null, KfrRdPreferredEngine.ApolloMoonlight));
        Assert.Equal(
            KfrRdSessionCapabilities.DefaultRustDesk,
            KfrRdSessionCapabilities.Resolve(null, KfrRdPreferredEngine.RustDesk));

        const string json = """
        {
          "fps": 144,
          "rtt_ms": 9.4,
          "route_tag": "Direct",
          "codec": "HEVC",
          "width": 2560,
          "height": 1440,
          "bitrate_kbps": 48000,
          "engine": "apollo_moonlight",
          "rx_fps": 143,
          "decode_fps": 141,
          "last_frame_age_ms": 7,
          "last_peer_activity_age_ms": 14,
          "capabilities": {
            "live_fps_switch": false,
            "live_display_switch": false,
            "live_privacy_mode": false,
            "live_bitrate_switch": false,
            "live_transport_switch": false,
            "clipboard": false,
            "sas": false,
            "gamepad": true
          }
        }
        """;
        var stats = JsonSerializer.Deserialize<KfrRdSessionStats>(json);
        Assert.NotNull(stats);
        Assert.Equal(143, stats.RxFps);
        Assert.Equal(141, stats.DecodeFps);
        Assert.Equal(7UL, stats.LastFrameAgeMs);
        Assert.Equal(14UL, stats.LastPeerActivityAgeMs);
        Assert.Equal("高刷直连模式", stats.EngineLabel);
        Assert.False(stats.EffectiveCapabilities.LiveTransportSwitch);
        Assert.True(stats.EffectiveCapabilities.Gamepad);
    }

    [Fact]
    public void PreferredEngineSessionLabel_ReportsExplicitFallbackReasons()
    {
        Assert.Equal(
            "标准兼容模式（对端高清串流宿主未就绪，已自动回退）",
            KfrRdPreferredEngine.SessionLabel(KfrRdPreferredEngine.RustDesk, "peer_apollo_unavailable"));
        Assert.Equal(
            "标准兼容模式（高刷直连路径不可达，已自动回退）",
            KfrRdPreferredEngine.SessionLabel(KfrRdPreferredEngine.RustDesk, "route_unreachable"));
        Assert.Equal(
            "标准兼容模式",
            KfrRdPreferredEngine.SessionLabel(KfrRdPreferredEngine.RustDesk, null));
    }

    [Fact]
    public void BridgeDecodeEvent_ParsesQualityTelemetryAndTerminalBase64()
    {
        const string qualityJson = """
        {
          "type": "quality",
          "session_handle": 7,
          "rtt_ms": 18.5,
          "fps": 60,
          "decode_fps": 58,
          "bitrate_kbps": 15200,
          "last_peer_activity_age_ms": 95,
          "route_tag": "P2P",
          "transport_tier": "kfr_udp_fec"
        }
        """;
        var quality = KfrRdBridgeClient.DecodeEvent(qualityJson);
        Assert.NotNull(quality);
        Assert.Equal(7UL, quality.Handle);
        Assert.Equal(18.5, quality.RttMs);
        Assert.Equal(60, quality.Fps);
        Assert.Equal(58, quality.DecodeFps);
        Assert.Equal(15200, quality.BitrateKbps);
        Assert.Equal(95UL, quality.LastPeerActivityAgeMs);
        Assert.Equal("kfr_udp_fec", quality.TransportTier);

        string payloadB64 = Convert.ToBase64String(Encoding.UTF8.GetBytes("hello kfr"));
        var terminal = KfrRdBridgeClient.DecodeEvent(
            $$"""{"type":"terminal_output","handle":9,"terminal_id":1,"data_base64":"{{payloadB64}}"}""");
        Assert.NotNull(terminal);
        Assert.Equal("hello kfr", Encoding.UTF8.GetString(terminal.TerminalBytes!));

        var corruptTerminal = KfrRdBridgeClient.DecodeEvent(
            """{"type":"terminal_output","handle":9,"terminal_id":1,"data_base64":"%%%not-base64%%%"}""");
        Assert.NotNull(corruptTerminal);
        Assert.NotNull(corruptTerminal.Error);
    }

    [Fact]
    public void NetworkDoctorFormatter_DistinguishesAuthRequiredRejectedAndHandshakeDepths()
    {
        Assert.Equal("未配置", NetworkDoctorFormatter.FormatEndpointProbe(null));
        Assert.Equal(
            "TLS 可达（需登录验权） · 22 ms（HTTP 401）",
            NetworkDoctorFormatter.FormatProbeResult(true, 22.4, "http_auth_required", "HTTP 401"));
        Assert.Equal(
            "不可达 · 19 ms（HTTP 403 拒绝访问）",
            NetworkDoctorFormatter.FormatProbeResult(false, 19.0, "http_rejected", "HTTP 403 拒绝访问"));
        Assert.Equal(
            "不可达（入口拒绝）",
            NetworkDoctorFormatter.FormatProbeResult(false, null, "http_rejected", null));
        Assert.Equal(
            "握手正常 · 14 ms",
            NetworkDoctorFormatter.FormatUdpRelayProbe(new KfrRdUdpRelayProbe(true, true, null, 14, "udp_handshake")));
        Assert.Equal(
            "不可达（握手失败或无响应）",
            NetworkDoctorFormatter.FormatUdpRelayProbe(new KfrRdUdpRelayProbe(true, false, null, null, "udp_handshake")));
        Assert.Equal(
            "TCP 连通（未验握手） · 11 ms",
            NetworkDoctorFormatter.FormatProbeResult(true, 11.2, "tcp_connect", null));
        Assert.Equal(
            "可达 · 18 ms · 反射地址 198.51.100.12:51234",
            NetworkDoctorFormatter.FormatStunProbe(new KfrRdStunProbe(true, true, 18.0, "198.51.100.12:51234", null)));

        var directPaths = new KfrRdDirectPathsProbe(UsbWired: 1, LanV4: 2, TailscaleVip: 0, GlobalIpv6: 1);
        Assert.True(NetworkDoctorFormatter.HasAnyDirectPath(directPaths));
        Assert.Equal("USB 有线 · 局域网 IPv4 ×2 · 公网 IPv6", NetworkDoctorFormatter.FormatDirectPaths(directPaths));
        Assert.False(NetworkDoctorFormatter.HasAnyDirectPath(new KfrRdDirectPathsProbe()));
        Assert.Equal(
            "智能组网：运行中 · 高清串流宿主：已安装未运行",
            NetworkDoctorFormatter.FormatHostReady(new KfrRdHostReadyProbe(true, true, true, false)));
    }

    [Fact]
    public void ServerConfigWolAndDeviceIdParsing_ValidateFormatsAndRejectInvalidInput()
    {
        string json = """{"host":"id.example.test:21116","relay":"relay.example.test:21117","api":"https://api.example.test","key":"TEST_KEY"}""";
        Assert.True(RustDeskServerConfig.TryParse(json, out var fromJson));
        Assert.Equal("id.example.test:21116", fromJson.IdServer);
        Assert.Equal("TEST_KEY", fromJson.Key);

        string reversedB64 = new string(Convert.ToBase64String(Encoding.UTF8.GetBytes(json)).Reverse().ToArray());
        Assert.True(RustDeskServerConfig.TryParse(reversedB64, out var fromReversed));
        Assert.Equal(fromJson, fromReversed);

        string cnLines = "ID 服务器：id.example.test:21116\n中继服务器：relay.example.test:21117\nAPI 服务器：https://api.example.test\n公钥 Key：TEST_KEY";
        Assert.True(RustDeskServerConfig.TryParse(cnLines, out var fromLines));
        Assert.Equal(fromJson, fromLines);

        Assert.False(RustDeskServerConfig.TryParse("{\"relay\":\"only-relay\"}", out _));
        Assert.False(RustDeskServerConfig.TryParse("{\"host\":\"bad\\u0000host\"}", out _));

        Assert.Equal("AA:BB:CC:DD:EE:FF", WakeOnLanAddress.Normalize("aa-bb-cc-dd-ee-ff"));
        Assert.Equal("01:23:45:67:89:AB", WakeOnLanAddress.Normalize("0123.4567.89ab"));
        Assert.False(WakeOnLanAddress.IsValid("ZZ:BB:CC:DD:EE:FF"));
        Assert.False(WakeOnLanAddress.IsValid("AA:BB:CC"));

        Assert.Equal("123 456 789", KfrRdBridgeClient.FormatDeviceId("123456789"));
        Assert.Equal("123 456 789", KfrRdBridgeClient.FormatDeviceId("123 456 789"));
        Assert.Equal("—", KfrRdBridgeClient.FormatDeviceId("  "));
    }

    [Fact]
    public void UpdateCheckerSemVerAndAutoCheckThrottle_BehaveDeterministically()
    {
        Assert.True(AppUpdateChecker.TryParseSemVer("v1.2.3", out var stable));
        Assert.True(AppUpdateChecker.TryParseSemVer("1.2.3-beta.2+build9", out var pre));
        Assert.True(stable.CompareTo(pre) > 0);
        Assert.False(AppUpdateChecker.TryParseSemVer("1.2.3-", out _));

        var now = new DateTimeOffset(2026, 12, 25, 12, 0, 0, TimeSpan.Zero);
        Assert.True(AppUpdateChecker.ShouldAutoCheck(0, now));
        Assert.False(AppUpdateChecker.ShouldAutoCheck(now.AddHours(-23).ToUnixTimeMilliseconds(), now));
        Assert.True(AppUpdateChecker.ShouldAutoCheck(now.AddHours(-24).ToUnixTimeMilliseconds(), now));

        Assert.True(AppUpdateChecker.IsSafeHttpsUrl("https://github.com/IsKenKenYa/KenFutRemote/releases"));
        Assert.False(AppUpdateChecker.IsSafeHttpsUrl("http://example.test/file.exe"));
        Assert.False(AppUpdateChecker.IsSafeHttpsUrl("file:///C:/Windows/System32/calc.exe"));
    }

    [Fact]
    public void RemoteCursorDecodeAndVtTerminalScreen_HandleRealPayloads()
    {
        byte[] pixels = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
        string validB64 = Convert.ToBase64String(pixels);
        var decoded = RemoteHardwareCursorCache.Decode(42, 2, 2, 1, 1, validB64);
        Assert.NotNull(decoded);
        Assert.Equal(42, decoded.Id);
        Assert.Equal(16, decoded.Rgba.Length);

        // 越界尺寸与截断数据直接拒绝。
        Assert.Null(RemoteHardwareCursorCache.Decode(43, 0, 2, 0, 0, validB64));
        Assert.Null(RemoteHardwareCursorCache.Decode(44, 512, 512, 0, 0, validB64));
        Assert.Null(RemoteHardwareCursorCache.Decode(45, 2, 2, 0, 0, validB64[..^4]));

        var screen = new VtTerminalScreen(20, 5);
        screen.Append(Encoding.UTF8.GetBytes("\x1b[1;31mKFR\x1b[0m OK\r\nLINE2"), flush: true);
        var row0 = screen.ViewRow(0, 0);
        Assert.Equal("K", row0.Cells[0].Text);
        Assert.True(row0.Cells[0].Style.Bold);
        Assert.Equal("O", row0.Cells[4].Text);
        Assert.False(row0.Cells[4].Style.Bold);
        Assert.Equal("L", screen.ViewRow(1, 0).Cells[0].Text);
        Assert.Equal(1, screen.CursorRow);
        Assert.Equal(5, screen.CursorColumn);
    }
}
