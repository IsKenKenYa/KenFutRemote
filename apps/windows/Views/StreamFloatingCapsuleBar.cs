// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// UU-style two-state floating glass capsule HUD for `StreamSessionWindow`.
// Every button enforces `IsTabStop = false` and immediately returns focus to the video surface.

using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace KenFutRemote.WinUI.Views;

internal enum StreamKeyChord
{
    Sas,
    WinOrCmd,
    AltTab,
    LockScreen,
}

internal sealed class StreamFloatingCapsuleBar
{
    private static readonly SolidColorBrush PillBg = new(Color.FromArgb(0xC2, 0x12, 0x14, 0x19));
    private static readonly SolidColorBrush DockBg = new(Color.FromArgb(0xDC, 0x12, 0x14, 0x19));
    private static readonly SolidColorBrush CapsuleBorder = new(Color.FromArgb(0x36, 0xFF, 0xFF, 0xFF));
    private static readonly SolidColorBrush BtnBg = new(Color.FromArgb(0x26, 0xFF, 0xFF, 0xFF));
    private static readonly SolidColorBrush ActiveBlueBg = new(Color.FromArgb(0xFF, 0x25, 0x63, 0xEB));
    private static readonly SolidColorBrush ActiveAmberBg = new(Color.FromArgb(0xFF, 0xD9, 0x77, 0x06));
    private static readonly SolidColorBrush DangerRedBg = new(Color.FromArgb(0xFF, 0xDC, 0x26, 0x26));
    private static readonly SolidColorBrush WhiteBrush = new(Color.FromArgb(0xFF, 0xF4, 0xF4, 0xF5));
    private static readonly SolidColorBrush MutedBrush = new(Color.FromArgb(0xCC, 0xD4, 0xD4, 0xD8));
    private static readonly SolidColorBrush GreenDot = new(Color.FromArgb(0xFF, 0x4A, 0xDE, 0x80));
    private static readonly SolidColorBrush OrangeDot = new(Color.FromArgb(0xFF, 0xFB, 0x92, 0x3C));
    private static readonly SolidColorBrush DividerBrush = new(Color.FromArgb(0x33, 0xFF, 0xFF, 0xFF));

    private readonly Grid _root = new();
    private readonly Border _collapsedPill;
    private readonly Border _expandedDock;
    private readonly Ellipse _collapsedDot;
    private readonly Ellipse _expandedDot;
    private readonly TextBlock _collapsedText;
    private readonly TextBlock _routeBadge;
    private readonly TextBlock _expandedTelemetry;
    private readonly StackPanel _displaysPanel = new() { Orientation = Orientation.Horizontal, Spacing = 4 };
    private readonly Button? _fpsPresetBtn;
    private readonly Button? _privacyBtn;
    private readonly Button? _virtualDisplayBtn;
    private readonly Button? _muteBtn;
    private readonly Button? _excludeSelfBtn;
    private readonly Button? _osdLocalBtn;
    private readonly DispatcherTimer _autoCollapseTimer;
    private readonly Action _onReturnFocus;
    private readonly Action<uint> _onSelectDisplay;

    private bool _isExpanded;
    private bool _isPointerInside;
    private int _targetFps;
    private uint _bitrateKbps;
    private uint _activeDisplayIndex;
    private string _codecName;
    private IReadOnlyList<(uint Index, string Label)> _displays = [];

    public UIElement RootElement => _root;

    public StreamFloatingCapsuleBar(
        string deviceName,
        string initialRouteLabel,
        string codecName,
        int initialTargetFps,
        uint initialBitrateKbps,
        bool isLocalPreview,
        Action<uint> onSelectDisplay,
        Action<int, uint> onSelectPreset,
        Action onTogglePrivacy,
        Action onToggleVirtualDisplay,
        Action onToggleMute,
        Action<StreamKeyChord> onSendKeyChord,
        Action onRefreshKeyframe,
        Action onOpenFileTransfer,
        Action onOpenTerminal,
        Action onOpenPortForward,
        Action onToggleOsd,
        Action onToggleExcludeSelf,
        Action onOpenDirectFlip,
        Action onToggleFullscreen,
        Action onDisconnect,
        Action onReturnFocus)
    {
        _codecName = codecName;
        _targetFps = initialTargetFps;
        _bitrateKbps = initialBitrateKbps;
        _onReturnFocus = onReturnFocus;
        _onSelectDisplay = onSelectDisplay;

        _autoCollapseTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(2500) };
        _autoCollapseTimer.Tick += (_, _) =>
        {
            _autoCollapseTimer.Stop();
            if (!_isPointerInside) SetExpanded(false);
        };

