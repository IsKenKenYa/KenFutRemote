// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// UU-style two-state floating glass capsule HUD for `StreamSessionWindow`.
// Every button enforces `IsTabStop = false` and immediately returns focus to the video surface.

using KenFutRemote.WinUI.Models;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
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
    private static readonly SolidColorBrush CapsuleBorder = new(Color.FromArgb(0x1F, 0xFF, 0xFF, 0xFF));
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
    private string? _collapsedMetrics;
    private readonly TextBlock _expandedTelemetry;
    private readonly TextBlock _notice;
    private readonly StackPanel _displaysPanel = new() { Orientation = Orientation.Horizontal, Spacing = 4 };
    private readonly Button? _fpsPresetBtn;
    private readonly Button? _privacyBtn;
    private readonly Button? _virtualDisplayBtn;
    private readonly Button? _muteBtn;
    private readonly Button? _excludeSelfBtn;
    private readonly Button? _osdLocalBtn;
    private readonly Button? _modeButton;
    private readonly Button? _chordButton;
    private readonly Button? _mappingButton;
    private readonly DispatcherTimer _autoCollapseTimer;
    private readonly Storyboard _pulse = new();
    private readonly Action _onReturnFocus;
    private readonly Action<bool> _onMenuOpenChanged;
    private readonly Action<uint> _onSelectDisplay;

    private bool _isExpanded;
    private bool _isPointerInside;
    private bool _menuOpen;
    private readonly bool _localPreview;
    private readonly bool _usesRustDesk;
    private int _targetFps;
    private uint _activeDisplayIndex;
    private IReadOnlyList<(uint Index, string Label)> _displays = [];

    public UIElement RootElement => _root;

    public StreamFloatingCapsuleBar(
        string deviceName,
        string initialRouteLabel,
        string codecName,
        int initialTargetFps,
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
        Action onReturnFocus,
        bool mayControl,
        bool isViewOnly,
        Action onToggleViewOnly,
        Func<KeyboardMapping> readMapping,
        Action<KeyboardMapping> onMappingChanged,
        Action<bool> onMenuOpenChanged,
        bool usesRustDesk = false)
    {
        _targetFps = initialTargetFps;
        _onReturnFocus = onReturnFocus;
        _onMenuOpenChanged = onMenuOpenChanged;
        _onSelectDisplay = onSelectDisplay;
        _localPreview = isLocalPreview;
        _usesRustDesk = usesRustDesk;

        _autoCollapseTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(2.2) };
        _autoCollapseTimer.Tick += (_, _) =>
        {
            _autoCollapseTimer.Stop();
            if (!_isPointerInside && !_menuOpen)
            {
                SetExpanded(false);
                if (_collapsedPill is not null) _collapsedPill.Opacity = 0.68;
            }
        };

        // Collapsed Pill (default state)
        _collapsedDot = new Ellipse { Width = 7, Height = 7, Fill = OrangeDot, VerticalAlignment = VerticalAlignment.Center };
        var breathe = new DoubleAnimation
        {
            From = 1, To = 0.45, Duration = new Duration(TimeSpan.FromSeconds(1.1)),
            AutoReverse = true, RepeatBehavior = RepeatBehavior.Forever,
        };
        Storyboard.SetTarget(breathe, _collapsedDot);
        Storyboard.SetTargetProperty(breathe, nameof(UIElement.Opacity));
        _pulse.Children.Add(breathe);
        _root.Loaded += (_, _) => _pulse.Begin();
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
        UiFactory.Tabular(_collapsedText);
        var chevron = new FontIcon
        {
            Glyph = "\uE70D",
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
            AllowFocusOnInteraction = false,
            Background = new SolidColorBrush(Color.FromArgb(0, 0, 0, 0)),
            BorderThickness = new Thickness(0),
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(15),
            Height = 28,
        };
        pillBtn.Click += (_, _) =>
        {
            SetExpanded(true);
            _onReturnFocus();
        };

        _collapsedPill = new Border
        {
            Background = UiFactory.VideoGlass(),
            BorderBrush = CapsuleBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(15),
            Height = 30,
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
        UiFactory.Tabular(_expandedTelemetry);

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
            AllowFocusOnInteraction = false,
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

            if (!usesRustDesk)
            {
                _virtualDisplayBtn = MakePillButton("+ 虚拟屏", onToggleVirtualDisplay);
                dockStack.Children.Add(_virtualDisplayBtn);
            }
            dockStack.Children.Add(MakeDivider());

            string targetLabel = TargetLabel(initialTargetFps);
            _fpsPresetBtn = MakeFlyoutButton(targetLabel, BuildQualityFlyout(onSelectPreset));
            UiFactory.SetMetricLabel(_fpsPresetBtn, targetLabel);
            dockStack.Children.Add(_fpsPresetBtn);

            _modeButton = MakePillButton("观看模式", onToggleViewOnly);
            _modeButton.IsEnabled = mayControl;
            dockStack.Children.Add(_modeButton);

            var keyboardMenu = SettingsView.BuildKeyboardMenu(readMapping, onMappingChanged, isTabStop: false);
            _mappingButton = MakeFlyoutButton("键盘映射", keyboardMenu);
            dockStack.Children.Add(_mappingButton);

            _privacyBtn = MakePillButton("隐私屏", () => { onTogglePrivacy(); _onReturnFocus(); });
            dockStack.Children.Add(_privacyBtn);

            _muteBtn = MakePillButton("静音", onToggleMute);
            dockStack.Children.Add(_muteBtn);

            var chordFlyout = new MenuFlyout();
            AddFlyoutItem(chordFlyout, "发送 Ctrl+Alt+Del (SAS)", () => onSendKeyChord(StreamKeyChord.Sas));
            AddFlyoutItem(chordFlyout, "发送 Win / Command", () => onSendKeyChord(StreamKeyChord.WinOrCmd));
            AddFlyoutItem(chordFlyout, "发送 Alt+Tab", () => onSendKeyChord(StreamKeyChord.AltTab));
            AddFlyoutItem(chordFlyout, "远端锁屏", () => onSendKeyChord(StreamKeyChord.LockScreen));
            _chordButton = MakeFlyoutButton("快捷键", chordFlyout);
            dockStack.Children.Add(_chordButton);
            SetViewOnly(isViewOnly);

            dockStack.Children.Add(MakeDivider());
            if (!usesRustDesk)
            {
                dockStack.Children.Add(MakePillButton("文件", () => { onOpenFileTransfer(); _onReturnFocus(); }));
                dockStack.Children.Add(MakePillButton("终端", () => { onOpenTerminal(); _onReturnFocus(); }));
                dockStack.Children.Add(MakePillButton("端口", () => { onOpenPortForward(); _onReturnFocus(); }));
            }

            var moreFlyout = new MenuFlyout();
            AddFlyoutItem(moreFlyout, "性能归因 OSD", onToggleOsd);
            if (!usesRustDesk) AddFlyoutItem(moreFlyout, "刷新画面 (PLI 关键帧)", onRefreshKeyframe);
            dockStack.Children.Add(MakeFlyoutButton("···", moreFlyout));
        }
        else
        {
            _osdLocalBtn = MakePillButton("性能 OSD", () => { onToggleOsd(); _onReturnFocus(); });
            dockStack.Children.Add(_osdLocalBtn);
            _excludeSelfBtn = MakePillButton("防套娃: 开", () => { onToggleExcludeSelf(); _onReturnFocus(); });
            dockStack.Children.Add(_excludeSelfBtn);
        }

        dockStack.Children.Add(MakePillButton(isLocalPreview ? "独立显示窗口" : "独立观看窗口",
            () => { onOpenDirectFlip(); _onReturnFocus(); }, ActiveBlueBg));
        dockStack.Children.Add(MakeDivider());
        dockStack.Children.Add(MakePillButton("全屏", () => { onToggleFullscreen(); _onReturnFocus(); }));
        dockStack.Children.Add(MakePillButton("断开", onDisconnect, DangerRedBg, FontWeights.SemiBold));

        _notice = new TextBlock
        {
            Foreground = WhiteBrush, FontSize = 12, TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(6, 2, 6, 1), Visibility = Visibility.Collapsed,
        };
        var dock = new StackPanel { Spacing = 4 };
        dock.Children.Add(new ScrollViewer
        {
            Content = dockStack,
            HorizontalScrollMode = ScrollMode.Enabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
            VerticalScrollMode = ScrollMode.Disabled,
            VerticalScrollBarVisibility = ScrollBarVisibility.Disabled,
            IsTabStop = false,
        });
        dock.Children.Add(_notice);
        _expandedDock = new Border
        {
            Background = UiFactory.VideoGlass(),
            BorderBrush = CapsuleBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(16),
            Padding = new Thickness(10, 6, 10, 6),
            HorizontalAlignment = HorizontalAlignment.Center,
            Visibility = Visibility.Collapsed,
            Child = dock,
        };

        _root.Children.Add(_collapsedPill);
        _root.Children.Add(_expandedDock);

        _root.PointerEntered += (_, _) =>
        {
            _isPointerInside = true;
            _collapsedPill.Opacity = 1;
            _autoCollapseTimer.Stop();
            if (!_isExpanded) SetExpanded(true);
        };
        _root.PointerExited += (_, _) =>
        {
            _isPointerInside = false;
            if (!_menuOpen)
            {
                _autoCollapseTimer.Stop();
                _autoCollapseTimer.Start();
            }
        };
    }

    public void Stop()
    {
        _autoCollapseTimer.Stop();
        _pulse.Stop();
    }

    public void SetViewOnly(bool value)
    {
        if (_modeButton is null || _chordButton is null) return;
        _modeButton.Content = value ? "观看中 · 切换控制" : "控制中 · 切换观看";
        if (!_modeButton.IsEnabled) _modeButton.Content = "仅可观看";
        _modeButton.Background = value ? ActiveAmberBg : BtnBg;
        _chordButton.IsEnabled = !value;
    }

    public void SetShortcutCaptureUnavailable()
    {
        if (_mappingButton is not null)
            ToolTipService.SetToolTip(_mappingButton, "系统快捷键透传不可用。重新打开串流窗口可重试。");
    }

    public void SetControlAvailable(bool enabled)
    {
        if (_modeButton is not null) _modeButton.IsEnabled = enabled;
    }

    public void SetNotice(string? message)
    {
        _notice.Text = message ?? "";
        _notice.Visibility = string.IsNullOrEmpty(message) ? Visibility.Collapsed : Visibility.Visible;
    }

    public void SetRouteLabel(string routeLabel)
    {
        if (_routeBadge.Text == routeLabel) return;
        _routeBadge.Text = routeLabel;
        UpdateCollapsedTelemetry();
    }

    public void SetLiveRouteTag(string tag) => SetRouteLabel(tag switch
    {
        "DERP-Relay-PQ" or "DERP-Relay" or "QUIC-Relay-PQ" or "QUIC-Relay" or "Relay" => "Relay 中继",
        "WG-P2P-IPv6-PQ" or "WG-P2P-IPv6" or "IPv6" => "P2P 直连 (IPv6)",
        "WG-P2P-Cone-PQ" or "WG-P2P-Cone" or "WG-P2P-NAT4-PQ" or "WG-P2P-NAT4" or "WG" => "P2P 直连 (WG)",
        "P2P" or "Direct" or "LAN" => "P2P 直连",
        _ => tag,
    });

    public void SetStatusText(string text, bool isHealthy = false)
    {
        _collapsedMetrics = null;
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
        string latencyPart = latencyMs > 0 ? $"{latencyMs:F1} ms" : "— ms";
        _collapsedMetrics = $"{renderFps:F0} FPS · {latencyPart}";
        UpdateCollapsedTelemetry();
        _expandedTelemetry.Text = string.IsNullOrWhiteSpace(extraDetail)
            ? $"{renderFps:F0} FPS · {latencyPart}"
            : extraDetail;
    }

    private void UpdateCollapsedTelemetry()
    {
        if (_collapsedMetrics is { } metrics)
            _collapsedText.Text = $"{metrics} · {(_localPreview ? "本机" : _routeBadge.Text)}";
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
        _virtualDisplayBtn.Content = enabled ? "关闭虚拟屏" : "+ 虚拟屏";
        _virtualDisplayBtn.Background = enabled ? ActiveBlueBg : BtnBg;
    }

    public void SetMuted(bool muted)
    {
        if (_muteBtn is null) return;
        _muteBtn.Content = muted ? "取消静音" : "静音";
        _muteBtn.Background = muted ? ActiveAmberBg : BtnBg;
    }

    public void SetTargetPreset(int fps)
    {
        _targetFps = fps;
        if (_fpsPresetBtn is not null && _fpsPresetBtn.Content is TextBlock label) label.Text = TargetLabel(fps);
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
            return;
        }
        int limit = _displays.Count;
        for (int i = 0; i < limit; i++)
        {
            var disp = _displays[i];
            bool active = disp.Index == _activeDisplayIndex;
            _displaysPanel.Children.Add(MakePillButton(
                $"屏 {i + 1}",
                () =>
                {
                    _onSelectDisplay(disp.Index);
                    _onReturnFocus();
                },
                active ? ActiveBlueBg : BtnBg));
        }
    }

    private MenuFlyout BuildQualityFlyout(Action<int, uint> onSelectPreset)
    {
        var flyout = new MenuFlyout();
        if (_usesRustDesk)
        {
            foreach (int fps in new[] { 60, 120, 144, 165 })
                AddFlyoutItem(flyout, TargetLabel(fps), () => onSelectPreset(fps, 0));
            return flyout;
        }
        AddFlyoutItem(flyout, "60 Hz · 14 Mbps", () => onSelectPreset(60, 14_000));
        AddFlyoutItem(flyout, "120 Hz · 30 Mbps", () => onSelectPreset(120, 30_000));
        AddFlyoutItem(flyout, "144 Hz · 45 Mbps", () => onSelectPreset(144, 45_000));
        AddFlyoutItem(flyout, "165 Hz · 60 Mbps", () => onSelectPreset(165, 60_000));
        flyout.Items.Add(new MenuFlyoutSeparator());
        AddFlyoutItem(flyout, "60 Mbps", () => onSelectPreset(_targetFps, 60_000));
        AddFlyoutItem(flyout, "30 Mbps", () => onSelectPreset(_targetFps, 30_000));
        AddFlyoutItem(flyout, "14 Mbps", () => onSelectPreset(_targetFps, 14_000));
        AddFlyoutItem(flyout, "8 Mbps", () => onSelectPreset(_targetFps, 8_000));
        return flyout;
    }

    private string TargetLabel(int fps) => _usesRustDesk ? $"{fps} FPS" : $"{fps} Hz";

    private void AddFlyoutItem(MenuFlyout flyout, string text, Action action)
    {
        var item = new MenuFlyoutItem { Text = text, IsTabStop = false, AllowFocusOnInteraction = false };
        UiFactory.Tabular(item);
        item.Click += (_, _) =>
        {
            action();
            _onReturnFocus();
        };
        flyout.Items.Add(item);
    }

    private Button MakePillButton(
        string text,
        Action onClick,
        SolidColorBrush? background = null,
        Windows.UI.Text.FontWeight? weight = null)
    {
        var btn = new Button
        {
            Content = text,
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            FontSize = 11.5,
            FontWeight = weight ?? FontWeights.Medium,
            Background = background ?? BtnBg,
            Foreground = WhiteBrush,
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(7),
            Padding = new Thickness(9, 4, 9, 4),
            VerticalAlignment = VerticalAlignment.Center,
        };
        btn.Click += (_, _) => { _onReturnFocus(); onClick(); };
        return btn;
    }

    private Button MakeFlyoutButton(string text, MenuFlyout flyout)
    {
        flyout.Opening += (_, _) =>
        {
            _menuOpen = true;
            _autoCollapseTimer.Stop();
            _onMenuOpenChanged(true);
        };
        flyout.Closed += (_, _) =>
        {
            _menuOpen = false;
            _onMenuOpenChanged(false);
            if (!_isPointerInside) _autoCollapseTimer.Start();
        };
        return new Button
        {
            Content = text,
            Flyout = flyout,
            IsTabStop = false,
            AllowFocusOnInteraction = false,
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
