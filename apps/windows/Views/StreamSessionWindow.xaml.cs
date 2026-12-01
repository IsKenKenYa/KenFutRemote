// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Live streaming window: runs real DXGI Desktop Duplication -> Intel Arc D3D11 Zero-Copy FLIP_DISCARD
// loopback (matching macOS StreamSessionView.swift + MetalStreamView.swift).

using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.NativeStream;
using KenFutRemote.WinUI.Rendering;
using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Graphics;
using Windows.UI;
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
    private readonly Action<string> _onDisconnected;

    private D3D11ZeroCopyLoopback? _loopback;
    private DirectFlipStreamWindow? _directFlipWindow;
    private bool _excludeSelfFromCapture = true;
    private bool _disconnectNotified;
    private bool _started;

    public StreamSessionWindow(
        ActiveStreamSession session,
        bool allowTearing,
        Action<string> onDisconnected)
    {
        _session = session;
        _allowTearing = allowTearing;
        _onDisconnected = onDisconnected;

        InitializeComponent();

        Title = $"远控画面 — {session.Device.DisplayName}";
        AppWindow.Resize(new SizeInt32(1280, 760));
        string icoPath = System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (System.IO.File.Exists(icoPath))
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
            DispatcherQueue.TryEnqueue(() =>
            {
                HudTelemetryText.Text =
                    $"{telemetry.RenderFps:F0} FPS (采集 {telemetry.CaptureFps:F0}) · {telemetry.CaptureWidth}×{telemetry.CaptureHeight} · Zero-Copy D3D11 · {telemetry.GpuName}";
            });
        };
        loopback.ErrorOccurred += err =>
        {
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
        }
        catch (Exception ex)
        {
            loopback.Dispose();
            ErrorDetailText.Text = ex.Message;
            ErrorOverlay.Visibility = Visibility.Visible;
            HudTelemetryText.Text = "采集启动失败";
        }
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

        // Pause SwapChainPanel loopback so the independent Win32 HWND owns clean DirectFlip presentation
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
            _excludeSelfFromCapture);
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
