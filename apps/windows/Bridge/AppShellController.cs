// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Application shell coordinator (≤ 300 lines): bridges thin WinUI views to shared Rust `kfr_core.dll`
// (unified store, single-port :52888 host, PublicKeyAuth unattended connect, and system setup).

using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Security.Cryptography;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Media;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.SystemSetup;

namespace KenFutRemote.WinUI.Bridge;

internal sealed class AppShellController : IDisposable
{
    public const string LocalSelfId = "local-this-windows";

    public KfrUnifiedStoreClient Store { get; }
    public RustCoreControllerClient RustCore { get; }
    public WindowsUnifiedHost UnifiedHost { get; }
    public WindowsSystemSetupManager SystemSetup { get; }
    public WindowsDiagnosticsManager Diagnostics { get; }
    public AccountAuthClient AccountAuth { get; }
    public GpuDiagnosticReport GpuReport { get; }
    public RustPolicyVerdictDto? ClientPolicy { get; }
    public RustPolicyVerdictDto? HostPolicy { get; }

    public KfrAppStateDto State { get; private set; }
    public List<DeviceItem> ServerOwned { get; } = [];
    public List<DeviceItem> SharedDevices { get; } = [];
    public string TempAssistCode { get; private set; }
    public bool ShowAssistCode { get; set; } = true;
    public KeyboardMapping KeyboardMapping { get; private set; } = new();
    public event Action<KeyboardMapping>? KeyboardMappingChanged;

    public void SetKeyboardMapping(KeyboardMapping mapping)
    {
        if (KeyboardMapping == mapping) return;
        KeyboardMapping = mapping;
        KeyboardMappingChanged?.Invoke(mapping);
    }

    private CancellationTokenSource? _signalPollerCts;
    private readonly SemaphoreSlim _storeGate = new(1, 1);
    private bool _disposed;
    public string LanAddress { get; private set; }

    public AppShellController()
    {
        Store = new KfrUnifiedStoreClient();
        State = Store.GetState();
        LanAddress = $"{DetectLocalLanIp()}:52888";
        AppStrings.CurrentLanguage = State.Preferences.Language;

        RustCore = new RustCoreControllerClient();
        SystemSetup = new WindowsSystemSetupManager();
        Diagnostics = new WindowsDiagnosticsManager(Store.Info.DataDir, State.Preferences.DiagnosticsOptIn);
        AccountAuth = new AccountAuthClient(Store.Info.DataDir);
        GpuReport = IntelGpuDiagnostics.Run();

        string gpuName = GpuReport.PrimaryGpu?.Description ?? "Unknown GPU";
        if (RustCore.IsLoaded)
        {
            ClientPolicy = RustCore.EvaluateGpuPolicy("client", "windows", gpuName);
            HostPolicy = RustCore.EvaluateGpuPolicy("host", "windows", gpuName);
        }

        TempAssistCode = GenerateSixDigitCode();
        UnifiedHost = new WindowsUnifiedHost(msg => Diagnostics.Log("INFO", "host", msg, RustCore));
        WireHostControlEvents();
        // 静态画面帧率跟随偏好设置，越界值按 1..15 夹紧，避免把非法参数交给核心。
        UnifiedHost.StaticFps = (ushort)Math.Clamp((int)State.Preferences.StaticFps, 1, 15);
        StartHostIfStopped();
        StartSignalRelayPollerIfSignedIn();
    }

    private readonly SemaphoreSlim _hostControlGate = new(1, 1);
    private uint _activeVirtualDisplayId;

    private void EnqueueHostControl(Action action)
    {
        _ = Task.Run(async () =>
        {
            await _hostControlGate.WaitAsync();
            try { action(); }
            finally { _hostControlGate.Release(); }
        });
    }

    private readonly WindowsPrivacyScreenOverlay _privacyOverlay = new();

