// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Live streaming window (≤ 350 lines): hosts shared `D3D11VideoSurface` (remote D3D11VA decode or local preview),
// collapsible 6-stage Rust Telemetry OSD, and aspect-fit mouse/keyboard forwarding via `StreamInputRouter`.

using System.Runtime.InteropServices;
using System.Text.Json;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Media;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.NativeStream;
using KenFutRemote.WinUI.Rendering;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.Graphics;
using WinRT.Interop;

namespace KenFutRemote.WinUI.Views;

public sealed partial class StreamSessionWindow : Window
{
    private const uint WDA_NONE = 0x0;
    private const uint WDA_EXCLUDEFROMCAPTURE = 0x00000011;
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE = 20;

    [DllImport("user32.dll")]
    private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private readonly ActiveStreamSession _session;
    private readonly bool _allowTearing;
    private readonly int _displayRefreshHz;
    private readonly RustCoreControllerClient? _rustCore;
    private readonly WindowsDiagnosticsManager? _diagnostics;
    private readonly KfrUnifiedStoreClient? _store;
    private readonly AccountAuthClient? _accountAuth;
    private readonly bool _forceRelay;
    private readonly Action<string> _onDisconnected;
    private readonly StreamInputRouter _inputRouter;
    private readonly WindowsFileClipboardOfferController _fileClipboardOffer = new();
    private readonly DispatcherTimer _timingPollTimer;
    private readonly StreamFloatingCapsuleBar _capsuleBar;

    private LocalSurfacePreview? _preview;
    private WindowsRemoteMediaClient? _remoteClient;
    private DirectFlipStreamWindow? _directFlipWindow;
    private Win32KeyboardHook? _keyboardHook;
    private MediaTimingSnapshotDto? _lastTimingSnapshot;
    private bool _excludeSelfFromCapture = true;
    private bool _showTelemetryOsd;
    private bool _remotePrivacyEnabled;
    private bool _remoteVirtualDisplayEnabled;
    private bool _remoteAudioMuted;
    private bool _isFullScreen;
    private int _activeTargetFps;
    private uint _activeBitrateKbps;
    private bool _disconnectNotified;
    private bool _started;
    private uint _lastLocalClipboardSeq;
    private string _lastSyncedClientClipboard = "";
    private ulong _clientClipMsgSeq;
    private int _clipSyncBusy;

    private bool IsLocalPreview => string.Equals(_session.Device.Id, "local-this-windows", StringComparison.Ordinal);
    private bool AllowRemoteInput => !IsLocalPreview && _session.EffectivePermission != SharePermission.ViewOnly;

    public StreamSessionWindow(
        ActiveStreamSession session, bool allowTearing, int displayRefreshHz,
        RustCoreControllerClient? rustCore, RustPolicyVerdictDto? clientPolicyVerdict,
        WindowsDiagnosticsManager? diagnostics, Action<string> onDisconnected,
        KfrUnifiedStoreClient? store = null, AccountAuthClient? accountAuth = null, bool forceRelay = false)
    {
        _session = session;
        _allowTearing = allowTearing;
        _displayRefreshHz = displayRefreshHz > 0 ? displayRefreshHz : session.Settings.TargetFps;
        _rustCore = rustCore;
        _diagnostics = diagnostics;
        _store = store;
        _accountAuth = accountAuth;
        _forceRelay = forceRelay;
        _onDisconnected = onDisconnected;
        _timingPollTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(250) };
        _timingPollTimer.Tick += OnTimingPollTick;

        InitializeComponent();
        _inputRouter = new StreamInputRouter(VideoInputSurface, session.Device.Platform);
        _activeTargetFps = Math.Clamp(session.Settings.TargetFps, 30, 240);
        _activeBitrateKbps = (uint)Math.Clamp(session.Settings.BitrateKbps, 2000, 500_000);

        Title = AppStrings.F("stream.title", session.Device.DisplayName);
        AppWindow.Resize(new SizeInt32(1280, 760));
        string icoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (File.Exists(icoPath)) AppWindow.SetIcon(icoPath);

