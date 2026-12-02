// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Live streaming window (<= 350 lines): hosts shared `D3D11VideoSurface`, WASAPI audio playback,
// macOS-aligned "控制中心" menu, bidirectional clipboard, semantic cursor shape, and 6-stage Telemetry OSD.

using System.Runtime.InteropServices;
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

    [DllImport("user32.dll")] private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);
    [DllImport("dwmapi.dll")] private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private readonly ActiveStreamSession _session;
    private readonly bool _allowTearing;
    private readonly int _displayRefreshHz;
    private readonly RustCoreControllerClient? _rustCore;
    private readonly WindowsDiagnosticsManager? _diagnostics;
    private readonly Action<string> _onDisconnected;
    private readonly StreamInputRouter _inputRouter;
    private readonly WindowsClipboardSync _clipboardSync = new();
    private readonly ControlCenterState _ccState = new();

    private LocalSurfacePreview? _preview;
    private WindowsRemoteMediaClient? _remoteClient;
    private DirectFlipStreamWindow? _directFlipWindow;
    private DispatcherTimer? _clipboardTimer;
    private bool _excludeSelfFromCapture = true;
    private bool _disconnectNotified;
    private bool _started;

    private bool IsLocalPreview => string.Equals(_session.Device.Id, "local-this-windows", StringComparison.Ordinal);
    private bool AllowRemoteInput => !IsLocalPreview && _session.EffectivePermission != SharePermission.ViewOnly;

    public StreamSessionWindow(
        ActiveStreamSession session, bool allowTearing, int displayRefreshHz,
        RustCoreControllerClient? rustCore, RustPolicyVerdictDto? clientPolicyVerdict,
        WindowsDiagnosticsManager? diagnostics, Action<string> onDisconnected)
    {
        _session = session;
        _allowTearing = allowTearing;
        _displayRefreshHz = displayRefreshHz > 0 ? displayRefreshHz : session.Settings.TargetFps;
        _rustCore = rustCore;
        _diagnostics = diagnostics;
        _onDisconnected = onDisconnected;

        InitializeComponent();
        _inputRouter = new StreamInputRouter(VideoInputSurface, session.Device.Platform);
        _ccState.ActiveTargetFps = (ushort)Math.Clamp(session.Settings.TargetFps, 30, 240);
        _ccState.ActiveBitrateKbps = (uint)Math.Clamp(session.Settings.BitrateKbps, 4_000, 500_000);
        _ccState.SwapCtrlCmd = _inputRouter.SwapCtrlCmd;
        _ccState.AllowClipboardSync = AllowRemoteInput;
        _ccState.ClipboardSyncEnabled = AllowRemoteInput;
        _ccState.SupportsRemotePrivacy = session.Device.Platform == DevicePlatform.Macos && AllowRemoteInput;

        Title = AppStrings.F("stream.title", session.Device.DisplayName);
        OsdToggleButton.Content = AppStrings.T("stream.osd_show");
        AppWindow.Resize(new SizeInt32(1280, 760));
        string icoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (File.Exists(icoPath)) AppWindow.SetIcon(icoPath);

        IntPtr hwnd = WindowNative.GetWindowHandle(this);
        int dark = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));
        HudDeviceName.Text = session.Device.DisplayName;
        HudRouteLabel.Text = session.NegotiatedRoute switch
        {
            ConnectionRoute.L1DirectUdp => "L1 Direct",
            ConnectionRoute.L2QuicRelay => "L2 QUIC Relay",
            _ => "L3 TLS 443",
        };
        if (IsLocalPreview)
        {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            HudTelemetryText.Text = $"{session.Settings.CodecDisplayName} · 目标 {session.Settings.TargetFps} FPS · 正在启动本机预览…";
        }
        else
        {
            ControlCenterButton.Visibility = Visibility.Visible;
            OsdToggleButton.Visibility = Visibility.Collapsed;
            ExcludeSelfButton.Visibility = Visibility.Collapsed;
            DirectFlipButton.Visibility = Visibility.Collapsed;
            HudTelemetryText.Text = $"正在连接远端 ({session.Device.ObservedAddress ?? ":52888"}) · E2EE…";
        }
        OsdPolicyLine.Text = clientPolicyVerdict is not null
            ? $"Rust Policy: {clientPolicyVerdict.MatchedRuleId ?? "DefaultProfile"} (max {clientPolicyVerdict.MaxFps} FPS)"
            : "Rust Policy: unavailable";

        Closed += OnWindowClosed;
        StreamSwapChainPanel.Loaded += (_, _) =>
        {
            if (_started) return;
            _started = true;
            if (IsLocalPreview) StartPreview();
            else StartRemoteClient();
        };
    }

    private void StartRemoteClient()
    {
        StopRemoteClient();
        ErrorOverlay.Visibility = Visibility.Collapsed;
        string endpoint = _session.Device.ObservedAddress ?? "";
        string spkiPin = _session.Device.LanDirectSpkiPin ?? "";
        string sid = _session.Device.LanDirectSessionId ?? _session.Id;
        if (string.IsNullOrWhiteSpace(endpoint) || string.IsNullOrWhiteSpace(spkiPin))
        {
            ErrorDetailText.Text = "缺少远端地址或安全指纹，请重新发起连接。";
            ErrorOverlay.Visibility = Visibility.Visible;
            return;
        }

        uint pxW = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualWidth * StreamSwapChainPanel.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualHeight * StreamSwapChainPanel.CompositionScaleY));

        var client = new WindowsRemoteMediaClient(
            (state, detail) => DispatcherQueue.TryEnqueue(() =>
            {
                if (state == 2)
                {
                    ErrorOverlay.Visibility = Visibility.Collapsed;
                    HudTelemetryText.Text = $"已连接 ({detail}) · 等待首帧…";
                }
                else if (state is 3 or 4)
                {
                    ErrorDetailText.Text = string.IsNullOrWhiteSpace(detail)
                        ? $"连接远端 ({endpoint}) 失败或超时，请确认对端已在线并放行 UDP 52888。"
                        : detail;
                    ErrorOverlay.Visibility = Visibility.Visible;
                    HudTelemetryText.Text = "远端连接已断开";
                }
            }),
            t =>
            {
                if (t.CaptureWidth > 0 && t.CaptureHeight > 0)
                {
                    _inputRouter.RemoteVideoWidth = t.CaptureWidth;
                    _inputRouter.RemoteVideoHeight = t.CaptureHeight;
                    _ccState.CaptureWidth = t.CaptureWidth;
                    _ccState.CaptureHeight = t.CaptureHeight;
                }
                UpdateTelemetryHud(t, isRemote: true);
            },
            json => StreamControlCenter.HandleIncomingControlJson(
                json,
                (displays, activeIdx) => DispatcherQueue.TryEnqueue(() => { _ccState.Displays = displays; _ccState.ActiveDisplayIndex = activeIdx; }),
                shape => DispatcherQueue.TryEnqueue(() =>
                {
                    _ccState.LastRemoteCursorShape = shape;
                    if (_ccState.SyncRemoteCursorShape)
                        VideoInputSurface.SurfaceCursor = StreamControlCenter.CreateCursorForShape(shape);
                }),
                text =>
                {
                    if (AllowRemoteInput && _ccState.ClipboardSyncEnabled)
                        DispatcherQueue.TryEnqueue(() => _clipboardSync.ApplyRemoteText(text, WindowNative.GetWindowHandle(this)));
                }),
            audioErr => DispatcherQueue.TryEnqueue(() =>
            {
                _ccState.AudioError = audioErr;
                _diagnostics?.Log("WARN", "audio", audioErr, _rustCore);
            }));

        try
        {
            if (client.StartAndConnect(
                StreamSwapChainPanel, pxW, pxH,
                StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY,
                endpoint, spkiPin, sid, 0, 0, _ccState.ActiveTargetFps, _ccState.ActiveBitrateKbps))
            {
                _remoteClient = client;
                StartClipboardSyncTimer();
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

    private void StartClipboardSyncTimer()
    {
        StopClipboardSyncTimer();
        if (!AllowRemoteInput) return;
        _clipboardSync.Enabled = _ccState.ClipboardSyncEnabled;
        _clipboardSync.ResetBaseline();
        _clipboardTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(400) };
        _clipboardTimer.Tick += (_, _) =>
        {
            if (AllowRemoteInput && _remoteClient is not null && _clipboardSync.TryPollLocalChange(out ulong seq, out string text))
                _remoteClient.SendClipboardText(seq, text);
        };
        _clipboardTimer.Start();
    }

    private void StopClipboardSyncTimer()
    {
        _clipboardTimer?.Stop();
        _clipboardTimer = null;
    }

    private void OnControlCenterClick(object sender, RoutedEventArgs e)
    {
        var flyout = StreamControlCenter.BuildFlyout(
            _ccState,
            (dispIdx, fps, brKbps) =>
            {
                ushort nextFps = fps ?? _ccState.ActiveTargetFps;
                uint nextBr = brKbps ?? _ccState.ActiveBitrateKbps;
                if (_remoteClient?.SendReconfigureStream(0, 0, nextFps, nextBr, dispIdx) == true)
                {
                    if (dispIdx.HasValue) _ccState.ActiveDisplayIndex = dispIdx.Value;
                    _ccState.ActiveTargetFps = nextFps;
                    _ccState.ActiveBitrateKbps = nextBr;
                }
            },
            () =>
            {
                bool next = !_ccState.RemoteAudioEnabled;
                if (_remoteClient?.SendAudioConfig(next) == true) _ccState.RemoteAudioEnabled = next;
            },
            () => { _ccState.LocalAudioMuted = !_ccState.LocalAudioMuted; _remoteClient?.SetAudioMuted(_ccState.LocalAudioMuted); },
            () => { if (!AllowRemoteInput) return; _ccState.ClipboardSyncEnabled = !_ccState.ClipboardSyncEnabled; _clipboardSync.Enabled = _ccState.ClipboardSyncEnabled; },
            () => { _ccState.SwapCtrlCmd = !_ccState.SwapCtrlCmd; _inputRouter.SwapCtrlCmd = _ccState.SwapCtrlCmd; },
            () =>
            {
                _ccState.SyncRemoteCursorShape = !_ccState.SyncRemoteCursorShape;
                string shape = _ccState.SyncRemoteCursorShape ? _ccState.LastRemoteCursorShape : "arrow";
                VideoInputSurface.SurfaceCursor = StreamControlCenter.CreateCursorForShape(shape);
            },
            () =>
            {
                if (!_ccState.SupportsRemotePrivacy) return;
                bool next = !_ccState.RemotePrivacyEnabled;
                if (_remoteClient?.SendPrivacyMode(next) == true) _ccState.RemotePrivacyEnabled = next;
            },
            ToggleOsd,
            () => _remoteClient?.RequestKeyframeThrottled("manual_refresh"),
            ToggleFullScreen,
            Close);
        flyout.ShowAt(ControlCenterButton);
    }

    private void ToggleOsd()
    {
        _ccState.ShowTelemetryOsd = !_ccState.ShowTelemetryOsd;
        TelemetryOsdPanel.Visibility = _ccState.ShowTelemetryOsd ? Visibility.Visible : Visibility.Collapsed;
        OsdToggleButton.Content = _ccState.ShowTelemetryOsd ? AppStrings.T("stream.osd_hide") : AppStrings.T("stream.osd_show");
    }

    private void ToggleFullScreen()
    {
        _ccState.IsFullScreen = !_ccState.IsFullScreen;
        AppWindow.SetPresenter(_ccState.IsFullScreen ? AppWindowPresenterKind.FullScreen : AppWindowPresenterKind.Overlapped);
    }

    private void StartPreview()
    {
        StopPreview();
        ErrorOverlay.Visibility = Visibility.Collapsed;
        uint pxW = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualWidth * StreamSwapChainPanel.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualHeight * StreamSwapChainPanel.CompositionScaleY));

        var preview = new LocalSurfacePreview();
        preview.TelemetryUpdated += t => UpdateTelemetryHud(t, isRemote: false);
        preview.ErrorOccurred += err => DispatcherQueue.TryEnqueue(() => { ErrorDetailText.Text = err; ErrorOverlay.Visibility = Visibility.Visible; });
        try
        {
            preview.StartForSwapChainPanel(StreamSwapChainPanel, pxW, pxH, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY, _session.Settings.TargetFps);
            _preview = preview;
        }
        catch (Exception ex) { preview.Dispose(); ErrorDetailText.Text = ex.Message; ErrorOverlay.Visibility = Visibility.Visible; }
    }

    private void UpdateTelemetryHud(LoopbackTelemetry t, bool isRemote)
    {
        string jank = ClassifyLoopbackJank(_rustCore, t);
        _diagnostics?.RecordPerfSample(t.RenderFps, t.CaptureFps, t.RenderMs, t.CaptureMs, t.CaptureWidth, t.CaptureHeight, t.PixelFormat, jank);
        DispatcherQueue.TryEnqueue(() =>
        {
            HudTelemetryText.Text = isRemote
                ? $"{t.RenderFps:F0} FPS · {t.CaptureWidth}×{t.CaptureHeight} {t.PixelFormat} · {t.RenderMs:F2}ms · {t.GpuName}"
                : $"{t.RenderFps:F0} FPS (采集 {t.CaptureFps:F0} / 屏 {_displayRefreshHz}Hz) · {t.CaptureWidth}×{t.CaptureHeight} {t.PixelFormat} · {t.RenderMs:F2}ms";
            if (_ccState.ShowTelemetryOsd)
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
    private void StopRemoteClient() { StopClipboardSyncTimer(); _remoteClient?.Dispose(); _remoteClient = null; }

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
    private void OnVideoKeyDown(object sender, KeyRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null) _inputRouter.OnKey(_remoteClient, e, true); }
    private void OnVideoKeyUp(object sender, KeyRoutedEventArgs e) { if (AllowRemoteInput && _remoteClient is not null) _inputRouter.OnKey(_remoteClient, e, false); }

    private void OnToggleOsdClick(object sender, RoutedEventArgs e) => ToggleOsd();

    private void OnToggleExcludeSelfClick(object sender, RoutedEventArgs e)
    {
        _excludeSelfFromCapture = !_excludeSelfFromCapture;
        SetWindowDisplayAffinity(WindowNative.GetWindowHandle(this), _excludeSelfFromCapture ? WDA_EXCLUDEFROMCAPTURE : WDA_NONE);
        ExcludeSelfButton.Content = _excludeSelfFromCapture ? "防套娃: 开" : "防套娃: 关";
    }

    private void OnOpenDirectFlipHwndClick(object sender, RoutedEventArgs e)
    {
        if (_directFlipWindow is { IsOpen: true }) return;
        StopPreview();
        _directFlipWindow = new DirectFlipStreamWindow();
        _directFlipWindow.Closed += () => { _directFlipWindow = null; DispatcherQueue.TryEnqueue(() => { if (!_disconnectNotified) StartPreview(); }); };
        _directFlipWindow.Launch(_session.Device.DisplayName, _session.Settings.TargetFps, _allowTearing, _excludeSelfFromCapture, _rustCore, _diagnostics);
    }

    private void OnRetryCaptureClick(object sender, RoutedEventArgs e) { if (IsLocalPreview) StartPreview(); else StartRemoteClient(); }
    private void OnDisconnectClick(object sender, RoutedEventArgs e) => Close();

    private void OnWindowClosed(object sender, WindowEventArgs args)
    {
        _directFlipWindow?.Close(); _directFlipWindow = null;
        StopPreview(); StopRemoteClient();
        if (!_disconnectNotified) { _disconnectNotified = true; _onDisconnected(_session.Id); }
    }
}