        // Collapsed Pill (default state)
        _collapsedDot = new Ellipse { Width = 7, Height = 7, Fill = OrangeDot, VerticalAlignment = VerticalAlignment.Center };
        _collapsedText = new TextBlock
        {
            Text = $"{codecName} · 连接中…",
            FontSize = 11.5,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            Foreground = WhiteBrush,
            VerticalAlignment = VerticalAlignment.Center,
            MaxWidth = 360,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        var chevron = new TextBlock
        {
            Text = "▾",
            FontSize = 11,
            Foreground = MutedBrush,
            VerticalAlignment = VerticalAlignment.Center,
        };
        var pillStack = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 7 };
        pillStack.Children.Add(_collapsedDot);
        pillStack.Children.Add(_collapsedText);
        pillStack.Children.Add(chevron);

        var pillBtn = new Button
        {
            Content = pillStack,
            IsTabStop = false,
            Background = new SolidColorBrush(Color.FromArgb(0, 0, 0, 0)),
            BorderThickness = new Thickness(0),
            Padding = new Thickness(12, 5, 12, 5),
            CornerRadius = new CornerRadius(16),
        };
        pillBtn.Click += (_, _) =>
        {
            SetExpanded(true);
            _onReturnFocus();
        };

        _collapsedPill = new Border
        {
            Background = PillBg,
            BorderBrush = CapsuleBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(16),
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = pillBtn,
        };