    private void WireHostControlEvents()
    {
        UnifiedHost.ClipboardImageReceived += pngBytes =>
        {
            UnifiedHost.ApplyRemoteClipboardPng(pngBytes);
        };
        UnifiedHost.SendSasRequested += () => EnqueueHostControl(() =>
        {
            string resp = KfrSidecarClient.CallLocalIpc("{\"op\":\"send_sas\"}");
            Diagnostics.Log("INFO", "host-ipc", $"SendSas -> kfrd: {resp}", RustCore);
        });
        UnifiedHost.PrivacyModeRequested += enabled => EnqueueHostControl(() =>
        {
            // 桌面态直接通过进程内 WDA_EXCLUDEFROMCAPTURE 遮罩即时生效，不依赖外部 kfrd 管道。
            _privacyOverlay.SetEnabled(enabled);
            Diagnostics.Log("INFO", "host-privacy", $"Desktop in-process PrivacyMode({enabled}) applied", RustCore);
        });
        UnifiedHost.SessionDisconnected += () => EnqueueHostControl(() =>
        {
            _privacyOverlay.SetEnabled(false);
            string resp = KfrSidecarClient.CallLocalIpc("{\"op\":\"session_disconnected\"}");
            Diagnostics.Log("INFO", "host-ipc", $"SessionDisconnected -> privacy off + kfrd: {resp}", RustCore);
        });
        UnifiedHost.VirtualDisplayToggleRequested += (enabled, width, height, refreshHz) => EnqueueHostControl(() =>
        {
            string? notice = null;
            bool changed = false;
            try
            {
                if (enabled && _activeVirtualDisplayId == 0)
                {
                    using var doc = System.Text.Json.JsonDocument.Parse(KfrSidecarClient.CallLocalIpc(
                        $"{{\"op\":\"attach_virtual_display\",\"width\":{width},\"height\":{height},\"refresh_hz\":{refreshHz},\"hidpi\":false}}"));
                    if (doc.RootElement.TryGetProperty("ok", out var okEl) && okEl.GetBoolean()
                        && doc.RootElement.TryGetProperty("payload", out var payload)
                        && payload.TryGetProperty("id", out var idEl))
                    {
                        _activeVirtualDisplayId = idEl.GetUInt32();
                        changed = true;
                    }
                    else notice = "无法开启虚拟屏，请检查远端虚拟显示驱动和系统服务。";
                }
                else if (!enabled && _activeVirtualDisplayId != 0)
                {
                    using var doc = System.Text.Json.JsonDocument.Parse(KfrSidecarClient.CallLocalIpc(
                        $"{{\"op\":\"detach_virtual_display\",\"id\":{_activeVirtualDisplayId}}}"));
                    if (doc.RootElement.TryGetProperty("ok", out var okEl) && okEl.GetBoolean())
                    {
                        _activeVirtualDisplayId = 0;
                        changed = true;
                    }
                    else notice = "无法关闭虚拟屏，请检查远端系统服务。";
                }
            }
            catch (Exception ex)
            {
                notice = "虚拟屏操作失败，请检查远端系统服务。";
                Diagnostics.Log("ERROR", "host-ipc", $"{notice} {ex.GetType().Name}", RustCore);
            }
            if (changed || notice is not null)
                UnifiedHost.RefreshDisplayTopology(_activeVirtualDisplayId != 0, notice);
        });
    }

    public async Task RefreshStateAsync()
    {
        await WithStateStoreAsync(static () => true);
    }

    public async Task<bool> WithStateStoreAsync(Func<bool> update)
    {
        await _storeGate.WaitAsync();
        try
        {
            if (_disposed) return false;
            var (ok, state) = await Task.Run(() => (update(), Store.GetState()));
            State = state;
            return ok;
        }
        finally { _storeGate.Release(); }
    }

    public void RefreshLanAddress() => LanAddress = $"{DetectLocalLanIp()}:52888";

    public void StartHostIfStopped()
    {
        if (!Store.IsOpen || UnifiedHost.IsRunning) return;
        uint w = (uint)Math.Max(1280, GpuReport.PrimaryDisplay.Width);
        uint h = (uint)Math.Max(720, GpuReport.PrimaryDisplay.Height);
        // Prefer exact DXGI physical output pixels (e.g. 2560x1440) over DPI-scaled logical dimensions.
        if (Rendering.D3D11VideoSurface.TryFindPrimaryHardwareOutput(
            out IntPtr f, out IntPtr a, out IntPtr o, out _, out int physW, out int physH))
        {
            if (physW >= 640 && physH >= 360)
            {
                w = (uint)physW;
                h = (uint)physH;
            }
            if (o != IntPtr.Zero) System.Runtime.InteropServices.Marshal.Release(o);
            if (a != IntPtr.Zero) System.Runtime.InteropServices.Marshal.Release(a);
            if (f != IntPtr.Zero) System.Runtime.InteropServices.Marshal.Release(f);
        }
        ushort maxFps = (ushort)Math.Clamp(GpuReport.PrimaryDisplay.RefreshHz, 60, 240);
        UnifiedHost.Start(Store, Environment.MachineName, TempAssistCode, w, h, maxFps, UnifiedHost.StaticFps);
        SystemSetup.RefreshFast();
    }

