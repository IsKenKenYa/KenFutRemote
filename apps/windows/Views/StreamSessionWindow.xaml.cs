// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 串流窗口负责装配视频画布、悬浮工具与输入路由。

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

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private readonly ActiveStreamSession _session;
    private readonly bool _allowTearing;
    private readonly int _displayRefreshHz;
    private readonly RustCoreControllerClient? _rustCore;
    private readonly WindowsDiagnosticsManager? _diagnostics;
    private RustDeskStreamFrames? _rdFrames;
    private RustDeskInput? _rdInput;
    private ulong _rdSession;
    private IStreamInputSink? InputSink => _rdInput ?? (IStreamInputSink?)_remoteClient;
    private readonly Action<string> _onDisconnected;
    private readonly StreamInputRouter _inputRouter;
    private readonly WindowsFileClipboardOfferController _fileClipboardOffer = new();
    private readonly DispatcherTimer _timingPollTimer;
    private readonly StreamFloatingCapsuleBar _capsuleBar;
    private readonly AppShellController _shell;
    private readonly StreamDragDropOverlay _dragDrop;

    private LocalSurfacePreview? _preview;
    private WindowsRemoteMediaClient? _remoteClient;
    private SidecarSessionContext? _connectedSidecar;
    private bool _mediaReady;
    private int _mediaAttempt;
    private DirectFlipStreamWindow? _directFlipWindow;
    private Win32KeyboardHook? _keyboardHook;
    private MediaTimingSnapshotDto? _lastTimingSnapshot;
    private bool _pollingStreamMetrics;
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
    private bool _startingStream;
    private Task _streamCleanup = Task.CompletedTask;
    private Task _streamStart = Task.CompletedTask;
    private Task? _closing;
    private bool _allowClose;
    private uint _lastLocalClipboardSeq;
    private string _lastSyncedClientClipboard = "";
    private ulong _clientClipMsgSeq;
    private int _clipSyncBusy;

    private bool IsLocalPreview => string.Equals(_session.Device.Id, "local-this-windows", StringComparison.Ordinal);
    private bool _remoteAllowsInput = true;
    private bool MayControl => !IsLocalPreview && _remoteAllowsInput &&
        _session.Device.SharePermission != SharePermission.ViewOnly && _session.RdTarget?.Mode != KfrRdSessionMode.ViewOnly;
    private bool IsViewOnly => _inputRouter.IsViewOnly;
    private bool AllowRemoteInput => !_disconnectNotified && MayControl && !IsViewOnly &&
        (_session.RdTarget is null || Volatile.Read(ref _mediaReady));
    private bool _hudMenuOpen;

    internal StreamSessionWindow(
        ActiveStreamSession session, bool allowTearing, int displayRefreshHz,
        RustCoreControllerClient? rustCore, RustPolicyVerdictDto? clientPolicyVerdict,
        WindowsDiagnosticsManager? diagnostics, Action<string> onDisconnected,
        AppShellController shell)
    {
        _session = session;
        _allowTearing = allowTearing;
        _displayRefreshHz = displayRefreshHz > 0 ? displayRefreshHz : session.Settings.TargetFps;
        _rustCore = rustCore;
        _diagnostics = diagnostics;
        _onDisconnected = onDisconnected;
        _shell = shell;
        _timingPollTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(250) };
        _timingPollTimer.Tick += OnTimingPollTick;

        InitializeComponent();
        _inputRouter = new StreamInputRouter(
            VideoInputSurface, session.Device.Platform, shell.KeyboardMapping,
            !MayControl || session.EffectivePermission == SharePermission.ViewOnly);
        _activeTargetFps = Math.Clamp(session.Settings.TargetFps, 30, 240);
        _activeBitrateKbps = (uint)Math.Clamp(session.Settings.BitrateKbps, 2000, 500_000);

        Title = AppStrings.F("stream.title", session.Device.DisplayName);
        AppWindow.Resize(new SizeInt32(1280, 760));
        string icoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        AppWindow.SetIcon(icoPath);

        IntPtr hwnd = WindowNative.GetWindowHandle(this);
        int dark = 1;
        int titleResult = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));
        if (titleResult < 0) System.Diagnostics.Trace.TraceWarning($"无法设置串流标题栏颜色：0x{titleResult:X8}");
        if (MayControl)
        {
            _keyboardHook = new Win32KeyboardHook(
                hwnd,
                (sc, down) =>
                {
                    if (AllowRemoteInput && InputSink is { } client)
                        _inputRouter.OnKey(client, sc, down);
                })
            {
                IsViewOnly = IsViewOnly,
                CaptureSystemShortcuts = shell.KeyboardMapping.PassSystemShortcuts,
            };
            try { _keyboardHook.Install(); }
            catch (System.ComponentModel.Win32Exception)
            {
                _keyboardHook.Dispose();
                _keyboardHook = null;
            }
        }
        string initialRoute = session.RdTarget is not null ? "等待连接" : session.NegotiatedRoute switch
        {
            ConnectionRoute.L1DirectUdp => "L1 Direct",
            ConnectionRoute.L2QuicRelay => "L2 QUIC Relay",
            _ => "L3 TLS 443",
        };
        _capsuleBar = new StreamFloatingCapsuleBar(
            deviceName: session.Device.DisplayName,
            initialRouteLabel: initialRoute,
            codecName: session.RdTarget is null ? session.Settings.CodecDisplayName : "RustDesk",
            initialTargetFps: _activeTargetFps,
            isLocalPreview: IsLocalPreview,
            onSelectDisplay: idx => SendLiveReconfigure(displayIndex: idx),
            onSelectPreset: (fps, kbps) => SendLiveReconfigure(fps: fps, bitrateKbps: kbps),
            onTogglePrivacy: TogglePrivacy,
            onToggleVirtualDisplay: ToggleVirtualDisplay,
            onToggleMute: ToggleRemoteMute,
            onSendKeyChord: SendSystemKeyChord,
            onRefreshKeyframe: () => _remoteClient?.SendControlJson("{\"type\":\"request_keyframe\",\"reason\":\"manual_refresh\"}"),
            onOpenFileTransfer: () => OpenToolDrawer("文件传输", ctx =>
                new FileTransferSplitView(_session.Device.DisplayName, ctx, IsLocalPreview, RestoreVideoFocus)),
            onOpenTerminal: () => OpenToolDrawer("终端", ctx =>
                new TerminalSessionView(_session.Device.DisplayName, ctx, RestoreVideoFocus)),
            onOpenPortForward: () => OpenToolDrawer("端口映射", ctx =>
                new PortForwardPanelView(_session.Device.DisplayName, ctx, RestoreVideoFocus)),
            onToggleOsd: ToggleOsd,
            onToggleExcludeSelf: ToggleExcludeSelf,
            onOpenDirectFlip: OpenDirectFlipHwnd,
            onToggleFullscreen: ToggleFullScreen,
            onDisconnect: () => _ = RequestCloseAsync(),
            onReturnFocus: RestoreVideoFocus,
            mayControl: MayControl,
            isViewOnly: IsViewOnly,
            onToggleViewOnly: ToggleViewOnly,
            readMapping: () => _shell.KeyboardMapping,
            onMappingChanged: _shell.SetKeyboardMapping,
            onMenuOpenChanged: SetHudMenuOpen,
            usesRustDesk: session.RdTarget is not null);
        FloatingCapsuleHost.Children.Add(_capsuleBar.RootElement);
        _dragDrop = new StreamDragDropOverlay(VideoInputSurface, TransferProgressHost,
            () => !IsLocalPreview && _remoteClient is not null ? CurrentSidecarContext() : null,
            session.Device.Platform, GetRustDeskDropSender);
        _shell.KeyboardMappingChanged += ApplyKeyboardMapping;
        if (session.RdTarget is not null) _shell.RustDesk.EventReceived += OnRustDeskEvent;
        if (MayControl && _keyboardHook is null)
            _capsuleBar.SetShortcutCaptureUnavailable();

        if (IsLocalPreview)
        {
            _excludeSelfFromCapture = ApplyCaptureExclusion(true);
            _capsuleBar.SetExcludeSelf(_excludeSelfFromCapture);
            _capsuleBar.SetStatusText($"{session.Settings.CodecDisplayName} · 目标 {_activeTargetFps} FPS · 启动中…");
        }
        else
        {
            _capsuleBar.SetStatusText(session.RdTarget is not null
                ? "正在连接 RustDesk 设备…"
                : $"正在连接远端 ({session.Device.ObservedAddress ?? ":52888"})…");
        }
        OsdPolicyLine.Text = clientPolicyVerdict is not null
            ? $"Rust Policy: {clientPolicyVerdict.MatchedRuleId ?? "DefaultProfile"} (max {clientPolicyVerdict.MaxFps} FPS)"
            : "Rust Policy: unavailable";

        Activated += (_, args) =>
        {
            if (args.WindowActivationState == WindowActivationState.Deactivated)
            {
                if (InputSink is { } client) _inputRouter.ReleaseAllInputs(client);
                if (_keyboardHook is { } hook) hook.InputActive = false;
            }
            else RestoreVideoFocus();
        };
        AppWindow.Closing += (sender, args) =>
        {
            if (_allowClose) return;
            args.Cancel = true;
            _ = RequestCloseAsync();
        };
        StreamSwapChainPanel.Loaded += (_, _) =>
        {
            if (_started) return;
            _started = true;
            StartStream();
        };
    }

    private void StartStream()
    {
        if (_startingStream || _disconnectNotified) return;
        _startingStream = true;
        _streamStart = StartStreamAsync();
    }

    private async Task StartStreamAsync()
    {
        ErrorOverlay.Visibility = Visibility.Collapsed;
        try
        {
            if (IsLocalPreview) await StartPreviewAsync();
            else if (_session.RdTarget is { } target) await StartRustDeskAsync(target);
            else await StartRemoteClientAsync();
        }
        catch (Exception ex)
        {
            if (!_disconnectNotified)
            {
                ErrorDetailText.Text = ex.Message;
                ErrorOverlay.Visibility = Visibility.Visible;
            }
        }
        finally { _startingStream = false; }
    }

    private async Task<D3D11VideoSurface?> PrepareSurfaceAsync(bool local)
    {
        float scaleX = StreamSwapChainPanel.CompositionScaleX;
        float scaleY = StreamSwapChainPanel.CompositionScaleY;
        uint width = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualWidth * scaleX));
        uint height = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualHeight * scaleY));
        var surface = await Task.Run(() =>
        {
            var prepared = new D3D11VideoSurface();
            prepared.InitializeForComposition(width, height, scaleX, scaleY, bindPrimaryOutput: local, videoSupport: !local);
            return prepared;
        });
        if (_disconnectNotified)
        {
            await Task.Run(surface.Dispose);
            return null;
        }
        try { surface.AttachToPanel(StreamSwapChainPanel); }
        catch
        {
            await Task.Run(surface.Dispose);
            throw;
        }
        return surface;
    }

    private async Task StartRemoteClientAsync()
    {
        int attempt = ++_mediaAttempt;
        StopRemoteClient();
        await _streamCleanup;
        if (_disconnectNotified) return;
        string endpoint = _session.Device.ObservedAddress ?? "";
        string spkiPin = _session.Device.LanDirectSpkiPin ?? "";
        string sid = _session.Device.LanDirectSessionId ?? "";
        if (string.IsNullOrWhiteSpace(endpoint) || string.IsNullOrWhiteSpace(spkiPin) || string.IsNullOrWhiteSpace(sid))
            throw new InvalidOperationException("缺少直连会话凭证，请重新验证远端设备。");

        _capsuleBar.SetStatusText("正在连接局域网设备…");

        var client = new WindowsRemoteMediaClient(
            (state, detail) => DispatcherQueue.TryEnqueue(() =>
            {
                if (_disconnectNotified || attempt != _mediaAttempt) return;
                string localized = AppStrings.MediaStatus(detail);
                if (state == 1)
                {
                    _capsuleBar.SetStatusText(localized);
                }
                else if (state == 2)
                {
                    Volatile.Write(ref _mediaReady, true);
                    ErrorOverlay.Visibility = Visibility.Collapsed;
                    _capsuleBar.SetStatusText($"{localized} · 等待首帧…", isHealthy: true);
                }
                else if (state is 3 or 4)
                {
                    Volatile.Write(ref _mediaReady, false);
                    ErrorDetailText.Text = string.IsNullOrWhiteSpace(localized)
                        ? $"连接远端 ({endpoint}) 失败或超时，请确认对端已在线并放行 UDP 52888。"
                        : localized;
                    ErrorOverlay.Visibility = Visibility.Visible;
                    _capsuleBar.SetStatusText(AppStrings.MediaStatus("media_session_closed"));
                }
            }),
            t => UpdateTelemetryHud(t, isRemote: true));

        try
        {
            client.ControlMessageReceived += OnRemoteControlMessage;
            var surface = await PrepareSurfaceAsync(local: false);
            if (surface is null) return;
            bool connected = await Task.Run(() => client.StartAndConnect(
                surface, endpoint, spkiPin, sid, 0, 0,
                (ushort)Math.Clamp(_session.Settings.TargetFps, 30, 240),
                (uint)Math.Clamp(_session.Settings.BitrateKbps, 2000, 500_000),
                _session.Settings.StaticFps, enableE2ee: false));
            var sidecar = new SidecarSessionContext(endpoint, spkiPin, sid);

            if (connected && !_disconnectNotified)
            {
                _remoteClient = client;
                Volatile.Write(ref _connectedSidecar, sidecar);
                RestoreVideoFocus();
                _lastLocalClipboardSeq = WindowsUnifiedHost.CurrentClipboardSequenceNumber();
                _timingPollTimer.Start();
            }
        }
        finally
        {
            if (!ReferenceEquals(_remoteClient, client)) await Task.Run(client.Dispose);
        }
    }

    private async Task StartRustDeskAsync(KfrRdTarget target)
    {
        int attempt = ++_mediaAttempt;
        StopRemoteClient();
        await _streamCleanup;
        if (_disconnectNotified) return;
        _remoteAllowsInput = true;
        SetViewOnly(target.Mode == KfrRdSessionMode.ViewOnly);
        _capsuleBar.SetControlAvailable(MayControl);

        _capsuleBar.SetStatusText("正在连接 RustDesk 设备…");
        var surface = await PrepareSurfaceAsync(local: false);
        if (surface is null) return;
        var frames = new RustDeskStreamFrames(surface);
        var bridge = _shell.RustDesk;
        ulong handle = 0;
        int firstFrame = 0;
        int frameError = 0;
        try
        {
            handle = await Task.Run(() => bridge.Connect(target, (data, width, height, luid) =>
            {
                frames.Present(data, width, height, luid);
                bool recovered = Interlocked.Exchange(ref frameError, 0) != 0;
                if (Interlocked.Exchange(ref firstFrame, 1) != 0 && !recovered) return;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (_disconnectNotified || attempt != _mediaAttempt) return;
                    Volatile.Write(ref _mediaReady, true);
                    _inputRouter.RemoteVideoWidth = (int)width;
                    _inputRouter.RemoteVideoHeight = (int)height;
                    ErrorOverlay.Visibility = Visibility.Collapsed;
                    _capsuleBar.SetStatusText("远端画面已连接", isHealthy: true);
                    RestoreVideoFocus();
                });
            }, error =>
            {
                if (Interlocked.Exchange(ref frameError, 1) != 0) return;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (_disconnectNotified || attempt != _mediaAttempt) return;
                    Volatile.Write(ref _mediaReady, false);
                    ErrorDetailText.Text = error.Message;
                    ErrorOverlay.Visibility = Visibility.Visible;
                });
            }));
            if (_disconnectNotified) return;
            _rdFrames = frames;
            _rdSession = handle;
            _rdInput = new RustDeskInput(bridge, handle, message => _capsuleBar.SetNotice(message));
            _timingPollTimer.Start();
            RestoreVideoFocus();
        }
        finally
        {
            if (!ReferenceEquals(_rdFrames, frames))
            {
                if (handle != 0) await Task.Run(() => bridge.Disconnect(handle));
                await Task.Run(frames.Dispose);
            }
        }
    }

    private Action<string[]>? GetRustDeskDropSender()
    {
        ulong handle = _rdSession;
        if (handle == 0 || IsViewOnly || !Volatile.Read(ref _mediaReady)) return null;
        return paths => _shell.RustDesk.SendFiles(handle, paths);
    }

    private void OnRustDeskEvent(KfrRdEvent message)
    {
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_disconnectNotified || _rdSession == 0 || message.SessionHandle != _rdSession) return;
            switch (message.Type)
            {
                case "session_state" when message.State == "connected":
                    _capsuleBar.SetStatusText("已连接，正在等待远端画面…");
                    break;
                case "session_state" when message.State is "closed" or "disconnected" or "error" or "failed":
                    Volatile.Write(ref _mediaReady, false);
                    ApplyInputPermission(false);
                    ErrorDetailText.Text = "远端会话已断开，请检查对方设备状态后重试。";
                    ErrorOverlay.Visibility = Visibility.Visible;
                    break;
                case "route_changed" when message.RouteTag is { } route:
                    _capsuleBar.SetLiveRouteTag(route);
                    break;
                case "displays" when message.Displays is { } displays && message.ActiveIndex is { } active:
                    _capsuleBar.SetRemoteDisplays(displays.Select(display =>
                        (display.Index, $"{display.Name} · {display.Width}×{display.Height}")).ToArray(), active);
                    break;
                case "cursor" when message.Cursor is { } shape:
                    VideoInputSurface.SetRemoteCursor(shape);
                    break;
                case "clipboard" when message.Text is { } text && !IsViewOnly:
                    try
                    {
                        var clipboard = new Windows.ApplicationModel.DataTransfer.DataPackage();
                        clipboard.SetText(text);
                        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(clipboard);
                    }
                    catch (COMException) { _capsuleBar.SetNotice("无法写入剪贴板，请检查系统剪贴板状态。"); }
                    break;
                case "file_progress" when message.Percent is >= 0 and <= 100:
                    _dragDrop.UpdateRustDeskProgress(message.Percent.Value);
                    break;
            }
        });
    }

    private async void OnTimingPollTick(object? sender, object e)
    {
        ulong rdSession = _rdSession;
        var client = _remoteClient;
        if ((client is null && rdSession == 0) || _pollingStreamMetrics) return;
        _pollingStreamMetrics = true;
        try
        {
            if (rdSession != 0)
            {
                var stats = await Task.Run(() => _shell.RustDesk.GetStats(rdSession));
                if (_rdSession != rdSession) return;
                _capsuleBar.SetLiveRouteTag(stats.RouteTag);
                _capsuleBar.UpdateTelemetry(stats.Fps, stats.RttMs,
                    $"{stats.Codec} · {stats.Width}×{stats.Height} · {stats.BitrateKbps:F0} kbps");
                if (stats.Width > 0 && stats.Height > 0)
                {
                    _inputRouter.RemoteVideoWidth = (int)stats.Width;
                    _inputRouter.RemoteVideoHeight = (int)stats.Height;
                }
                if (_showTelemetryOsd)
                {
                    OsdFpsLine.Text = $"{stats.Fps:F1} FPS · RTT {stats.RttMs:F1} ms";
                    OsdTimingLine.Text = $"{stats.Codec} · {stats.Width}×{stats.Height}";
                    OsdBottleneckLine.Text = $"{stats.BitrateKbps:F0} kbps";
                }
                return;
            }
            if (client is null) return;
            var (permissions, routeTag, snapshot) = await Task.Run(() =>
                (client.GrantedPermissions(), client.GetRouteTag(), client.GetTimingSnapshot()));
            if (rdSession != _rdSession || !ReferenceEquals(client, _remoteClient)) return;
            ApplyStreamMetrics(permissions, routeTag, snapshot);
        }
        catch (Exception ex)
        {
            if (rdSession != _rdSession || !ReferenceEquals(client, _remoteClient)) return;
            _timingPollTimer.Stop();
            _capsuleBar.SetNotice($"无法读取串流状态：{ex.Message}");
        }
        finally { _pollingStreamMetrics = false; }
    }

    private void ApplyStreamMetrics(ushort permissions, string? routeTag, MediaTimingSnapshotDto? snap)
    {
        if (permissions != 0 && _remoteAllowsInput != ((permissions & KfrStreamNative.PermInput) != 0))
            ApplyInputPermission((permissions & KfrStreamNative.PermInput) != 0);
        PollLocalClipboardToRemote();
        if (routeTag is not null) _capsuleBar.SetLiveRouteTag(routeTag);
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

    private async Task StartPreviewAsync()
    {
        StopPreview();
        await _streamCleanup;
        if (_disconnectNotified) return;

        var preview = new LocalSurfacePreview();
        preview.TelemetryUpdated += t => UpdateTelemetryHud(t, isRemote: false);
        preview.ErrorOccurred += err => DispatcherQueue.TryEnqueue(() =>
        {
            if (_disconnectNotified) return;
            ErrorDetailText.Text = err;
            ErrorOverlay.Visibility = Visibility.Visible;
        });

        try
        {
            var surface = await PrepareSurfaceAsync(local: true);
            if (surface is null) return;
            await Task.Run(() => preview.StartForComposition(surface, _session.Settings.TargetFps));
            if (!_disconnectNotified) _preview = preview;
        }
        finally
        {
            if (!ReferenceEquals(_preview, preview)) await Task.Run(preview.Dispose);
        }
    }

    private void UpdateTelemetryHud(LoopbackTelemetry t, bool isRemote)
    {
        string jank = ClassifyLoopbackJank(_rustCore, t);
        _diagnostics?.RecordPerfSample(t.RenderFps, t.CaptureFps, t.RenderMs, t.CaptureMs, t.CaptureWidth, t.CaptureHeight, t.PixelFormat, jank);
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_disconnectNotified) return;
            if (t.CaptureWidth > 0 && t.CaptureHeight > 0)
            {
                _inputRouter.RemoteVideoWidth = t.CaptureWidth;
                _inputRouter.RemoteVideoHeight = t.CaptureHeight;
            }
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
        if (rustCore is { IsLoaded: true, HasExtendedDiagnostics: true })
            return rustCore.ClassifyJank((ulong)Math.Max(0, t.CaptureMs * 1000), 0, 0, 0, 0, (ulong)Math.Max(0, t.RenderMs * 1000), t.DroppedFrames);
        return t.DroppedFrames > 4 ? "frame_loss" : (t.RenderMs > 6.5 ? "render" : "capture");
    }

    private void StopPreview()
    {
        if (_preview is not { } preview) return;
        _preview = null;
        _streamCleanup = Task.Run(preview.Dispose);
    }
    private void StopRemoteClient()
    {
        _timingPollTimer.Stop();
        if (!IsLocalPreview) _directFlipWindow?.Close();
        _lastTimingSnapshot = null;
        Volatile.Write(ref _mediaReady, false);
        if (_keyboardHook is { } hook) hook.InputActive = false;
        if (_rdFrames is { } frames)
        {
            ulong handle = _rdSession;
            if (_rdInput is { } input) _inputRouter.ReleaseAllInputs(input);
            _rdSession = 0;
            _rdInput = null;
            _rdFrames = null;
            _streamCleanup = Task.Run(() =>
            {
                _shell.RustDesk.Disconnect(handle);
                frames.Dispose();
            });
        }
        if (_remoteClient is { } client)
        {
            _inputRouter.ReleaseAllInputs(client);
            _streamCleanup = Task.Run(client.Dispose);
        }
        _remoteClient = null;
        Volatile.Write(ref _connectedSidecar, null);
    }

    private void OnSwapChainPanelSizeChanged(object sender, SizeChangedEventArgs e)
    {
        uint w = (uint)Math.Max(64, Math.Round(e.NewSize.Width * StreamSwapChainPanel.CompositionScaleX));
        uint h = (uint)Math.Max(64, Math.Round(e.NewSize.Height * StreamSwapChainPanel.CompositionScaleY));
        _preview?.RequestResize(w, h, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
        _remoteClient?.RequestResize(w, h, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
        _rdFrames?.Resize(w, h, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
    }

    private void OnSwapChainPanelScaleChanged(SwapChainPanel sender, object args)
    {
        uint w = (uint)Math.Max(64, Math.Round(sender.ActualWidth * sender.CompositionScaleX));
        uint h = (uint)Math.Max(64, Math.Round(sender.ActualHeight * sender.CompositionScaleY));
        _preview?.RequestResize(w, h, sender.CompositionScaleX, sender.CompositionScaleY);
        _remoteClient?.RequestResize(w, h, sender.CompositionScaleX, sender.CompositionScaleY);
        _rdFrames?.Resize(w, h, sender.CompositionScaleX, sender.CompositionScaleY);
    }

    private void OnVideoPointerMoved(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && InputSink is { } sink) _inputRouter.OnPointerMoved(sink, e); }
    private void OnVideoPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        RestoreVideoFocus();
        if (AllowRemoteInput && InputSink is { } client) _inputRouter.OnPointerPressed(client, e);
    }
    private void OnVideoPointerReleased(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && InputSink is { } sink) _inputRouter.OnPointerReleased(sink, e); }
    private void OnVideoPointerCaptureLost(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && InputSink is { } sink) _inputRouter.OnPointerCaptureLost(sink); }
    private void OnVideoPointerWheelChanged(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && InputSink is { } sink) _inputRouter.OnPointerWheelChanged(sink, e); }
    private void OnRootPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (_hudMenuOpen || VideoInputSurface.FocusState == FocusState.Unfocused ||
            !AllowRemoteInput || InputSink is not { } client) return;
        e.Handled = true;
        _inputRouter.OnKey(client, e, true);
    }

    private void OnRootPreviewKeyUp(object sender, KeyRoutedEventArgs e)
    {
        if (_hudMenuOpen || VideoInputSurface.FocusState == FocusState.Unfocused ||
            !AllowRemoteInput || InputSink is not { } client) return;
        e.Handled = true;
        _inputRouter.OnKey(client, e, false);
    }

    private void RestoreVideoFocus()
    {
        if (_hudMenuOpen || _disconnectNotified) return;
        bool focused = VideoInputSurface.Focus(FocusState.Programmatic);
        if (_keyboardHook is { } hook) hook.InputActive = focused && InputSink is not null;
    }

    private void OnVideoLostFocus(object sender, RoutedEventArgs e)
    {
        if (InputSink is { } client) _inputRouter.ReleaseAllInputs(client);
        if (_keyboardHook is { } hook && VideoInputSurface.FocusState == FocusState.Unfocused)
            hook.InputActive = false;
    }

    private void SetHudMenuOpen(bool open)
    {
        _hudMenuOpen = open;
        if (open)
        {
            if (_keyboardHook is { } hook) hook.InputActive = false;
            if (InputSink is { } client) _inputRouter.ReleaseAllInputs(client);
        }
        else RestoreVideoFocus();
    }

    private void ToggleViewOnly() => SetViewOnly(!IsViewOnly);

    internal void SetViewOnly(bool value)
    {
        if (!value && !MayControl) return;
        _inputRouter.SetViewOnly(value, InputSink);
        if (_keyboardHook is { } hook) hook.IsViewOnly = IsViewOnly;
        _capsuleBar.SetViewOnly(IsViewOnly);
    }

    private void ApplyKeyboardMapping(KeyboardMapping mapping)
    {
        _inputRouter.SetMapping(mapping, InputSink);
        if (_keyboardHook is { } hook) hook.CaptureSystemShortcuts = mapping.PassSystemShortcuts;
    }

    private void SendLiveReconfigure(int? fps = null, uint? bitrateKbps = null, uint? displayIndex = null)
    {
        if (_rdSession != 0)
        {
            ulong handle = _rdSession;
            RunRustDeskCommand(() =>
            {
                if (fps is { } selectedFps)
                {
                    int target = Math.Clamp(selectedFps, 30, 240);
                    _shell.RustDesk.SetFps(handle, (uint)target);
                    _activeTargetFps = target;
                    _capsuleBar.SetTargetPreset(target);
                }
                if (displayIndex is { } selectedDisplay) _shell.RustDesk.SwitchDisplay(handle, selectedDisplay);
            });
            return;
        }
        if (_remoteClient is not { } client)
        {
            _capsuleBar.SetNotice("远端连接建立后即可调整串流参数。");
            return;
        }
        int targetFps = fps.HasValue ? Math.Clamp(fps.Value, 30, 240) : _activeTargetFps;
        uint targetBitrate = bitrateKbps.HasValue ? Math.Clamp(bitrateKbps.Value, 2000u, 500_000u) : _activeBitrateKbps;
        uint w = _inputRouter.RemoteVideoWidth >= 320 ? (uint)_inputRouter.RemoteVideoWidth : 1920u;
        uint h = _inputRouter.RemoteVideoHeight >= 200 ? (uint)_inputRouter.RemoteVideoHeight : 1080u;
        w -= w % 2;
        h -= h % 2;
        string dispField = displayIndex.HasValue ? $",\"display_index\":{displayIndex.Value}" : "";
        int result = client.SendControlJson(
            $"{{\"type\":\"reconfigure_stream\",\"width\":{w},\"height\":{h},\"fps\":{targetFps},\"bitrate_kbps\":{targetBitrate}{dispField}}}");
        if (result != 0)
        {
            _capsuleBar.SetNotice("无法发送串流设置，请检查远端连接后重试。");
            return;
        }
        _activeTargetFps = targetFps;
        _activeBitrateKbps = targetBitrate;
        _capsuleBar.SetTargetPreset(targetFps);
    }

    private void TogglePrivacy()
    {
        if (_rdSession != 0)
        {
            RunRustDeskCommand(() =>
            {
                bool next = !_remotePrivacyEnabled;
                _shell.RustDesk.SetPrivacyMode(_rdSession, next);
                _remotePrivacyEnabled = next;
                _capsuleBar.SetPrivacyActive(next);
            });
            return;
        }
        if (_remoteClient is not { } client) return;
        bool enabled = !_remotePrivacyEnabled;
        if (client.SendControlJson(JsonSerializer.Serialize(new { type = "privacy_mode", enabled })) == 0)
        {
            _remotePrivacyEnabled = enabled;
            _capsuleBar.SetPrivacyActive(enabled);
        }
        else _capsuleBar.SetNotice("无法切换隐私屏，请检查远端连接和权限。");
    }

    private void ToggleVirtualDisplay()
    {
        if (_remoteClient is not { } client) return;
        bool enabled = !_remoteVirtualDisplayEnabled;
        uint w = _inputRouter.RemoteVideoWidth > 0 ? (uint)_inputRouter.RemoteVideoWidth : 1920u;
        uint h = _inputRouter.RemoteVideoHeight > 0 ? (uint)_inputRouter.RemoteVideoHeight : 1080u;
        w -= w % 2;
        h -= h % 2;
        ushort hz = (ushort)Math.Clamp(_displayRefreshHz, 30, 120);
        if (client.SendControlJson(JsonSerializer.Serialize(new { type = "virtual_display_toggle", enabled, width = w, height = h, refresh_hz = hz })) == 0)
        {
            _remoteVirtualDisplayEnabled = enabled;
            _capsuleBar.SetVirtualDisplayActive(enabled);
        }
        else _capsuleBar.SetNotice("无法操作虚拟屏，请检查远端连接后重试。");
    }

    private void ToggleRemoteMute()
    {
        if (_rdSession != 0)
        {
            RunRustDeskCommand(() =>
            {
                bool next = !_remoteAudioMuted;
                _shell.RustDesk.SetAudioMute(_rdSession, next);
                _remoteAudioMuted = next;
                _capsuleBar.SetMuted(next);
            });
            return;
        }
        if (_remoteClient is not { } client) return;
        _remoteAudioMuted = !_remoteAudioMuted;
        _capsuleBar.SetMuted(_remoteAudioMuted);
        client.SetAudioMuted(_remoteAudioMuted);
        if (client.SendControlJson(JsonSerializer.Serialize(new { type = "audio_config", enabled = !_remoteAudioMuted })) != 0)
            _capsuleBar.SetNotice("远端声音设置发送失败，请检查连接。");
    }

    private void SendSystemKeyChord(StreamKeyChord chord)
    {
        if (!AllowRemoteInput || InputSink is not { } input) return;
        switch (chord)
        {
            case StreamKeyChord.Sas:
                if (_rdSession != 0) RunRustDeskCommand(() => _shell.RustDesk.SendSas(_rdSession));
                else _remoteClient?.SendControlJson("{\"type\":\"send_sas\"}");
                break;
            case StreamKeyChord.WinOrCmd:
                input.SendKey(0xE05B, true, 0x08);
                input.SendKey(0xE05B, false, 0x00);
                break;
            case StreamKeyChord.AltTab:
                input.SendKey(0x0038, true, 0x04);
                input.SendKey(0x000F, true, 0x04);
                input.SendKey(0x000F, false, 0x04);
                input.SendKey(0x0038, false, 0x00);
                break;
            case StreamKeyChord.LockScreen:
                if (_session.Device.Platform == DevicePlatform.Macos)
                {
                    input.SendKey(0x001D, true, 0x02);
                    input.SendKey(0xE05B, true, 0x0A);
                    input.SendKey(0x0010, true, 0x0A);
                    input.SendKey(0x0010, false, 0x0A);
                    input.SendKey(0xE05B, false, 0x02);
                    input.SendKey(0x001D, false, 0x00);
                }
                else
                {
                    input.SendKey(0xE05B, true, 0x08);
                    input.SendKey(0x0026, true, 0x08);
                    input.SendKey(0x0026, false, 0x08);
                    input.SendKey(0xE05B, false, 0x00);
                }
                break;
        }
    }

    private void ToggleFullScreen()
    {
        _isFullScreen = !_isFullScreen;
        AppWindow.SetPresenter(_isFullScreen ? AppWindowPresenterKind.FullScreen : AppWindowPresenterKind.Overlapped);
    }

    internal SidecarSessionContext? CurrentSidecarContext() =>
        Volatile.Read(ref _mediaReady) ? Volatile.Read(ref _connectedSidecar) : null;

    private void OpenToolDrawer(string title, Func<SidecarSessionContext?, FrameworkElement> build)
    {
        ToolDrawerHost.Children.Clear();
        var context = CurrentSidecarContext();
        var panel = new Grid
        {
            Width = Math.Clamp(VideoInputSurface.ActualWidth - 32, 240, 680),
            RequestedTheme = Application.Current.RequestedTheme == ApplicationTheme.Light ? ElementTheme.Light : ElementTheme.Dark,
        };
        panel.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        panel.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        var close = new Button
        {
            Content = $"关闭{title}", IsTabStop = false, AllowFocusOnInteraction = false,
            HorizontalAlignment = HorizontalAlignment.Right, Margin = new Thickness(12, 10, 12, 0),
        };
        close.Click += (_, _) => { ToolDrawerHost.Children.Clear(); RestoreVideoFocus(); };
        panel.Children.Add(close);
        FrameworkElement content = context is not null && _remoteClient is not null
            ? build(context)
            : new TextBlock
            {
                Text = "当前没有已认证的直连会话。连接远端后即可使用此工具。",
                Foreground = UiFactory.SubtleText, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(14),
            };
        Grid.SetRow(content, 1);
        panel.Children.Add(content);
        var frame = new Border
        {
            Background = UiFactory.CardBg, BorderBrush = UiFactory.CardBorder,
            BorderThickness = new Thickness(1), CornerRadius = UiFactory.OuterRadius, Child = panel,
        };
        UiFactory.Elevate(frame);
        ToolDrawerHost.Children.Add(frame);
    }

    private void ToggleOsd()
    {
        _showTelemetryOsd = !_showTelemetryOsd;
        TelemetryOsdPanel.Visibility = _showTelemetryOsd ? Visibility.Visible : Visibility.Collapsed;
        _capsuleBar.SetOsdVisible(_showTelemetryOsd);
    }

    private void ToggleExcludeSelf()
    {
        bool exclude = !_excludeSelfFromCapture;
        if (!ApplyCaptureExclusion(exclude)) return;
        _excludeSelfFromCapture = exclude;
        _capsuleBar.SetExcludeSelf(_excludeSelfFromCapture);
    }

    private bool ApplyCaptureExclusion(bool exclude)
    {
        if (SetWindowDisplayAffinity(WindowNative.GetWindowHandle(this), exclude ? WDA_EXCLUDEFROMCAPTURE : WDA_NONE))
            return true;
        _capsuleBar.SetNotice("无法更改本机预览的窗口采集设置。");
        return false;
    }

    private async void OpenDirectFlipHwnd()
    {
        if (_directFlipWindow is not null || _startingStream) return;
        if (!IsLocalPreview)
        {
            if ((_remoteClient is null && _rdFrames is null) || !Volatile.Read(ref _mediaReady))
            {
                _capsuleBar.SetNotice("远端画面就绪后可打开独立显示窗口。");
                return;
            }
            LaunchDirectFlipHwnd(_remoteClient);
            return;
        }
        StopPreview();
        _startingStream = true;
        try { await _streamCleanup; }
        catch (Exception ex)
        {
            if (!_disconnectNotified)
            {
                ErrorDetailText.Text = ex.Message;
                ErrorOverlay.Visibility = Visibility.Visible;
            }
            return;
        }
        finally { _startingStream = false; }
        if (_disconnectNotified) return;
        LaunchDirectFlipHwnd(null);
    }

    private void LaunchDirectFlipHwnd(WindowsRemoteMediaClient? client)
    {
        _directFlipWindow = new DirectFlipStreamWindow();
        _directFlipWindow.Closed += () =>
        {
            DispatcherQueue.TryEnqueue(() =>
            {
                _directFlipWindow = null;
                if (!_disconnectNotified && IsLocalPreview) StartStream();
            });
        };
        _directFlipWindow.Launch(_session.Device.DisplayName, _session.Settings.TargetFps, _allowTearing,
            _excludeSelfFromCapture, _rustCore, _diagnostics, client, _rdFrames);
    }

    private void OnRetryCaptureClick(object sender, RoutedEventArgs e)
    {
        RestoreVideoFocus();
        StartStream();
    }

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
                string? notice = doc.RootElement.TryGetProperty("notice", out var noticeField) ? noticeField.GetString() : null;
                bool? virtualDisplay = doc.RootElement.TryGetProperty("virtual_display_enabled", out var virtualField) &&
                    virtualField.ValueKind is JsonValueKind.True or JsonValueKind.False ? virtualField.GetBoolean() : null;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (_disconnectNotified) return;
                    _capsuleBar.SetRemoteDisplays(list, activeIdx);
                    _capsuleBar.SetNotice(notice);
                    if (virtualDisplay is bool enabled)
                    {
                        _remoteVirtualDisplayEnabled = enabled;
                        _capsuleBar.SetVirtualDisplayActive(enabled);
                    }
                });
            }
            else if (type == "session_permissions" &&
                doc.RootElement.TryGetProperty("permissions", out var granted) && granted.TryGetUInt16(out ushort permissions))
            {
                DispatcherQueue.TryEnqueue(() => ApplyInputPermission((permissions & KfrStreamNative.PermInput) != 0));
            }
            else if (type == "permission_revoked")
            {
                string reason = doc.RootElement.TryGetProperty("reason", out var rp) ? (rp.GetString() ?? "revoked") : "revoked";
                bool revokedInput = doc.RootElement.TryGetProperty("permission", out var revoked) &&
                    revoked.TryGetUInt16(out ushort permission) && (permission & KfrStreamNative.PermInput) != 0;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (revokedInput) ApplyInputPermission(false);
                    if (!_disconnectNotified) _capsuleBar.SetNotice($"远端已撤销权限（{reason}）");
                });
            }
        }
        catch (Exception ex) { System.Diagnostics.Trace.WriteLine($"[kfr-client] ignored malformed control msg: {ex.Message}"); }
    }

    private void ApplyInputPermission(bool allowed)
    {
        if (_disconnectNotified) return;
        _remoteAllowsInput = allowed;
        _capsuleBar.SetControlAvailable(MayControl);
        if (!allowed) SetViewOnly(true);
        else _capsuleBar.SetViewOnly(IsViewOnly);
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

    internal Task RequestCloseAsync() => _closing ??= CloseStreamAsync();

    private async Task CloseStreamAsync()
    {
        if (_disconnectNotified) return;
        _disconnectNotified = true;
        await Task.Yield();
        _shell.KeyboardMappingChanged -= ApplyKeyboardMapping;
        _shell.RustDesk.EventReceived -= OnRustDeskEvent;
        _dragDrop.Dispose();
        _capsuleBar.Stop();
        _keyboardHook?.Dispose(); _keyboardHook = null;
        _fileClipboardOffer.Dispose();
        _directFlipWindow?.Close(); _directFlipWindow = null;
        StopPreview(); StopRemoteClient();
        try { await Task.WhenAll(_streamStart, _streamCleanup); }
        catch (Exception ex) { System.Diagnostics.Trace.TraceError(ex.Message); }
        _onDisconnected(_session.Id);
        _allowClose = true;
        Close();
    }
    private void RunRustDeskCommand(Action command)
    {
        try { command(); }
        catch (KfrRdBridgeException error) { _capsuleBar.SetNotice(error.Message); }
    }

    private sealed class RustDeskInput(KfrRdBridgeClient bridge, ulong handle, Action<string> onError) : IStreamInputSink
    {
        private bool _reportedError;
        public void SendMouseAbs(double x, double y) => Send(new { type = "mouse_move", x, y });
        public void SendMouseButton(int button, bool pressed) => Send(new { type = "mouse_button", button, pressed });
        public void SendMouseWheel(int x, int y) => Send(new { type = "mouse_wheel", x, y });
        public void SendKey(ushort scancode, bool pressed, byte modifiers) => Send(new { type = "key", scancode, pressed, modifiers });

        private void Send(object payload)
        {
            try
            {
                bridge.SendInput(handle, payload);
                _reportedError = false;
            }
            catch (KfrRdBridgeException error)
            {
                if (!_reportedError) onError(error.Message);
                _reportedError = true;
            }
        }
    }
}