        IntPtr hwnd = WindowNative.GetWindowHandle(this);
        int dark = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));
        if (!IsLocalPreview)
        {
            _keyboardHook = new Win32KeyboardHook(
                hwnd,
                swapCtrlCmd: session.Device.Platform == DevicePlatform.Macos,
                shouldCapture: () => AllowRemoteInput && _remoteClient is not null,
                onKeyEvent: (sc, down, mods) => _remoteClient?.SendKey(sc, down, mods));
            _keyboardHook.Install();
        }
        string initialRoute = session.NegotiatedRoute switch
        {
            ConnectionRoute.L1DirectUdp => "L1 Direct",
            ConnectionRoute.L2QuicRelay => "L2 QUIC Relay",
            _ => "L3 TLS 443",
        };
        _capsuleBar = new StreamFloatingCapsuleBar(
            deviceName: session.Device.DisplayName,
            initialRouteLabel: initialRoute,
            codecName: session.Settings.CodecDisplayName,
            initialTargetFps: _activeTargetFps,
            initialBitrateKbps: _activeBitrateKbps,
            isLocalPreview: IsLocalPreview,
            onSelectDisplay: idx => SendLiveReconfigure(displayIndex: idx),
            onSelectPreset: (fps, kbps) => SendLiveReconfigure(fps: fps, bitrateKbps: kbps),
            onTogglePrivacy: TogglePrivacy,
            onToggleVirtualDisplay: ToggleVirtualDisplay,
            onToggleMute: ToggleRemoteMute,
            onSendKeyChord: SendSystemKeyChord,
            onRefreshKeyframe: () => _remoteClient?.SendControlJson("{\"type\":\"request_keyframe\",\"reason\":\"manual_refresh\"}"),
            onOpenFileTransfer: OpenFileTransferWindow,
            onOpenTerminal: OpenTerminalWindow,
            onOpenPortForward: OpenPortForwardWindow,
            onToggleOsd: ToggleOsd,
            onToggleExcludeSelf: ToggleExcludeSelf,
            onOpenDirectFlip: OpenDirectFlipHwnd,
            onToggleFullscreen: ToggleFullScreen,
            onDisconnect: Close,
            onReturnFocus: RestoreVideoFocus);
        FloatingCapsuleHost.Children.Add(_capsuleBar.RootElement);

        if (IsLocalPreview)
        {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            _capsuleBar.SetStatusText($"{session.Settings.CodecDisplayName} · 目标 {_activeTargetFps} FPS · 启动中…");
        }
        else
        {
            _capsuleBar.SetStatusText($"正在连接远端 ({session.Device.ObservedAddress ?? ":52888"})…");
        }
        OsdPolicyLine.Text = clientPolicyVerdict is not null
            ? $"Rust Policy: {clientPolicyVerdict.MatchedRuleId ?? "DefaultProfile"} (max {clientPolicyVerdict.MaxFps} FPS)"
            : "Rust Policy: unavailable";

        Activated += (_, args) =>
        {
            if (args.WindowActivationState == WindowActivationState.Deactivated && _remoteClient is not null)
                _inputRouter.ReleaseAllInputs(_remoteClient);
        };
        Closed += OnWindowClosed;
        StreamSwapChainPanel.Loaded += (_, _) =>
        {
            if (_started) return;
            _started = true;
            if (IsLocalPreview) StartPreview();
            else StartRemoteClient();
        };
    }

    private async void StartRemoteClient()
    {
        StopRemoteClient();
        ErrorOverlay.Visibility = Visibility.Collapsed;
        string endpoint = _session.Device.ObservedAddress ?? "";
        string spkiPin = _session.Device.LanDirectSpkiPin ?? "";
        string sid = _session.Device.LanDirectSessionId ?? _session.Id;
        bool hasDirect = !string.IsNullOrWhiteSpace(endpoint) && !string.IsNullOrWhiteSpace(spkiPin);
        bool hasRelayAccount = _accountAuth is { IsSignedIn: true } && _store is { IsOpen: true };

        _capsuleBar.SetStatusText(_forceRelay
            ? "已启用强制中转模式，正在向服务器申请 RelayTicket…"
            : hasDirect && !hasRelayAccount
                ? $"正在直连远端 ({endpoint})…"
                : "正在探测直连路径（最长 2.5 秒），失败将自动切换中转…");

        string relaySessionId = "relay-" + Guid.NewGuid().ToString("N");
        var decision = await WindowsRelayFallbackScheduler.DecideRouteAsync(
            _forceRelay,
            hasDirect,
            hasRelayAccount,
            async timeoutMs =>
            {
                if (_store is null || string.IsNullOrWhiteSpace(endpoint)) return true;
                var probe = await _store.ProbeHostAsync(endpoint, timeoutMs);
                return probe.Online;
            },
            () => _accountAuth!.RequestRelayTicketsAsync(
                relaySessionId,
                _session.Device.Id,
                _store!.Info.LocalDeviceId),
            attemptStunPunchAsync: async () =>
            {
                if (_store is null || string.IsNullOrWhiteSpace(endpoint)) return null;
                var res = await _store.DirectConnectWithCandidatesAsync(
                    endpoint,
                    [endpoint],
                    "0000000000000000",
                    null,
                    false,
                    Environment.MachineName,
                    2500);
                return res.Ok && res.Accepted && !string.IsNullOrWhiteSpace(res.MediaEndpoint)
                    ? res.MediaEndpoint
                    : null;
            });

        if (_disconnectNotified) return;
        if (!string.IsNullOrWhiteSpace(decision.ErrorMessage))
        {
            ErrorDetailText.Text = decision.ErrorMessage;
            ErrorOverlay.Visibility = Visibility.Visible;
            _capsuleBar.SetStatusText("远端连接失败");
            return;
        }

        uint pxW = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualWidth * StreamSwapChainPanel.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualHeight * StreamSwapChainPanel.CompositionScaleY));

        var client = new WindowsRemoteMediaClient(
            (state, detail) => DispatcherQueue.TryEnqueue(() =>
            {
                string localized = AppStrings.MediaStatus(detail);
                if (state == 1)
                {
                    _capsuleBar.SetStatusText(localized);
                }
                else if (state == 2)
                {
                    ErrorOverlay.Visibility = Visibility.Collapsed;
                    _capsuleBar.SetStatusText($"{localized} · 等待首帧…", isHealthy: true);
                }
                else if (state is 3 or 4)
                {
                    ErrorDetailText.Text = string.IsNullOrWhiteSpace(localized)
                        ? $"连接远端 ({endpoint}) 失败或超时，请确认对端已在线并放行 UDP 52888。"
                        : localized;
                    ErrorOverlay.Visibility = Visibility.Visible;
                    _capsuleBar.SetStatusText(AppStrings.MediaStatus("media_session_closed"));
                }
            }),
            t =>
            {
                if (t.CaptureWidth > 0 && t.CaptureHeight > 0)
                {
                    _inputRouter.RemoteVideoWidth = t.CaptureWidth;
                    _inputRouter.RemoteVideoHeight = t.CaptureHeight;
                }
                UpdateTelemetryHud(t, isRemote: true);
            });

        try
        {
            client.ControlMessageReceived += OnRemoteControlMessage;
            bool connected;
            if (decision.UseRelay && decision.RelayTicket is { } relay)
            {
                _capsuleBar.SetRouteLabel("L2 QUIC Relay");
                int prepRc = _store?.PrepareRelayIdentity(relay.SessionId, relay.HostPublicKeyEd25519) ?? -1;
                if (prepRc != 0)
                {
                    client.Dispose();
                    ErrorDetailText.Text = AppStrings.MediaStatus("relay_identity_untrusted");
                    ErrorOverlay.Visibility = Visibility.Visible;
                    return;
                }
                connected = client.StartAndConnectRelay(
                    StreamSwapChainPanel, pxW, pxH,
                    StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY,
                    relay.RelayAddr, relay.ClientTicket.TicketId, relay.RelaySpkiPinHex, relay.SessionId,
                    0, 0,
                    (ushort)Math.Clamp(_session.Settings.TargetFps, 30, 240),
                    (uint)Math.Clamp(_session.Settings.BitrateKbps, 2000, 500_000));
            }
            else
            {
                string targetEndpoint = !string.IsNullOrWhiteSpace(decision.StunDirectEndpoint)
                    ? decision.StunDirectEndpoint
                    : endpoint;
                bool isStunDirect = !string.IsNullOrWhiteSpace(decision.StunDirectEndpoint);
                if (!hasDirect && !isStunDirect)
                {
                    client.Dispose();
                    ErrorDetailText.Text = "缺少远端地址或安全指纹，请重新发起连接。";
                    ErrorOverlay.Visibility = Visibility.Visible;
                    return;
                }
                _capsuleBar.SetRouteLabel(isStunDirect ? "L1 STUN Direct" : "L1 Direct");
                // 局域网直连默认 enableE2ee = false（TLS 1.3 + TOFU 指纹已提供传输加密）；STUN 跨网直连强制开启 E2EE。
                connected = client.StartAndConnect(
                    StreamSwapChainPanel, pxW, pxH,
                    StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY,
                    targetEndpoint, spkiPin, sid, 0, 0,
                    (ushort)Math.Clamp(_session.Settings.TargetFps, 30, 240),
                    (uint)Math.Clamp(_session.Settings.BitrateKbps, 2000, 500_000),
                    _session.Settings.StaticFps,
                    enableE2ee: isStunDirect);
            }

            if (connected)
            {
                _remoteClient = client;
                _lastLocalClipboardSeq = WindowsUnifiedHost.CurrentClipboardSequenceNumber();
                _timingPollTimer.Start();
            }
            else client.Dispose();
        }
        catch (Exception ex)
        {
            client.Dispose();
            ErrorDetailText.Text = ex.Message;
            ErrorOverlay.Visibility = Visibility.Visible;
        }
    }

    private void OnTimingPollTick(object? sender, object e)
    {
        if (_remoteClient is null) return;
        PollLocalClipboardToRemote();
        var snap = _remoteClient.GetTimingSnapshot();
        if (snap is null) return;
        _lastTimingSnapshot = snap;
        if (_showTelemetryOsd && snap.Samples > 0)
        {
            OsdTimingLine.Text =
                $"Recv {MediaTimingSnapshotDto.FormatUsAsMs(snap.RecvToAssembly.P50)}/{MediaTimingSnapshotDto.FormatUsAsMs(snap.RecvToAssembly.P90)}ms | " +
                $"Decode {MediaTimingSnapshotDto.FormatUsAsMs(snap.Decode.P50)}/{MediaTimingSnapshotDto.FormatUsAsMs(snap.Decode.P90)}ms | " +
                $"Render {MediaTimingSnapshotDto.FormatUsAsMs(snap.Render.P50)}/{MediaTimingSnapshotDto.FormatUsAsMs(snap.Render.P90)}ms";
            OsdBottleneckLine.Text =
                $"Samples {snap.Samples} | Dropped {snap.Dropped} | JankCause: {snap.LastJank}";
        }
    }

    private void StartPreview()
    {
        StopPreview();
        ErrorOverlay.Visibility = Visibility.Collapsed;
        uint pxW = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualWidth * StreamSwapChainPanel.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualHeight * StreamSwapChainPanel.CompositionScaleY));

        var preview = new LocalSurfacePreview();
        preview.TelemetryUpdated += t => UpdateTelemetryHud(t, isRemote: false);
        preview.ErrorOccurred += err => DispatcherQueue.TryEnqueue(() =>
        {
            ErrorDetailText.Text = err;
            ErrorOverlay.Visibility = Visibility.Visible;
        });

        try
        {
            preview.StartForSwapChainPanel(
                StreamSwapChainPanel, pxW, pxH,
                StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY,
                _session.Settings.TargetFps);
            _preview = preview;
        }
        catch (Exception ex)
        {
            preview.Dispose();
            ErrorDetailText.Text = ex.Message;
            ErrorOverlay.Visibility = Visibility.Visible;
        }
    }

    private void UpdateTelemetryHud(LoopbackTelemetry t, bool isRemote)
    {
        string jank = ClassifyLoopbackJank(_rustCore, t);
        _diagnostics?.RecordPerfSample(t.RenderFps, t.CaptureFps, t.RenderMs, t.CaptureMs, t.CaptureWidth, t.CaptureHeight, t.PixelFormat, jank);
        DispatcherQueue.TryEnqueue(() =>
        {
            double p50Ms = _lastTimingSnapshot is { Samples: > 0 } s
                ? (s.RecvToAssembly.P50 + s.Decode.P50 + s.Render.P50) / 1000.0
                : t.RenderMs;
            string extra = isRemote
                ? $"{t.RenderFps:F0} FPS · {p50Ms:F1}ms · {t.CaptureWidth}×{t.CaptureHeight}"
                : $"{t.RenderFps:F0} FPS (采集 {t.CaptureFps:F0}) · {t.CaptureWidth}×{t.CaptureHeight}";
            _capsuleBar.UpdateTelemetry(t.RenderFps, p50Ms, extra);
            if (_showTelemetryOsd)
            {
                OsdFpsLine.Text = $"Render {t.RenderFps:F1} FPS | Display {_displayRefreshHz} Hz";
                OsdTimingLine.Text = $"Render {t.RenderMs:F2} ms | Capture {t.CaptureMs:F2} ms | Drop {t.DroppedFrames}";
                OsdBottleneckLine.Text = $"Surface: {t.CaptureWidth}×{t.CaptureHeight} {t.PixelFormat} | Bottleneck: {jank}";
            }
        });
    }

    internal static string ClassifyLoopbackJank(RustCoreControllerClient? rustCore, LoopbackTelemetry t)
    {
        if (t.DroppedFrames == 0 && t.RenderMs <= 4.5 && t.CaptureMs <= 8.0) return "healthy";
        if (rustCore is { IsLoaded: true, HasM2Exports: true })
            return rustCore.ClassifyJank((ulong)Math.Max(0, t.CaptureMs * 1000), 0, 0, 0, 0, (ulong)Math.Max(0, t.RenderMs * 1000), t.DroppedFrames);
        return t.DroppedFrames > 4 ? "frame_loss" : (t.RenderMs > 6.5 ? "render" : "capture");
    }

    private void StopPreview() { _preview?.Dispose(); _preview = null; }
    private void StopRemoteClient()
    {
        _timingPollTimer.Stop();
        _lastTimingSnapshot = null;
        _remoteClient?.Dispose();
        _remoteClient = null;
    }

    private void OnSwapChainPanelSizeChanged(object sender, SizeChangedEventArgs e)
    {
        uint w = (uint)Math.Max(64, Math.Round(e.NewSize.Width * StreamSwapChainPanel.CompositionScaleX));
        uint h = (uint)Math.Max(64, Math.Round(e.NewSize.Height * StreamSwapChainPanel.CompositionScaleY));
        _preview?.RequestResize(w, h, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
        _remoteClient?.RequestResize(w, h, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
    }

    private void OnSwapChainPanelScaleChanged(SwapChainPanel sender, object args)
    {
        uint w = (uint)Math.Max(64, Math.Round(sender.ActualWidth * sender.CompositionScaleX));
        uint h = (uint)Math.Max(64, Math.Round(sender.ActualHeight * sender.CompositionScaleY));
        _preview?.RequestResize(w, h, sender.CompositionScaleX, sender.CompositionScaleY);
        _remoteClient?.RequestResize(w, h, sender.CompositionScaleX, sender.CompositionScaleY);
    }

    private void OnVideoPointerMoved(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null) _inputRouter.OnPointerMoved(_remoteClient, e); }
    private void OnVideoPointerPressed(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null) _inputRouter.OnPointerPressed(_remoteClient, e); }
    private void OnVideoPointerReleased(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null) _inputRouter.OnPointerReleased(_remoteClient, e); }
    private void OnVideoPointerCaptureLost(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null) _inputRouter.OnPointerCaptureLost(_remoteClient); }
    private void OnVideoPointerWheelChanged(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null) _inputRouter.OnPointerWheelChanged(_remoteClient, e); }
    private void OnRootPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        // WH_KEYBOARD_LL 钩子已安装时会直接拦截并转发；此隧道事件作为钩子不可用时的同步兜底，
        // 同时阻止 Space / Enter / Tab 等按键误触发顶部工具栏按钮。
        e.Handled = true;
        if (_keyboardHook is null) _inputRouter.OnKey(_remoteClient, e, true);
    }

    private void OnRootPreviewKeyUp(object sender, KeyRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        e.Handled = true;
        if (_keyboardHook is null) _inputRouter.OnKey(_remoteClient, e, false);
    }

    private void RestoreVideoFocus() => VideoInputSurface.Focus(FocusState.Programmatic);

    private void OnVideoKeyDown(object sender, KeyRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null && _keyboardHook is null) { e.Handled = true; _inputRouter.OnKey(_remoteClient, e, true); } }
    private void OnVideoKeyUp(object sender, KeyRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null && _keyboardHook is null) { e.Handled = true; _inputRouter.OnKey(_remoteClient, e, false); } }

    private void SendLiveReconfigure(int? fps = null, uint? bitrateKbps = null, uint? displayIndex = null)
    {
        if (fps.HasValue) _activeTargetFps = Math.Clamp(fps.Value, 30, 240);
        if (bitrateKbps.HasValue) _activeBitrateKbps = Math.Clamp(bitrateKbps.Value, 2000u, 500_000u);
        uint w = _inputRouter.RemoteVideoWidth >= 320 ? (uint)_inputRouter.RemoteVideoWidth : 1920u;
        uint h = _inputRouter.RemoteVideoHeight >= 200 ? (uint)_inputRouter.RemoteVideoHeight : 1080u;
        w -= w % 2;
        h -= h % 2;
        string dispField = displayIndex.HasValue ? $",\"display_index\":{displayIndex.Value}" : "";
        _remoteClient?.SendControlJson(
            $"{{\"type\":\"reconfigure_stream\",\"width\":{w},\"height\":{h},\"fps\":{_activeTargetFps},\"bitrate_kbps\":{_activeBitrateKbps}{dispField}}}");
    }

    private void TogglePrivacy()
    {
        _remotePrivacyEnabled = !_remotePrivacyEnabled;
        _capsuleBar.SetPrivacyActive(_remotePrivacyEnabled);
        _remoteClient?.SendControlJson($"{{\"type\":\"privacy_mode\",\"enabled\":{(_remotePrivacyEnabled ? "true" : "false")}}}");
    }

    private void ToggleVirtualDisplay()
    {
        _remoteVirtualDisplayEnabled = !_remoteVirtualDisplayEnabled;
        _capsuleBar.SetVirtualDisplayActive(_remoteVirtualDisplayEnabled);
        uint w = _inputRouter.RemoteVideoWidth > 0 ? (uint)_inputRouter.RemoteVideoWidth : 1920u;
        uint h = _inputRouter.RemoteVideoHeight > 0 ? (uint)_inputRouter.RemoteVideoHeight : 1080u;
        w -= w % 2;
        h -= h % 2;
        ushort hz = (ushort)Math.Clamp(_displayRefreshHz, 30, 120);
        _remoteClient?.SendControlJson(
            $"{{\"type\":\"virtual_display_toggle\",\"enabled\":{(_remoteVirtualDisplayEnabled ? "true" : "false")},\"width\":{w},\"height\":{h},\"refresh_hz\":{hz}}}");
    }

    private void ToggleRemoteMute()
    {
        _remoteAudioMuted = !_remoteAudioMuted;
        _capsuleBar.SetMuted(_remoteAudioMuted);
        _remoteClient?.SetAudioMuted(_remoteAudioMuted);
        _remoteClient?.SendControlJson($"{{\"type\":\"audio_config\",\"enabled\":{(_remoteAudioMuted ? "false" : "true")}}}");
    }

    private void SendSystemKeyChord(StreamKeyChord chord)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        switch (chord)
        {
            case StreamKeyChord.Sas:
                _remoteClient.SendControlJson("{\"type\":\"send_sas\"}");
                break;
            case StreamKeyChord.WinOrCmd:
                _remoteClient.SendKey(0xE05B, true, 0x08);
                _remoteClient.SendKey(0xE05B, false, 0x00);
                break;
            case StreamKeyChord.AltTab:
                _remoteClient.SendKey(0x0038, true, 0x04);
                _remoteClient.SendKey(0x000F, true, 0x04);
                _remoteClient.SendKey(0x000F, false, 0x04);
                _remoteClient.SendKey(0x0038, false, 0x00);
                break;
            case StreamKeyChord.LockScreen:
                if (_session.Device.Platform == DevicePlatform.Macos)
                {
                    _remoteClient.SendKey(0x001D, true, 0x02);
                    _remoteClient.SendKey(0xE05B, true, 0x0A);
                    _remoteClient.SendKey(0x0010, true, 0x0A);
                    _remoteClient.SendKey(0x0010, false, 0x0A);
                    _remoteClient.SendKey(0xE05B, false, 0x02);
                    _remoteClient.SendKey(0x001D, false, 0x00);
                }
                else
                {
                    _remoteClient.SendKey(0xE05B, true, 0x08);
                    _remoteClient.SendKey(0x0026, true, 0x08);
                    _remoteClient.SendKey(0x0026, false, 0x08);
                    _remoteClient.SendKey(0xE05B, false, 0x00);
                }
                break;
        }
    }

    private void ToggleFullScreen()
    {
        _isFullScreen = !_isFullScreen;
        AppWindow.SetPresenter(_isFullScreen ? AppWindowPresenterKind.FullScreen : AppWindowPresenterKind.Overlapped);
    }

    private SidecarSessionContext? CurrentSidecarContext()
    {
        string ep = _session.Device.ObservedAddress ?? "";
        string spki = _session.Device.LanDirectSpkiPin ?? "";
        string sid = _session.Device.LanDirectSessionId ?? _session.Id;
        if (string.IsNullOrWhiteSpace(ep) || string.IsNullOrWhiteSpace(spki)) return null;
        return new SidecarSessionContext(ep, spki, sid);
    }

    private static void OpenToolWindow(string title, UIElement content, int width, int height)
    {
        var win = new Window { Title = title, Content = content };
        win.AppWindow.Resize(new SizeInt32(width, height));
        win.Activate();
    }

    private void OpenFileTransferWindow()
    {
        OpenToolWindow(
            $"双栏文件管理 · {_session.Device.DisplayName}",
            new FileTransferSplitView(_session.Device.DisplayName, CurrentSidecarContext(), IsLocalPreview),
            960, 620);
    }

    private void OpenTerminalWindow()
    {
        OpenToolWindow(
            $"远程终端 · {_session.Device.DisplayName}",
            new TerminalSessionView(_session.Device.DisplayName, CurrentSidecarContext()),
            820, 540);
    }

    private void OpenPortForwardWindow()
    {
        OpenToolWindow(
            $"TCP 端口映射 · {_session.Device.DisplayName}",
            new PortForwardPanelView(_session.Device.DisplayName, CurrentSidecarContext()),
            760, 500);
    }

    private void ToggleOsd()
    {
        _showTelemetryOsd = !_showTelemetryOsd;
        TelemetryOsdPanel.Visibility = _showTelemetryOsd ? Visibility.Visible : Visibility.Collapsed;
        _capsuleBar.SetOsdVisible(_showTelemetryOsd);
    }

    private void ToggleExcludeSelf()
    {
        _excludeSelfFromCapture = !_excludeSelfFromCapture;
        SetWindowDisplayAffinity(WindowNative.GetWindowHandle(this), _excludeSelfFromCapture ? WDA_EXCLUDEFROMCAPTURE : WDA_NONE);
        _capsuleBar.SetExcludeSelf(_excludeSelfFromCapture);
    }

    private void OpenDirectFlipHwnd()
    {
        if (_directFlipWindow is { IsOpen: true }) return;
        StopPreview();
        _directFlipWindow = new DirectFlipStreamWindow();
        _directFlipWindow.Closed += () =>
        {
            _directFlipWindow = null;
            DispatcherQueue.TryEnqueue(() => { if (!_disconnectNotified) StartPreview(); });
        };
        _directFlipWindow.Launch(_session.Device.DisplayName, _session.Settings.TargetFps, _allowTearing, _excludeSelfFromCapture, _rustCore, _diagnostics);
    }

    private void OnRetryCaptureClick(object sender, RoutedEventArgs e) { if (IsLocalPreview) StartPreview(); else StartRemoteClient(); }

    private void OnRemoteControlMessage(string json)
    {
        try
        {
            using var doc = JsonDocument.Parse(json);
            if (!doc.RootElement.TryGetProperty("type", out var typeProp)) return;
            string? type = typeProp.GetString();
            if (type == "clipboard_file_offer"
                && doc.RootElement.TryGetProperty("entries", out var entriesProp)
                && entriesProp.ValueKind == JsonValueKind.Array)
            {
                string offerId = doc.RootElement.TryGetProperty("offer_id", out var oid) ? (oid.GetString() ?? Guid.NewGuid().ToString("N")) : Guid.NewGuid().ToString("N");
                var list = new List<(string Name, ulong Size, string RemotePath)>();
                foreach (var el in entriesProp.EnumerateArray())
                {
                    string name = el.TryGetProperty("name", out var np) ? (np.GetString() ?? "") : "";
                    string remotePath = el.TryGetProperty("remote_path", out var rp) ? (rp.GetString() ?? "") : "";
                    ulong size = el.TryGetProperty("size", out var sp) && sp.TryGetUInt64(out ulong s) ? s : 0;
                    if (!string.IsNullOrWhiteSpace(name) && !string.IsNullOrWhiteSpace(remotePath))
                        list.Add((name, size, remotePath));
                }
                if (list.Count > 0) OfferRemoteClipboardFiles(offerId, list);
            }
            else if (type == "clipboard_text" && doc.RootElement.TryGetProperty("text", out var txtProp))
            {
                string text = txtProp.GetString() ?? "";
                if (!string.IsNullOrEmpty(text))
                {
                    _lastSyncedClientClipboard = text;
                    DispatcherQueue.TryEnqueue(() =>
                    {
                        var pkg = new Windows.ApplicationModel.DataTransfer.DataPackage();
                        pkg.SetText(text);
                        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(pkg);
                        _lastLocalClipboardSeq = WindowsUnifiedHost.CurrentClipboardSequenceNumber();
                    });
                }
            }
            else if (type == "clipboard_image" && doc.RootElement.TryGetProperty("data_base64", out var b64Prop))
            {
                string b64 = b64Prop.GetString() ?? "";
                if (b64.Length is > 0 and <= 11_184_812)
                {
                    byte[] pngBytes = Convert.FromBase64String(b64);
                    if (WindowsUnifiedHost.WriteLocalClipboardPng(pngBytes))
                    {
                        _lastSyncedClientClipboard = "";
                        _lastLocalClipboardSeq = WindowsUnifiedHost.CurrentClipboardSequenceNumber();
                    }
                }
            }
            else if (type == "display_list"
                && doc.RootElement.TryGetProperty("displays", out var displaysProp)
                && displaysProp.ValueKind == JsonValueKind.Array)
            {
                uint activeIdx = doc.RootElement.TryGetProperty("active_index", out var ai) && ai.TryGetUInt32(out uint idx) ? idx : 0u;
                var list = new List<(uint Index, string Label)>();
                foreach (var el in displaysProp.EnumerateArray())
                {
                    uint dIdx = el.TryGetProperty("index", out var ip) && ip.TryGetUInt32(out uint v) ? v : (uint)list.Count;
                    string label = el.TryGetProperty("name", out var np) ? (np.GetString() ?? $"屏{dIdx + 1}") : $"屏{dIdx + 1}";
                    list.Add((dIdx, label));
                }
                DispatcherQueue.TryEnqueue(() => _capsuleBar.SetRemoteDisplays(list, activeIdx));
            }
            else if (type == "permission_revoked")
            {
                string reason = doc.RootElement.TryGetProperty("reason", out var rp) ? (rp.GetString() ?? "revoked") : "revoked";
                DispatcherQueue.TryEnqueue(() => _capsuleBar.SetStatusText($"远端已撤销权限（{reason}）"));
            }
        }
        catch (Exception ex) { System.Diagnostics.Trace.WriteLine($"[kfr-client] ignored malformed control msg: {ex.Message}"); }
    }

    private void PollLocalClipboardToRemote()
    {
        var client = _remoteClient;
        if (client is null || !AllowRemoteInput) return;
        uint seq = WindowsUnifiedHost.CurrentClipboardSequenceNumber();
        if (seq == _lastLocalClipboardSeq) return;
        if (Interlocked.Exchange(ref _clipSyncBusy, 1) != 0) return;
        _lastLocalClipboardSeq = seq;

        SidecarSessionContext? sidecarCtx = CurrentSidecarContext();
        _ = Task.Run(() =>
        {
            try
            {
                var files = WindowsUnifiedHost.ReadLocalClipboardFiles();
                if (files.Count > 0)
                {
                    _lastSyncedClientClipboard = "";
                    if (sidecarCtx is null) return;
                    var (stagedFiles, stageErr) = KfrSidecarClient.StageClipboardFiles(
                        sidecarCtx,
                        files.Select(f => f.Path).ToArray());
                    if (stageErr is not null || stagedFiles.Count == 0)
                    {
                        string tip = string.IsNullOrWhiteSpace(stageErr) ? "文件超出 4 MiB 剪贴板快传上限，请使用双栏文件传输" : stageErr;
                        System.Diagnostics.Trace.WriteLine($"[kfr-client] clipboard file stage failed: {tip}");
                        DispatcherQueue.TryEnqueue(() => _capsuleBar.SetStatusText(tip));
                        return;
                    }
                    if (stagedFiles.Count < files.Count)
                    {
                        DispatcherQueue.TryEnqueue(() => _capsuleBar.SetStatusText("部分文件超出 4 MiB 剪贴板快传上限，请使用双栏文件传输"));
                    }
                    string offerPayload = JsonSerializer.Serialize(new
                    {
                        type = "clipboard_file_offer",
                        offer_id = Guid.NewGuid().ToString("N"),
                        entries = stagedFiles.Select(f => new { name = f.Name, size = f.Size, remote_path = f.RemotePath }).ToArray(),
                    });
                    client.SendControlJson(offerPayload);
                    return;
                }

                if (WindowsUnifiedHost.ReadLocalClipboardPng() is byte[] pngBytes
                    && pngBytes.Length is > 0 and <= 8 * 1024 * 1024)
                {
                    _lastSyncedClientClipboard = "";
                    ulong msgSeq = ++_clientClipMsgSeq;
                    string imgPayload = JsonSerializer.Serialize(new
                    {
                        type = "clipboard_image",
                        seq = msgSeq,
                        mime = "image/png",
                        width = 0,
                        height = 0,
                        data_base64 = Convert.ToBase64String(pngBytes),
                    });
                    client.SendControlJson(imgPayload);
                    return;
                }

                string? text = WindowsUnifiedHost.ReadLocalClipboardText();
                if (!string.IsNullOrEmpty(text) && text != _lastSyncedClientClipboard && text.Length <= 65536)
                {
                    _lastSyncedClientClipboard = text;
                    ulong msgSeq = ++_clientClipMsgSeq;
                    string textPayload = JsonSerializer.Serialize(new
                    {
                        type = "clipboard_text",
                        seq = msgSeq,
                        text,
                    });
                    client.SendControlJson(textPayload);
                }
            }
            catch (Exception ex) { System.Diagnostics.Trace.WriteLine($"[kfr-client] clipboard sync skipped: {ex.Message}"); }
            finally { Interlocked.Exchange(ref _clipSyncBusy, 0); }
        });
    }

    /// 将远端发来的文件剪贴板 offer 挂接到 Windows Explorer OLE 延迟剪贴板，用户按下 Ctrl+V 时通过 Sidecar 按需拉取。
    internal bool OfferRemoteClipboardFiles(string offerId, IReadOnlyList<(string Name, ulong Size, string RemotePath)> entries)
    {
        SidecarSessionContext? ctx = CurrentSidecarContext();
        if (ctx is null || entries.Count == 0) return false;
        var offerEntries = entries.Select(e => new WindowsClipboardFileEntry(e.Name, e.Size)).ToList();
        return _fileClipboardOffer.Offer(offerEntries, () => Task.Run<IReadOnlyList<string>>(() =>
        {
            string stagingDir = Path.Combine(Path.GetTempPath(), $"kfr-clip-dl-{offerId}");
            Directory.CreateDirectory(stagingDir);
            var localPaths = new List<string>(entries.Count);
            foreach (var entry in entries)
            {
                string safeName = WindowsFileClipboardOfferController.SanitizeWindowsFileName(entry.Name);
                string localPath = Path.Combine(stagingDir, safeName);
                var (_, err) = KfrSidecarClient.DownloadFile(ctx, entry.RemotePath, localPath);
                if (!string.IsNullOrEmpty(err)) throw new IOException(err);
                localPaths.Add(localPath);
            }
            return localPaths;
        }));
    }

    private void OnWindowClosed(object sender, WindowEventArgs args)
    {
        _keyboardHook?.Dispose(); _keyboardHook = null;
        _fileClipboardOffer.Dispose();
        _directFlipWindow?.Close(); _directFlipWindow = null;
        StopPreview(); StopRemoteClient();
        if (!_disconnectNotified) { _disconnectNotified = true; _onDisconnected(_session.Id); }
    }
}