    public void RotateTempCode()
    {
        TempAssistCode = GenerateSixDigitCode();
        PushAssistConfigToHost();
    }

    public async Task<bool> SavePreferencesAsync(KfrPreferencesDto prefs)
    {
        var snapshot = prefs with { };
        if (!await WithStateStoreAsync(() =>
        {
            snapshot.HostPermissions = State.Preferences.HostPermissions;
            return Store.UpdatePreferences(snapshot);
        })) return false;
        AppStrings.CurrentLanguage = State.Preferences.Language;
        PushAssistConfigToHost();
        return true;
    }

    public void PushAssistConfigToHost()
    {
        byte pol = State.Preferences.AssistCodePolicy switch { "custom_only" => 1, "both" => 2, _ => 0 };
        UnifiedHost.UpdateAssistConfig(
            State.Preferences.AllowRemoteAssist,
            State.Preferences.AllowUnattendedPaired,
            pol, TempAssistCode, State.Preferences.CustomAssistCode);
    }

    public DeviceItem LocalDeviceItem => new()
    {
        Id = LocalSelfId,
        DisplayName = Environment.MachineName,
        Platform = DevicePlatform.Windows,
        IsOnline = true,
        Route = ConnectionRoute.L1DirectUdp,
        ResolutionHint = GpuReport.PrimaryDisplay.DisplayLabel,
        GpuHint = GpuReport.PrimaryGpu?.Description,
    };

    public List<DeviceItem> BuildOwnedDevices()
    {
        var list = new List<DeviceItem> { LocalDeviceItem };
        foreach (var h in State.SavedHosts)
        {
            list.Add(new DeviceItem
            {
                Id = h.Id,
                DisplayName = h.DisplayName,
                Platform = ParsePlatform(h.Platform),
                IsOnline = true,
                Route = ConnectionRoute.L1DirectUdp,
                ObservedAddress = h.Endpoint,
                LanDirectSpkiPin = h.SpkiSha256Hex,
                ResolutionHint = h.Paired ? "已配对 · 免码直连" : "局域网直连",
            });
        }
        foreach (var s in ServerOwned)
        {
            if (list.All(x => !string.Equals(x.Id, s.Id, StringComparison.OrdinalIgnoreCase))) list.Add(s);
        }
        return list;
    }

    public StreamSettings CurrentStreamSettings() => new()
    {
        Codec = State.Preferences.PreferredCodec.ToLowerInvariant() switch
        {
            "h264" => VideoCodec.H264,
            "av1" => VideoCodec.Av1,
            _ => VideoCodec.Hevc,
        },
        TargetFps = State.Preferences.TargetFps,
        BitrateKbps = State.Preferences.BitrateMbps * 1000,
        StaticFps = UnifiedHost.StaticFps,
        ServerUrl = State.Preferences.ServerUrl,
    };

    public async Task<(bool Ok, string Message, SavedDirectHostDto? Host)> PairAndSaveHostAsync(
        string endpoint, string code, string customAlias)
    {
        var res = await Store.DirectConnectAsync(endpoint, code, pairPermanently: true, Environment.MachineName);
        if (!res.Ok || !res.Accepted) return (false, FormatConnectError(res), null);

        if (!string.IsNullOrWhiteSpace(customAlias))
        {
            bool aliasSaved = await WithStateStoreAsync(() => Store.UpsertHost(new SavedDirectHostDto
            {
                Id = res.Endpoint,
                Endpoint = res.Endpoint,
                DisplayName = customAlias,
                Platform = res.HostPlatform,
                SpkiSha256Hex = res.SpkiSha256Hex,
                Paired = res.Paired,
            }));
            if (!aliasSaved) return (false, "已连接设备，但保存别名失败。", null);
        }
        else await RefreshStateAsync();
        var saved = State.SavedHosts.FirstOrDefault(h => h.Endpoint == res.Endpoint);
        string msg = res.Paired
            ? $"✓ 已永久配对「{saved?.DisplayName ?? res.HostDisplayName}」，以后点击进入远控免码秒连！"
            : $"✓ 已验证并保存「{saved?.DisplayName ?? res.HostDisplayName}」（对端升级后将自动支持免码）。";
        return (true, msg, saved);
    }