        // Expanded Dock
        var dockStack = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 7, VerticalAlignment = VerticalAlignment.Center };
        _expandedDot = new Ellipse { Width = 7, Height = 7, Fill = OrangeDot, VerticalAlignment = VerticalAlignment.Center };
        _routeBadge = new TextBlock
        {
            Text = initialRouteLabel,
            FontSize = 10.5,
            FontWeight = FontWeights.Medium,
            Foreground = WhiteBrush,
        };
        _expandedTelemetry = new TextBlock
        {
            Text = $"{initialTargetFps} FPS",
            FontSize = 11,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            Foreground = GreenDot,
            VerticalAlignment = VerticalAlignment.Center,
            MaxWidth = 200,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };

        var headerInner = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, VerticalAlignment = VerticalAlignment.Center };
        headerInner.Children.Add(_expandedDot);
        headerInner.Children.Add(new TextBlock
        {
            Text = deviceName,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            Foreground = WhiteBrush,
            VerticalAlignment = VerticalAlignment.Center,
            MaxWidth = 140,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });
        headerInner.Children.Add(new Border
        {
            Background = BtnBg,
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(6, 2, 6, 2),
            VerticalAlignment = VerticalAlignment.Center,
            Child = _routeBadge,
        });
        headerInner.Children.Add(_expandedTelemetry);

        var collapseBtn = new Button
        {
            Content = headerInner,
            IsTabStop = false,
            Background = new SolidColorBrush(Color.FromArgb(0, 0, 0, 0)),
            BorderThickness = new Thickness(0),
            Padding = new Thickness(4, 2, 4, 2),
        };
        collapseBtn.Click += (_, _) =>
        {
            SetExpanded(false);
            _onReturnFocus();
        };
        dockStack.Children.Add(collapseBtn);
        dockStack.Children.Add(MakeDivider());

        if (!isLocalPreview)
        {
            RebuildDisplayButtons();
            dockStack.Children.Add(_displaysPanel);

            _virtualDisplayBtn = MakePillButton("+虚拟屏", () => { onToggleVirtualDisplay(); _onReturnFocus(); });
            dockStack.Children.Add(_virtualDisplayBtn);
            dockStack.Children.Add(MakeDivider());

            _fpsPresetBtn = MakeFlyoutButton($"{initialTargetFps} FPS", BuildQualityFlyout(onSelectPreset));
            dockStack.Children.Add(_fpsPresetBtn);

            _privacyBtn = MakePillButton("隐私屏", () => { onTogglePrivacy(); _onReturnFocus(); });
            dockStack.Children.Add(_privacyBtn);

            _muteBtn = MakePillButton("声音", () => { onToggleMute(); _onReturnFocus(); });
            dockStack.Children.Add(_muteBtn);

            var chordFlyout = new MenuFlyout();
            AddFlyoutItem(chordFlyout, "发送 Ctrl+Alt+Del (SAS)", () => onSendKeyChord(StreamKeyChord.Sas));
            AddFlyoutItem(chordFlyout, "发送 Win / Command", () => onSendKeyChord(StreamKeyChord.WinOrCmd));
            AddFlyoutItem(chordFlyout, "发送 Alt+Tab", () => onSendKeyChord(StreamKeyChord.AltTab));
            AddFlyoutItem(chordFlyout, "远端锁屏", () => onSendKeyChord(StreamKeyChord.LockScreen));
            dockStack.Children.Add(MakeFlyoutButton("快捷键", chordFlyout));

            dockStack.Children.Add(MakeDivider());
            dockStack.Children.Add(MakePillButton("文件", () => { onOpenFileTransfer(); _onReturnFocus(); }));
            dockStack.Children.Add(MakePillButton("终端", () => { onOpenTerminal(); _onReturnFocus(); }));
            dockStack.Children.Add(MakePillButton("端口", () => { onOpenPortForward(); _onReturnFocus(); }));

            var moreFlyout = new MenuFlyout();
            AddFlyoutItem(moreFlyout, "性能归因 OSD", onToggleOsd);
            AddFlyoutItem(moreFlyout, "刷新画面 (PLI 关键帧)", onRefreshKeyframe);
            dockStack.Children.Add(MakeFlyoutButton("···", moreFlyout));
        }
        else
        {
            _osdLocalBtn = MakePillButton("性能 OSD", () => { onToggleOsd(); _onReturnFocus(); });
            dockStack.Children.Add(_osdLocalBtn);
            _excludeSelfBtn = MakePillButton("防套娃: 开", () => { onToggleExcludeSelf(); _onReturnFocus(); });
            dockStack.Children.Add(_excludeSelfBtn);
            dockStack.Children.Add(MakePillButton("独立 DirectFlip 窗", () => { onOpenDirectFlip(); _onReturnFocus(); }, ActiveBlueBg));
        }

        dockStack.Children.Add(MakeDivider());
        dockStack.Children.Add(MakePillButton("全屏", () => { onToggleFullscreen(); _onReturnFocus(); }));
        dockStack.Children.Add(MakePillButton("断开", () => onDisconnect(), DangerRedBg, FontWeights.SemiBold));

        _expandedDock = new Border
        {
            Background = DockBg,
            BorderBrush = CapsuleBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(16),
            Padding = new Thickness(10, 6, 10, 6),
            HorizontalAlignment = HorizontalAlignment.Center,
            Visibility = Visibility.Collapsed,
            Child = dockStack,
        };

        _root.Children.Add(_collapsedPill);
        _root.Children.Add(_expandedDock);

        _root.PointerEntered += (_, _) =>
        {
            _isPointerInside = true;
            _autoCollapseTimer.Stop();
            if (!_isExpanded) SetExpanded(true);
        };
        _root.PointerExited += (_, _) =>
        {
            _isPointerInside = false;
            if (_isExpanded)
            {
                _autoCollapseTimer.Stop();
                _autoCollapseTimer.Start();
            }
        };
    }

    public void SetRouteLabel(string routeLabel) => _routeBadge.Text = routeLabel;

    public void SetStatusText(string text, bool isHealthy = false)
    {
        var dot = isHealthy ? GreenDot : OrangeDot;
        _collapsedDot.Fill = dot;
        _expandedDot.Fill = dot;
        _collapsedText.Text = text;
        _expandedTelemetry.Text = text;
    }

    public void UpdateTelemetry(double renderFps, double latencyMs, string? extraDetail = null)
    {
        bool healthy = renderFps >= 25;
        var dot = healthy ? GreenDot : OrangeDot;
        _collapsedDot.Fill = dot;
        _expandedDot.Fill = dot;
        string latencyPart = latencyMs > 0 ? $"{latencyMs:F1}ms" : _routeBadge.Text;
        _collapsedText.Text = $"{renderFps:F0} FPS · {latencyPart} · {_codecName}";
        _expandedTelemetry.Text = string.IsNullOrWhiteSpace(extraDetail)
            ? $"{renderFps:F0} FPS · {latencyPart}"
            : extraDetail;
    }

    public void SetRemoteDisplays(IReadOnlyList<(uint Index, string Label)> displays, uint activeIndex)
    {
        _displays = displays;
        _activeDisplayIndex = activeIndex;
        RebuildDisplayButtons();
    }

    public void SetPrivacyActive(bool enabled)
    {
        if (_privacyBtn is null) return;
        _privacyBtn.Content = enabled ? "隐私屏✓" : "隐私屏";
        _privacyBtn.Background = enabled ? ActiveAmberBg : BtnBg;
    }

    public void SetVirtualDisplayActive(bool enabled)
    {
        if (_virtualDisplayBtn is null) return;
        _virtualDisplayBtn.Content = enabled ? "虚拟屏✓" : "+虚拟屏";
        _virtualDisplayBtn.Background = enabled ? ActiveBlueBg : BtnBg;
    }

    public void SetMuted(bool muted)
    {
        if (_muteBtn is null) return;
        _muteBtn.Content = muted ? "已静音" : "声音";
        _muteBtn.Background = muted ? ActiveAmberBg : BtnBg;
    }

    public void SetTargetPreset(int fps, uint bitrateKbps)
    {
        _targetFps = fps;
        _bitrateKbps = bitrateKbps;
        if (_fpsPresetBtn is not null) _fpsPresetBtn.Content = $"{fps} FPS";
    }

    public void SetOsdVisible(bool visible)
    {
        if (_osdLocalBtn is not null) _osdLocalBtn.Content = visible ? "隐藏 OSD" : "性能 OSD";
    }

    public void SetExcludeSelf(bool enabled)
    {
        if (_excludeSelfBtn is not null) _excludeSelfBtn.Content = enabled ? "防套娃: 开" : "防套娃: 关";
    }

    private void SetExpanded(bool expanded)
    {
        _isExpanded = expanded;
        _collapsedPill.Visibility = expanded ? Visibility.Collapsed : Visibility.Visible;
        _expandedDock.Visibility = expanded ? Visibility.Visible : Visibility.Collapsed;
    }

    private void RebuildDisplayButtons()
    {
        _displaysPanel.Children.Clear();
        if (_displays.Count == 0)
        {
            _displaysPanel.Children.Add(MakePillButton("屏1", () => { _onSelectDisplay(0); _onReturnFocus(); }, ActiveBlueBg));
            return;
        }
        int limit = Math.Min(4, _displays.Count);
        for (int i = 0; i < limit; i++)
        {
            var disp = _displays[i];
            bool active = disp.Index == _activeDisplayIndex;
            _displaysPanel.Children.Add(MakePillButton(
                $"屏{i + 1}",
                () =>
                {
                    _activeDisplayIndex = disp.Index;
                    RebuildDisplayButtons();
                    _onSelectDisplay(disp.Index);
                    _onReturnFocus();
                },
                active ? ActiveBlueBg : BtnBg));
        }
    }

    private MenuFlyout BuildQualityFlyout(Action<int, uint> onSelectPreset)
    {
        var flyout = new MenuFlyout();
        AddFlyoutItem(flyout, "60 FPS (省流 14M)", () => { SetTargetPreset(60, 14_000); onSelectPreset(60, 14_000); });
        AddFlyoutItem(flyout, "120 FPS (原画 30M)", () => { SetTargetPreset(120, 30_000); onSelectPreset(120, 30_000); });
        AddFlyoutItem(flyout, "144 FPS (高刷 45M)", () => { SetTargetPreset(144, 45_000); onSelectPreset(144, 45_000); });
        AddFlyoutItem(flyout, "165+ FPS (极速原画 60M)", () => { SetTargetPreset(165, 60_000); onSelectPreset(165, 60_000); });
        flyout.Items.Add(new MenuFlyoutSeparator());
        AddFlyoutItem(flyout, "画质：极致 60M", () => { SetTargetPreset(_targetFps, 60_000); onSelectPreset(_targetFps, 60_000); });
        AddFlyoutItem(flyout, "画质：原画 30M", () => { SetTargetPreset(_targetFps, 30_000); onSelectPreset(_targetFps, 30_000); });
        AddFlyoutItem(flyout, "画质：超清 14M", () => { SetTargetPreset(_targetFps, 14_000); onSelectPreset(_targetFps, 14_000); });
        AddFlyoutItem(flyout, "画质：高清 8M", () => { SetTargetPreset(_targetFps, 8_000); onSelectPreset(_targetFps, 8_000); });
        return flyout;
    }

    private void AddFlyoutItem(MenuFlyout flyout, string text, Action action)
    {
        var item = new MenuFlyoutItem { Text = text };
        item.Click += (_, _) =>
        {
            action();
            _onReturnFocus();
        };
        flyout.Items.Add(item);
    }

    private static Button MakePillButton(
        string text,
        Action onClick,
        SolidColorBrush? background = null,
        Windows.UI.Text.FontWeight? weight = null)
    {
        var btn = new Button
        {
            Content = text,
            IsTabStop = false,
            FontSize = 11.5,
            FontWeight = weight ?? FontWeights.Medium,
            Background = background ?? BtnBg,
            Foreground = WhiteBrush,
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(7),
            Padding = new Thickness(9, 4, 9, 4),
            VerticalAlignment = VerticalAlignment.Center,
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private static Button MakeFlyoutButton(string text, MenuFlyout flyout)
    {
        return new Button
        {
            Content = text,
            Flyout = flyout,
            IsTabStop = false,
            FontSize = 11.5,
            FontWeight = FontWeights.Medium,
            Background = BtnBg,
            Foreground = WhiteBrush,
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(7),
            Padding = new Thickness(9, 4, 9, 4),
            VerticalAlignment = VerticalAlignment.Center,
        };
    }

    private static Border MakeDivider() => new()
    {
        Width = 1,
        Height = 14,
        Background = DividerBrush,
        VerticalAlignment = VerticalAlignment.Center,
    };
}
