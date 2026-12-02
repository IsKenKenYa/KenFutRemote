// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Live streaming window: runs real DXGI Desktop Duplication -> Hardware D3D11 Zero-Copy FLIP_DISCARD
// loopback with collapsible 6-stage Telemetry OSD (wired to shared Rust `kfr_core_telemetry_classify_jank`)
// and opt-in 2Hz performance sampling.

using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.NativeStream;
using KenFutRemote.WinUI.Rendering;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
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
    private readonly RustPolicyVerdictDto? _clientPolicyVerdict;
    private readonly WindowsDiagnosticsManager? _diagnostics;
    private readonly Action<string> _onDisconnected;

    private D3D11ZeroCopyLoopback? _loopback;
    private DirectFlipStreamWindow? _directFlipWindow;
    private bool _excludeSelfFromCapture = true;
    private bool _showTelemetryOsd;
    private bool _disconnectNotified;
    private bool _started;

    public StreamSessionWindow(
        ActiveStreamSession session,
        bool allowTearing,
        int displayRefreshHz,
        RustCoreControllerClient? rustCore,
        RustPolicyVerdictDto? clientPolicyVerdict,
        WindowsDiagnosticsManager? diagnostics,
        Action<string> onDisconnected)
    {
        _session = session;
        _allowTearing = allowTearing;
        _displayRefreshHz = displayRefreshHz > 0 ? displayRefreshHz : session.Settings.TargetFps;
        _rustCore = rustCore;
        _clientPolicyVerdict = clientPolicyVerdict;
        _diagnostics = diagnostics;
        _onDisconnected = onDisconnected;

        InitializeComponent();

        Title = $"远控画面 — {session.Device.DisplayName}";
        AppWindow.Resize(new SizeInt32(1280, 760));
        string icoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (File.Exists(icoPath))
        {
            AppWindow.SetIcon(icoPath);
        }

        IntPtr hwnd = WindowNative.GetWindowHandle(this);
        int dark = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

        HudDeviceName.Text = session.Device.DisplayName;
        HudRouteLabel.Text = session.NegotiatedRoute switch
        {
            ConnectionRoute.L1DirectUdp => "L1 Direct",
            ConnectionRoute.L2QuicRelay => "L2 QUIC Relay",
            _ => "L3 TLS 443",
        };
        HudTelemetryText.Text = $"{session.Settings.CodecDisplayName} · 目标 {session.Settings.TargetFps} FPS · 正在启动 DXGI 零拷贝采集…";
        OsdPolicyLine.Text = clientPolicyVerdict is not null
            ? $"Rust Policy: {clientPolicyVerdict.MatchedRuleId ?? "DefaultProfile"} (max {clientPolicyVerdict.MaxFps} FPS)"
            : "Rust Policy: unavailable";

        Closed += OnWindowClosed;
        StreamSwapChainPanel.Loaded += OnSwapChainPanelLoaded;
    }

    private void OnSwapChainPanelLoaded(object sender, RoutedEventArgs e)
    {
        if (!_started)
        {
            _started = true;
            StartLoopback();
        }
    }

    private void StartLoopback()
    {
        StopLoopback();
        ErrorOverlay.Visibility = Visibility.Collapsed;

        uint pxW = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualWidth * StreamSwapChainPanel.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualHeight * StreamSwapChainPanel.CompositionScaleY));

        var loopback = new D3D11ZeroCopyLoopback();
        loopback.TelemetryUpdated += telemetry =>
        {
            string jankCause = ClassifyLoopbackJank(_rustCore, telemetry);

            _diagnostics?.RecordPerfSample(
                telemetry.RenderFps,
                telemetry.CaptureFps,
                telemetry.RenderMs,
                telemetry.CaptureMs,
                telemetry.CaptureWidth,
                telemetry.CaptureHeight,
                telemetry.PixelFormat,
                jankCause);

            DispatcherQueue.TryEnqueue(() =>
            {
                HudTelemetryText.Text =
                    $"{telemetry.RenderFps:F0} FPS (采集 {telemetry.CaptureFps:F0} / 屏 {_displayRefreshHz}Hz) · {telemetry.CaptureWidth}×{telemetry.CaptureHeight} {telemetry.PixelFormat} · {telemetry.RenderMs:F2}ms · {telemetry.GpuName}";

                if (_showTelemetryOsd)
                {
                    OsdFpsLine.Text = $"Render {telemetry.RenderFps:F1} FPS | Capture {telemetry.CaptureFps:F1} FPS | Display {_displayRefreshHz} Hz";
                    OsdTimingLine.Text = $"Render {telemetry.RenderMs:F2} ms | Capture {telemetry.CaptureMs:F2} ms | Dropped {telemetry.DroppedFrames}";
                    OsdBottleneckLine.Text = $"Surface: {telemetry.CaptureWidth}×{telemetry.CaptureHeight} {telemetry.PixelFormat} | Primary Bottleneck: {jankCause}";
                }
            });
        };
        loopback.ErrorOccurred += err =>
        {
            _diagnostics?.Log("ERROR", "d3d11", err, _rustCore);
            DispatcherQueue.TryEnqueue(() =>
            {
                ErrorDetailText.Text = err;
                ErrorOverlay.Visibility = Visibility.Visible;
            });
        };

        try
        {
            loopback.StartForSwapChainPanel(
                StreamSwapChainPanel,
                pxW,
                pxH,
                StreamSwapChainPanel.CompositionScaleX,
                StreamSwapChainPanel.CompositionScaleY,
                _session.Settings.TargetFps);
            _loopback = loopback;
            _diagnostics?.Log("INFO", "stream", $"D3D11 零拷贝采集已启动：{loopback.GpuName} ({loopback.CaptureWidth}x{loopback.CaptureHeight})", _rustCore);
        }
        catch (Exception ex)
        {
            loopback.Dispose();
            _diagnostics?.Log("ERROR", "stream", $"D3D11 启动失败：{ex.Message}", _rustCore);
            ErrorDetailText.Text = ex.Message;
            ErrorOverlay.Visibility = Visibility.Visible;
            HudTelemetryText.Text = "采集启动失败";
        }
    }

    internal static string ClassifyLoopbackJank(RustCoreControllerClient? rustCore, LoopbackTelemetry telemetry)
    {
        // Desktop Duplication is change-driven (a healthy 30 FPS or static desktop is NOT jank).
        // Trigger bottleneck attribution strictly on processing latency or observed dropped frames.
        bool isDegraded = telemetry.DroppedFrames > 0
            || telemetry.RenderMs > 4.5
            || telemetry.CaptureMs > 8.0;
        if (!isDegraded) return "healthy";

        if (rustCore is { IsLoaded: true, HasM2Exports: true })
        {
            ulong captureUs = (ulong)Math.Max(0, Math.Round(telemetry.CaptureMs * 1000.0));
            ulong renderUs = (ulong)Math.Max(0, Math.Round(telemetry.RenderMs * 1000.0));
            return rustCore.ClassifyJank(
                captureUs: captureUs,
                encodeUs: 0,
                networkUs: 0,
                jitterUs: 0,
                decodeUs: 0,
                renderUs: renderUs,
                droppedBefore: telemetry.DroppedFrames);
        }

        if (telemetry.DroppedFrames > 4) return "frame_loss";
        if (telemetry.RenderMs > 6.5) return "render";
        if (telemetry.CaptureMs > 8.0) return "capture";
        return "healthy";
    }

    public void UpdateTargetFps(int targetFps)
    {
        _loopback?.UpdateTargetFps(targetFps);
        _directFlipWindow?.UpdateTargetFps(targetFps);
    }

    private void StopLoopback()
    {
        if (_loopback is not null)
        {
            _loopback.Dispose();
            _loopback = null;
        }
    }

    private void OnSwapChainPanelSizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (_loopback is null) return;
        uint pxW = (uint)Math.Max(64, Math.Round(e.NewSize.Width * StreamSwapChainPanel.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(e.NewSize.Height * StreamSwapChainPanel.CompositionScaleY));
        _loopback.RequestResize(pxW, pxH, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
    }

    private void OnSwapChainPanelScaleChanged(SwapChainPanel sender, object args)
    {
        if (_loopback is null) return;
        uint pxW = (uint)Math.Max(64, Math.Round(sender.ActualWidth * sender.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(sender.ActualHeight * sender.CompositionScaleY));
        _loopback.RequestResize(pxW, pxH, sender.CompositionScaleX, sender.CompositionScaleY);
    }

    private void OnToggleOsdClick(object sender, RoutedEventArgs e)
    {
        _showTelemetryOsd = !_showTelemetryOsd;
        TelemetryOsdPanel.Visibility = _showTelemetryOsd ? Visibility.Visible : Visibility.Collapsed;
        OsdToggleButton.Content = _showTelemetryOsd ? "隐藏 OSD" : "性能 OSD";
    }

    private void OnToggleExcludeSelfClick(object sender, RoutedEventArgs e)
    {
        _excludeSelfFromCapture = !_excludeSelfFromCapture;
        IntPtr hwnd = WindowNative.GetWindowHandle(this);
        SetWindowDisplayAffinity(hwnd, _excludeSelfFromCapture ? WDA_EXCLUDEFROMCAPTURE : WDA_NONE);
        ExcludeSelfButton.Content = _excludeSelfFromCapture ? "防套娃: 开" : "防套娃: 关";
    }

    private void OnOpenDirectFlipHwndClick(object sender, RoutedEventArgs e)
    {
        if (_directFlipWindow is { IsOpen: true })
        {
            return;
        }

        StopLoopback();
        HudTelemetryText.Text = "已切换至独立 Win32 HWND DirectFlip 窗口（关闭该窗口后自动恢复）";

        _directFlipWindow = new DirectFlipStreamWindow();
        _directFlipWindow.Closed += () =>
        {
            _directFlipWindow = null;
            DispatcherQueue.TryEnqueue(() =>
            {
                if (!_disconnectNotified)
                {
                    StartLoopback();
                }
            });
        };
        _directFlipWindow.Launch(
            _session.Device.DisplayName,
            _session.Settings.TargetFps,
            _allowTearing,
            _excludeSelfFromCapture,
            _rustCore,
            _diagnostics);
    }

    private void OnRetryCaptureClick(object sender, RoutedEventArgs e)
    {
        StartLoopback();
    }

    private void OnDisconnectClick(object sender, RoutedEventArgs e)
    {
        Close();
    }

    private void OnWindowClosed(object sender, WindowEventArgs args)
    {
        _directFlipWindow?.Close();
        _directFlipWindow = null;
        StopLoopback();

        if (!_disconnectNotified)
        {
            _disconnectNotified = true;
            _onDisconnected(_session.Id);
        }
    }
}