    public async Task<(bool Ok, string Message, DeviceItem? Target)> TemporaryAssistAuthAsync(string endpoint, string code)
    {
        if (code.Length != 6 || !code.All(char.IsAsciiDigit))
            return (false, "请输入 6 位数字验证码。", null);
        var res = await Store.DirectConnectAsync(endpoint, code, pairPermanently: false, Environment.MachineName);
        if (!res.Ok || !res.Accepted || string.IsNullOrEmpty(res.SessionId))
            return (false, FormatConnectError(res), null);
        return (true, $"已进入一次性协助：{res.HostDisplayName}", ToStreamDevice("assist-" + res.Endpoint, res.HostDisplayName, res));
    }

    public async Task<ElevatedActionResult> RunSystemFixAsync(bool includeLegacyCleanup)
    {
        var res = includeLegacyCleanup
            ? await SystemSetup.RunCleanupAndFirewallAsync()
            : await SystemSetup.RunSetupFirewallAsync();
        if (res.Ok) await Task.Run(StartHostIfStopped);
        return res;
    }

    public async Task<(bool Ok, string Msg)> AccountAuthAsync(string url, string user, string pass, string? invite, bool register, string? totpCode = null)
    {
        try
        {
            if (register) await AccountAuth.RegisterAsync(url, user, pass, invite);
            else await AccountAuth.LoginAsync(url, user, pass, totpCode: totpCode);
            await SyncAccountDevicesAsync();
            StartSignalRelayPollerIfSignedIn();
            return (true, "登录并同步设备成功");
        }
        catch (Exception ex) { return (false, ex.Message); }
    }

    public async Task<bool> RevokeAccountDeviceAsync(string deviceId)
    {
        if (!AccountAuth.IsSignedIn) return false;
        bool ok = await AccountAuth.RevokeMyDeviceAsync(deviceId);
        if (ok) await SyncAccountDevicesAsync();
        return ok;
    }

    public async Task SyncAccountDevicesAsync()
    {
        if (!AccountAuth.IsSignedIn) return;
        var (owned, shared) = await AccountAuth.ListMyDevicesAsync();
        ServerOwned.Clear(); ServerOwned.AddRange(owned);
        SharedDevices.Clear(); SharedDevices.AddRange(shared);
    }

    public void StopSignalRelayPoller()
    {
        _signalPollerCts?.Cancel();
        _signalPollerCts?.Dispose();
        _signalPollerCts = null;
    }

    public void StartSignalRelayPollerIfSignedIn()
    {
        StopSignalRelayPoller();
        if (!AccountAuth.IsSignedIn || !Store.IsOpen || string.IsNullOrWhiteSpace(Store.Info.Ed25519PubHex)) return;

        var cts = new CancellationTokenSource();
        _signalPollerCts = cts;
        string deviceId = Store.Info.LocalDeviceId;
        string pubHex = Store.Info.Ed25519PubHex;
        _ = Task.Run(async () =>
        {
            PresenceTokenDto? presence = null;
            try
            {
                await AccountAuth.RegisterMyDeviceAsync(deviceId, Environment.MachineName, "windows", pubHex, cts.Token);
            }
            catch (Exception ex) { Diagnostics.Log("WARN", "signal", $"注册设备失败：{ex.Message}", RustCore); }

            while (!cts.Token.IsCancellationRequested && AccountAuth.IsSignedIn)
            {
                try
                {
                    long now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
                    if (presence is null || presence.ExpiresAtUnix <= now + 15)
                    {
                        presence = await AccountAuth.AuthenticateDevicePresenceAsync(
                            deviceId,
                            pubHex,
                            ch => Store.SignSignalChallengeHex(ch.DeviceId, ch.NonceHex, ch.ExpiresAtUnix),
                            cts.Token);
                    }
                    var events = await AccountAuth.PollSignalEventsAsync(deviceId, presence.Token, cts.Token);
                    foreach (var ev in events)
                    {
                        if (!string.Equals(ev.Message.Type, "relay_ticket_issued", StringComparison.Ordinal)) continue;
                        if (string.IsNullOrWhiteSpace(ev.Message.TicketId) ||
                            string.IsNullOrWhiteSpace(ev.Message.SessionId) ||
                            string.IsNullOrWhiteSpace(ev.Message.ClientDeviceId) ||
                            string.IsNullOrWhiteSpace(ev.PeerPublicKeyEd25519) ||
                            string.IsNullOrWhiteSpace(ev.RelayAddr) ||
                            string.IsNullOrWhiteSpace(ev.RelaySpkiPinHex)) continue;
                        ushort? maxPerms = ev.Access?.IsOwner == true
                            ? (ushort)0x01FF
                            : ev.Access?.EffectivePermission?.ToLowerInvariant() switch
                            {
                                "view_only" => (ushort)0x0001,
                                "control" => (ushort)0x004F,
                                "admin" => (ushort)0x01FF,
                                _ => null,
                            };
                        if (maxPerms is null || !AccountAuth.IsSignedIn || cts.Token.IsCancellationRequested) continue;
                        _ = UnifiedHost.AuthorizeAndAttachRelayAsync(
                            ev.Message.SessionId,
                            ev.Message.ClientDeviceId,
                            ev.PeerPublicKeyEd25519,
                            ev.RelayAddr,
                            ev.Message.TicketId,
                            ev.RelaySpkiPinHex,
                            maxPerms.Value);
                    }
                }
                catch (OperationCanceledException) { break; }
                catch (Exception ex)
                {
                    presence = null;
                    Diagnostics.Log("WARN", "signal", $"信令中转轮询异常：{ex.Message}", RustCore);
                }
                try { await Task.Delay(TimeSpan.FromSeconds(2), cts.Token); }
                catch (OperationCanceledException) { break; }
            }
        }, cts.Token);
    }

