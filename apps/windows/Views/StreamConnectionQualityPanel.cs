using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Rendering;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal sealed class StreamConnectionQualityPanel : StackPanel
{
    private readonly Border _card;
    private readonly TextBlock _status = UiFactory.Caption("等待中", UiFactory.OverlayWarning, wrap: false);
    private readonly TextBlock _route;
    private readonly TextBlock? _transport;
    private readonly Grid? _engineRow;
    private readonly TextBlock? _engine;
    private readonly TextBlock _codec;
    private readonly TextBlock _resolution;
    private readonly TextBlock _fps;
    private readonly TextBlock _rtt;
    private readonly TextBlock _bitrate;
    private readonly TextBlock? _targetBitrate;
    private readonly TextBlock? _bitrateCeiling;
    private readonly TextBlock? _fecRecoveryRate;
    private readonly TextBlock? _render;
    private readonly TextBlock? _drops;
    private KfrRdSessionStats? _remote;
    private LoopbackTelemetry? _preview;

    public StreamConnectionQualityPanel(bool localPreview)
    {
        Orientation = Orientation.Horizontal;
        HorizontalAlignment = HorizontalAlignment.Right;
        VerticalAlignment = VerticalAlignment.Center;

        var metrics = new StackPanel { Spacing = 8 };
        var header = new Grid { ColumnSpacing = 8 };
        header.ColumnDefinitions.Add(new ColumnDefinition());
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var title = UiFactory.Caption("连接质量", UiFactory.OverlayText, wrap: false);
        title.FontWeight = FontWeights.SemiBold;
        title.VerticalAlignment = VerticalAlignment.Center;
        header.Children.Add(title);
        var statusPill = new Border
        {
            Background = UiFactory.OverlayButton, CornerRadius = new CornerRadius(10),
            Padding = new Thickness(8, 2, 8, 2), Child = _status,
        };
        Grid.SetColumn(statusPill, 1);
        header.Children.Add(statusPill);
        metrics.Children.Add(header);

        _route = AddMetric(metrics, "路径");
        if (!localPreview)
        {
            _transport = AddMetric(metrics, "传输协议");
            _engine = AddMetric(metrics, "串流引擎", out var engineRow);
            _engineRow = engineRow;
            _engineRow.Visibility = Visibility.Collapsed;
        }
        _codec = AddMetric(metrics, localPreview ? "像素格式" : "编码");
        _resolution = AddMetric(metrics, "分辨率");
        metrics.Children.Add(new Border { Background = UiFactory.OverlayBorder, Height = 1 });
        _rtt = AddMetric(metrics, "往返延迟 RTT");
        _fps = AddMetric(metrics, "帧率");
        _bitrate = AddMetric(metrics, "实际码率");
        if (localPreview)
        {
            _drops = AddMetric(metrics, "丢帧");
            _render = AddMetric(metrics, "显示耗时");
            SetRoute("本机预览");
        }
        else
        {
            _targetBitrate = AddMetric(metrics, "目标码率");
            _bitrateCeiling = AddMetric(metrics, "码率上限");
            _fecRecoveryRate = AddMetric(metrics, "FEC 恢复率");
        }

        _card = new Border
        {
            Width = localPreview ? 240 : 260, Padding = new Thickness(14, 12, 14, 12),
            Margin = new Thickness(0, 0, 12, 0), CornerRadius = UiFactory.CardRadius,
            Background = UiFactory.OverlayBg, BorderBrush = UiFactory.OverlayBorder,
            BorderThickness = new Thickness(1), Child = metrics, Visibility = Visibility.Collapsed,
        };
        Children.Add(_card);
    }

    public void Toggle()
    {
        bool expanded = _card.Visibility == Visibility.Collapsed;
        if (expanded) RenderMetrics();
        _card.Visibility = expanded ? Visibility.Visible : Visibility.Collapsed;
    }

    public void SetRoute(string route) => _route.Text = string.IsNullOrWhiteSpace(route) ? "—" : route;

    public void SetTransportTier(string? tier)
    {
        if (_transport is not null)
            _transport.Text = string.IsNullOrWhiteSpace(tier) ? "—" : StreamFloatingCapsuleBar.TransportLabel(tier);
    }

    public void UpdateRemote(KfrRdSessionStats stats)
    {
        _remote = stats;
        SetConnected("已连接");
    }

    public void UpdatePreview(LoopbackTelemetry sample)
    {
        _preview = sample;
        SetConnected("本机预览");
    }

    public void Reset(string status)
    {
        _remote = null;
        _preview = null;
        _status.Text = status;
        _status.Foreground = UiFactory.OverlayWarning;
        if (_card.Visibility == Visibility.Visible) RenderMetrics();
    }

    private void SetConnected(string status)
    {
        if (_status.Text != status)
        {
            _status.Text = status;
            _status.Foreground = UiFactory.OverlayLive;
        }
        if (_card.Visibility == Visibility.Visible) RenderMetrics();
    }

    private void RenderMetrics()
    {
        var remote = _remote;
        var local = _preview;
        if (_engineRow is not null && _engine is not null)
        {
            _engineRow.Visibility = remote?.Engine is null ? Visibility.Collapsed : Visibility.Visible;
            _engine.Text = remote?.Engine switch
            {
                KfrRdPreferredEngine.ApolloMoonlight => "Apollo · Moonlight",
                KfrRdPreferredEngine.RustDesk => "RustDesk",
                { } name => name,
                _ => "",
            };
        }
        string? codec = remote?.Codec ?? local?.PixelFormat;
        _codec.Text = string.IsNullOrWhiteSpace(codec) ? "—" : codec;
        _resolution.Text = remote is { Width: > 0, Height: > 0 }
            ? $"{remote.Width} × {remote.Height}"
            : local is { CaptureWidth: > 0, CaptureHeight: > 0 } capture ? $"{capture.CaptureWidth} × {capture.CaptureHeight}" : "—";
        _fps.Text = FormatMetric(remote?.Fps ?? local?.RenderFps, "FPS");
        _rtt.Text = FormatMetric(remote?.RttMs, "ms");
        _bitrate.Text = remote is null ? "—" : FormatBitrate(remote);
        if (_targetBitrate is not null)
            _targetBitrate.Text = remote?.TargetBitrateMbps switch
            {
                0 => "Auto",
                { } mbps => FormatMetric(mbps, "Mbps"),
                _ => "—",
            };
        if (_bitrateCeiling is not null)
            _bitrateCeiling.Text = FormatCeiling(remote?.EffectiveCeilingMbps, remote?.CeilingReason);
        if (_fecRecoveryRate is not null)
            _fecRecoveryRate.Text = remote?.FecRecoveryRate is { } rate ? $"{rate * 100:F1}%" : "—";
        if (_render is not null) _render.Text = FormatMetric(local?.RenderMs, "ms");
        if (_drops is not null) _drops.Text = local?.DroppedFrames.ToString() ?? "—";
    }

    private static string FormatMetric(double? value, string unit) =>
        value is > 0 ? $"{value.Value:F1} {unit}" : "—";

    internal static string FormatBitrate(KfrRdSessionStats stats) =>
        $"{stats.ActualBitrateMbps ?? stats.BitrateKbps / 1000.0:F2} Mbps";

    private static string FormatCeiling(uint? mbps, string? reason)
    {
        if (mbps is null) return "—";
        string? label = reason switch
        {
            "usb_wired" => "USB 直连",
            "lan_direct" => "局域网直连",
            "public_relay_cap" => "公网中继",
            "direct_cap" => "直连限速",
            _ => null,
        };
        return label is null ? $"{mbps} Mbps" : $"{mbps} Mbps · {label}";
    }

    private static TextBlock AddMetric(StackPanel metrics, string label) => AddMetric(metrics, label, out _);

    private static TextBlock AddMetric(StackPanel metrics, string label, out Grid row)
    {
        row = new Grid { ColumnSpacing = 12 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition());
        row.Children.Add(UiFactory.Caption(label, UiFactory.OverlayText, wrap: false));
        var value = UiFactory.Caption("—", UiFactory.OverlayText, wrap: false);
        value.FontSize = 11;
        value.FontFamily = UiFactory.MonoFont;
        value.TextAlignment = TextAlignment.Right;
        value.TextTrimming = TextTrimming.CharacterEllipsis;
        Grid.SetColumn(value, 1);
        row.Children.Add(value);
        metrics.Children.Add(row);
        return value;
    }
}
