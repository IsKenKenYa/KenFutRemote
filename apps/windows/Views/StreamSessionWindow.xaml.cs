// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Live streaming window: runs real DXGI Desktop Duplication -> Hardware D3D11 Zero-Copy FLIP_DISCARD
// loopback with collapsible 6-stage Telemetry OSD (wired to shared Rust `kfr_core_telemetry_classify_jank`)
// and opt-in 2Hz performance sampling.

using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Media;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.NativeStream;
using KenFutRemote.WinUI.Rendering;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.Graphics;
using Windows.System;
using Windows.UI.Core;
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
    private WindowsRemoteMediaClient? _remoteClient;
    private DirectFlipStreamWindow? _directFlipWindow;
    private bool _excludeSelfFromCapture = true;
    private bool _showTelemetryOsd;
    private bool _disconnectNotified;
    private bool _started;
    private int _remoteVideoWidth = 1920;
    private int _remoteVideoHeight = 1080;
    private bool _leftButtonHeld;
    private bool _rightButtonHeld;
    private bool _middleButtonHeld;

    private bool IsLocalLoopback => string.Equals(_session.Device.Id, "local-this-windows", StringComparison.Ordinal);
    private bool AllowRemoteInput => !IsLocalLoopback && _session.EffectivePermission != SharePermission.ViewOnly;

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

        Title = AppStrings.F("stream.title", session.Device.DisplayName);
        OsdToggleButton.Content = AppStrings.T("stream.osd_show");
        AppWindow.Resize(new SizeInt32(1280, 760));
        string icoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (File.Exists(icoPath))
        {
            AppWindow.SetIcon(icoPath);
        }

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
        if (IsLocalLoopback)
        {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            HudTelemetryText.Text = $"{session.Settings.CodecDisplayName} · 目标 {session.Settings.TargetFps} FPS · 正在启动 DXGI 零拷贝采集…";
        }
        else
        {
            ExcludeSelfButton.Visibility = Visibility.Collapsed;
            DirectFlipButton.Visibility = Visibility.Collapsed;
            HudTelemetryText.Text = $"正在连接远端媒体端口 ({session.Device.ObservedAddress ?? ":52889"}) · E2EE…";
        }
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
            if (IsLocalLoopback) StartLoopback();
            else StartRemoteClient();
        }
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
            ErrorDetailText.Text = "缺少远端媒体端口或 SPKI 指纹，请先在「远程协助」重新通过 6 位验证码连接。";
            ErrorOverlay.Visibility = Visibility.Visible;
            return;
        }

        uint pxW = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualWidth * StreamSwapChainPanel.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualHeight * StreamSwapChainPanel.CompositionScaleY));

        var client = new WindowsRemoteMediaClient(
            onStateChange: (state, detail) =>
            {
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (state == 2)
                    {
                        ErrorOverlay.Visibility = Visibility.Collapsed;
                        HudTelemetryText.Text = $"已连接 ({detail}) · 等待首帧…";
                        _diagnostics?.Log("INFO", "media_client", $"远端媒体已连接：{detail}", _rustCore);
                    }
                    else if (state == 3 || state == 4)
                    {
                        ErrorDetailText.Text = string.IsNullOrWhiteSpace(detail)
                            ? $"连接远端媒体端口 ({endpoint}) 失败或超时，请确认对方已开启「允许协助」并放行 UDP 52889。"
                            : detail;
                        ErrorOverlay.Visibility = Visibility.Visible;
                        HudTelemetryText.Text = "远端媒体已断开";
                        _diagnostics?.Log("WARN", "media_client", $"远端媒体状态 state={state}: {detail}", _rustCore);
                    }
                });
            },
            onTelemetry: telemetry =>
            {
                if (telemetry.CaptureWidth > 0 && telemetry.CaptureHeight > 0)
                {
                    _remoteVideoWidth = telemetry.CaptureWidth;
                    _remoteVideoHeight = telemetry.CaptureHeight;
                }
                string jankCause = ClassifyLoopbackJank(_rustCore, telemetry);
                _diagnostics?.RecordPerfSample(
                    telemetry.RenderFps, telemetry.CaptureFps, telemetry.RenderMs, telemetry.CaptureMs,
                    telemetry.CaptureWidth, telemetry.CaptureHeight, telemetry.PixelFormat, jankCause);

                DispatcherQueue.TryEnqueue(() =>
                {
                    HudTelemetryText.Text =
                        $"{telemetry.RenderFps:F0} FPS · {telemetry.CaptureWidth}×{telemetry.CaptureHeight} {telemetry.PixelFormat} · {telemetry.RenderMs:F2}ms · {telemetry.GpuName}";
                    if (_showTelemetryOsd)
                    {
                        OsdFpsLine.Text = $"Decode/Render {telemetry.RenderFps:F1} FPS | Display {_displayRefreshHz} Hz";
                        OsdTimingLine.Text = $"Decode+Present {telemetry.RenderMs:F2} ms | Dropped {telemetry.DroppedFrames}";
                        OsdBottleneckLine.Text = $"Surface: {telemetry.CaptureWidth}×{telemetry.CaptureHeight} {telemetry.PixelFormat} | Bottleneck: {jankCause}";
                    }
                });
            });

        try
        {
            if (client.StartAndConnect(
                StreamSwapChainPanel,
                pxW, pxH,
                StreamSwapChainPanel.CompositionScaleX,
                StreamSwapChainPanel.CompositionScaleY,
                endpoint,
                spkiPin,
                sid,
                2560, 1440,
                (ushort)Math.Clamp(_session.Settings.TargetFps, 30, 240),
                (uint)Math.Clamp(_session.Settings.BitrateKbps, 2000, 500_000)))
            {
                _remoteClient = client;
            }
            else
            {
                client.Dispose();
            }
        }
        catch (Exception ex)
        {
            client.Dispose();
            ErrorDetailText.Text = ex.Message;
            ErrorOverlay.Visibility = Visibility.Visible;
        }
    }

    private void StopRemoteClient()
    {
        if (_remoteClient is not null)
        {
            _remoteClient.Dispose();
            _remoteClient = null;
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
        uint pxW = (uint)Math.Max(64, Math.Round(e.NewSize.Width * StreamSwapChainPanel.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(e.NewSize.Height * StreamSwapChainPanel.CompositionScaleY));
        _loopback?.RequestResize(pxW, pxH, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
        _remoteClient?.RequestResize(pxW, pxH, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
    }

    private void OnSwapChainPanelScaleChanged(SwapChainPanel sender, object args)
    {
        uint pxW = (uint)Math.Max(64, Math.Round(sender.ActualWidth * sender.CompositionScaleX));
        uint pxH = (uint)Math.Max(64, Math.Round(sender.ActualHeight * sender.CompositionScaleY));
        _loopback?.RequestResize(pxW, pxH, sender.CompositionScaleX, sender.CompositionScaleY);
        _remoteClient?.RequestResize(pxW, pxH, sender.CompositionScaleX, sender.CompositionScaleY);
    }

    private bool TryMapPointerToVideo(Windows.Foundation.Point pt, bool isDragging, out double normX, out double normY)
    {
        normX = 0;
        normY = 0;
        double surfW = VideoInputSurface.ActualWidth;
        double surfH = VideoInputSurface.ActualHeight;
        if (surfW <= 1 || surfH <= 1) return false;

        double srcAspect = (double)Math.Max(1, _remoteVideoWidth) / Math.Max(1, _remoteVideoHeight);
        double dstAspect = surfW / surfH;

        double vidW, vidH, vidLeft, vidTop;
        if (dstAspect > srcAspect)
        {
            vidH = surfH;
            vidW = surfH * srcAspect;
            vidLeft = (surfW - vidW) * 0.5;
            vidTop = 0;
        }
        else
        {
            vidW = surfW;
            vidH = surfW / srcAspect;
            vidLeft = 0;
            vidTop = (surfH - vidH) * 0.5;
        }

        double rawX = (pt.X - vidLeft) / vidW;
        double rawY = (pt.Y - vidTop) / vidH;

        if (!isDragging && (rawX < 0 || rawX > 1 || rawY < 0 || rawY > 1))
        {
            return false;
        }

        // Prevent accidental macOS Sequoia edge-tiling snap when dragging near letterbox border:
        // keep dragged coordinates cleanly inside [0.004, 0.996] unless cursor is inside valid rect.
        double margin = isDragging ? 0.004 : 0.0;
        normX = Math.Clamp(rawX, margin, 1.0 - margin);
        normY = Math.Clamp(rawY, margin, 1.0 - margin);
        return true;
    }

    private void OnVideoPointerMoved(object sender, PointerRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        var pt = e.GetCurrentPoint(VideoInputSurface).Position;
        bool dragging = _leftButtonHeld || _rightButtonHeld || _middleButtonHeld;
        if (TryMapPointerToVideo(pt, dragging, out double nx, out double ny))
        {
            _remoteClient.SendMouseAbs(nx, ny);
        }
    }

    private void OnVideoPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        VideoInputSurface.Focus(FocusState.Pointer);
        var point = e.GetCurrentPoint(VideoInputSurface);
        if (!TryMapPointerToVideo(point.Position, isDragging: false, out double nx, out double ny))
        {
            return;
        }

        // Always sync exact pointer coordinates BEFORE button down so remote drag starts at the exact spot
        _remoteClient.SendMouseAbs(nx, ny);
        VideoInputSurface.CapturePointer(e.Pointer);

        var props = point.Properties;
        if (props.IsLeftButtonPressed && !_leftButtonHeld)
        {
            _leftButtonHeld = true;
            _remoteClient.SendMouseButton(0, true);
        }
        if (props.IsRightButtonPressed && !_rightButtonHeld)
        {
            _rightButtonHeld = true;
            _remoteClient.SendMouseButton(1, true);
        }
        if (props.IsMiddleButtonPressed && !_middleButtonHeld)
        {
            _middleButtonHeld = true;
            _remoteClient.SendMouseButton(2, true);
        }
    }

    private void OnVideoPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        var point = e.GetCurrentPoint(VideoInputSurface);
        if (TryMapPointerToVideo(point.Position, isDragging: true, out double nx, out double ny))
        {
            _remoteClient.SendMouseAbs(nx, ny);
        }

        var kind = point.Properties.PointerUpdateKind;
        if (kind == PointerUpdateKind.LeftButtonReleased && _leftButtonHeld)
        {
            _leftButtonHeld = false;
            _remoteClient.SendMouseButton(0, false);
        }
        else if (kind == PointerUpdateKind.RightButtonReleased && _rightButtonHeld)
        {
            _rightButtonHeld = false;
            _remoteClient.SendMouseButton(1, false);
        }
        else if (kind == PointerUpdateKind.MiddleButtonReleased && _middleButtonHeld)
        {
            _middleButtonHeld = false;
            _remoteClient.SendMouseButton(2, false);
        }

        if (!_leftButtonHeld && !_rightButtonHeld && !_middleButtonHeld)
        {
            VideoInputSurface.ReleasePointerCapture(e.Pointer);
        }
    }

    private void OnVideoPointerCaptureLost(object sender, PointerRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        if (_leftButtonHeld) { _leftButtonHeld = false; _remoteClient.SendMouseButton(0, false); }
        if (_rightButtonHeld) { _rightButtonHeld = false; _remoteClient.SendMouseButton(1, false); }
        if (_middleButtonHeld) { _middleButtonHeld = false; _remoteClient.SendMouseButton(2, false); }
    }

    private void OnVideoPointerWheelChanged(object sender, PointerRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        var props = e.GetCurrentPoint(VideoInputSurface).Properties;
        int delta = props.MouseWheelDelta;
        if (props.IsHorizontalMouseWheel) _remoteClient.SendMouseWheel(delta, 0);
        else _remoteClient.SendMouseWheel(0, delta);
    }

    private byte BuildModifierFlags()
    {
        byte mods = 0;
        if (IsKeyDown(VirtualKey.Shift)) mods |= 0x01;
        if (IsKeyDown(VirtualKey.Control)) mods |= 0x02;
        if (IsKeyDown(VirtualKey.Menu)) mods |= 0x04;
        if (IsKeyDown(VirtualKey.LeftWindows) || IsKeyDown(VirtualKey.RightWindows)) mods |= 0x08;
        if (_session.Device.Platform == DevicePlatform.Macos) mods |= 0x10; // Ctrl <-> Cmd friendly mapping
        return mods;
    }

    private static bool IsKeyDown(VirtualKey key) =>
        (InputKeyboardSource.GetKeyStateForCurrentThread(key) & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;

    private void OnVideoKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        ushort sc = (ushort)((uint)e.KeyStatus.ScanCode | (e.KeyStatus.IsExtendedKey ? 0xE000u : 0u));
        _remoteClient.SendKey(sc, true, BuildModifierFlags());
    }

    private void OnVideoKeyUp(object sender, KeyRoutedEventArgs e)
    {
        if (!AllowRemoteInput || _remoteClient is null) return;
        ushort sc = (ushort)((uint)e.KeyStatus.ScanCode | (e.KeyStatus.IsExtendedKey ? 0xE000u : 0u));
        _remoteClient.SendKey(sc, false, BuildModifierFlags());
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
        if (IsLocalLoopback) StartLoopback();
        else StartRemoteClient();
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
        StopRemoteClient();

        if (!_disconnectNotified)
        {
            _disconnectNotified = true;
            _onDisconnected(_session.Id);
        }
    }
}