    public static DeviceItem ToStreamDevice(
        string id, string fallbackName, DirectConnectResultDto res, SharePermission? sharePermission = null) => new()
    {
        Id = id,
        DisplayName = string.IsNullOrWhiteSpace(fallbackName) ? res.HostDisplayName : fallbackName,
        Platform = ParsePlatform(res.HostPlatform),
        IsOnline = true,
        Route = ConnectionRoute.L1DirectUdp,
        ObservedAddress = res.MediaEndpoint,
        LanDirectSpkiPin = res.SpkiSha256Hex,
        LanDirectSessionId = res.SessionId,
        SharePermission = sharePermission,
    };

    public static string FormatConnectError(DirectConnectResultDto res) => res.Reason switch
    {
        "incorrect_passcode" => "6 位验证码不正确，请核对对方屏幕上的最新验证码。",
        "incoming_disabled" => "对方尚未开启「允许协助」，请先在对端打开开关。",
        "rate_limited" => "验证码连续错误次数过多，请等待 30 秒后重试。",
        "unpaired_client" => "本机尚未与对方完成配对（或授权已被撤销），请输入 6 位验证码重新配对。",
        "unattended_disabled" => "对方已关闭「免码无人值守直连」开关。",
        _ => res.Error ?? res.Reason ?? "连接超时或被拒绝。",
    };

    public static DevicePlatform ParsePlatform(string? p) => (p ?? "").ToLowerInvariant() switch
    {
        "macos" => DevicePlatform.Macos,
        "linux" => DevicePlatform.Linux,
        "ios" => DevicePlatform.Ios,
        "android" => DevicePlatform.Android,
        _ => DevicePlatform.Windows,
    };

    private static string? _cachedLanIp;
    private static long _cachedLanIpTicks;

    public static void InvalidateLanIpCache() => _cachedLanIpTicks = 0;

    public static string DetectLocalLanIp()
    {
        long now = Environment.TickCount64;
        if (_cachedLanIp is not null && now - _cachedLanIpTicks < 30_000)
            return _cachedLanIp;
        try
        {
            foreach (var ni in NetworkInterface.GetAllNetworkInterfaces())
            {
                if (ni.OperationalStatus != OperationalStatus.Up || ni.NetworkInterfaceType == NetworkInterfaceType.Loopback) continue;
                foreach (var ua in ni.GetIPProperties().UnicastAddresses)
                {
                    if (ua.Address.AddressFamily == AddressFamily.InterNetwork && !IPAddress.IsLoopback(ua.Address))
                    {
                        _cachedLanIp = ua.Address.ToString();
                        _cachedLanIpTicks = now;
                        return _cachedLanIp;
                    }
                }
            }
        }
        catch (NetworkInformationException ex)
        {
            System.Diagnostics.Trace.TraceError($"读取本机网络接口失败：{ex.Message}");
        }
        return _cachedLanIp ?? "127.0.0.1";
    }

    private static string GenerateSixDigitCode() => RandomNumberGenerator.GetInt32(0, 1_000_000).ToString("D6");

    public void Dispose()
    {
        _storeGate.Wait();
        try
        {
            if (_disposed) return;
            _disposed = true;
            DisposeResources();
        }
        finally { _storeGate.Release(); }
    }

    private void DisposeResources()
    {
        _signalPollerCts?.Cancel();
        _signalPollerCts?.Dispose();
        _signalPollerCts = null;
        _privacyOverlay.Dispose();
        UnifiedHost.Dispose();
        RustCore.Dispose();
        Store.Dispose();
    }
}
