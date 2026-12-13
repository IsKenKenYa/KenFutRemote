// KenFutRemote Windows Native Shell (AGPL-3.0-only)
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;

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
    private static readonly SolidColorBrush BtnBg = UiFactory.OverlayButton;
    private static readonly SolidColorBrush ActiveBlueBg = UiFactory.OverlayAccent;
    private static readonly SolidColorBrush WhiteBrush = UiFactory.OverlayText;
    private static readonly SolidColorBrush GreenDot = UiFactory.OverlayLive;
    private static readonly SolidColorBrush OrangeDot = UiFactory.OverlayWarning;

    private readonly Grid _root = new();
    private readonly FrameworkElement _host;
    private readonly TranslateTransform _dockOffset = new();
    private readonly Border _collapsedPill;
    private readonly Border _expandedDock;
    private readonly Button _hiddenHandle;
    private readonly Button _fullscreenButton;
    private readonly Ellipse _collapsedDot;
    private readonly Ellipse _expandedDot;
    private readonly TextBlock _collapsedText;
    private string _routeLabel;
    private readonly Button? _routeButton;
    private readonly Button? _bitrateButton;
    private readonly Button? _clipboardButton;
    private readonly Button? _relativeMouseButton;
    private readonly TextBlock _relativeMouseNotice;
    private readonly Button _directFlipButton;
    private readonly Border _expandedDragHandle;
    private readonly Button _collapseButton;
    private readonly Button _hideButton;
    private string? _collapsedMetrics;
    private readonly TextBlock _expandedTelemetry;
    private readonly TextBlock _notice;
    private readonly TextBlock _keyboardCaptureNotice;
    private readonly TextBlock _keyboardCaptureBadge;
    private readonly Button? _displayButton;
    private readonly MenuFlyout? _displayMenu;
    private readonly Button? _fpsPresetBtn;
    private readonly Button? _privacyBtn;
    private readonly Button? _muteBtn;
    private readonly Button? _excludeSelfBtn;
    private readonly Button? _osdLocalBtn;
    private readonly Button? _modeButton;
    private readonly Button? _chordButton;
    private readonly Button? _mappingButton;
    private readonly DispatcherTimer _autoCollapseTimer;
    private readonly Action _onReturnFocus;
    private readonly Action<bool> _onMenuOpenChanged;
    private readonly Action<uint> _onSelectDisplay;

    private bool _isExpanded;
    private bool _docked;
    private bool _isHidden;
    private bool _isPointerInside;
    private bool _menuOpen;
    private bool _connected;
    private double _preferredOffset;
    private uint? _dragPointerId;
    private double _dragStartX;
    private double _dragStartOffset;
    private bool _dragged;
    private readonly bool _localPreview;

    public UIElement RootElement => _root;
    public StreamFloatingCapsuleBar(
        FrameworkElement host,
        string deviceName,
        string initialRouteLabel,
        string initialPreset,
        int initialTargetFps,
        bool isLocalPreview,
        Action<uint> onSelectDisplay,
        Action<string> onSelectPreset,
        Action onTogglePrivacy,
        Action onToggleMute,
        Action<StreamKeyChord> onSendKeyChord,
        Action onOpenFileTransfer,
        Action onOpenTerminal,
        Action onToggleQuality,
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
        Action<string> onSelectTransport,
        Action<int> onSelectBitrate,
        Action onToggleClipboard,
        Action onToggleRelativeMouse)
    {
        _onReturnFocus = onReturnFocus;
        _onMenuOpenChanged = onMenuOpenChanged;
        _onSelectDisplay = onSelectDisplay;
        _localPreview = isLocalPreview;
        _host = host;
        _root.HorizontalAlignment = HorizontalAlignment.Center;
        _root.RenderTransform = _dockOffset;
        _root.SizeChanged += OnDockSizeChanged;
        _host.SizeChanged += OnDockSizeChanged;

        _autoCollapseTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(2.2) };
        _collapsedDot = new Ellipse { Width = 6, Height = 6, Fill = OrangeDot, VerticalAlignment = VerticalAlignment.Center };
        _collapsedText = new TextBlock
        {
            Text = "正在连接…",
            FontSize = 12,
            Foreground = WhiteBrush,
            VerticalAlignment = VerticalAlignment.Center,
            MaxWidth = 360,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        UiFactory.Tabular(_collapsedText);
        var pillStack = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        pillStack.Children.Add(_collapsedDot);
        pillStack.Children.Add(new TextBlock
        {
            Text = deviceName, FontSize = 12, FontWeight = FontWeights.Medium, Foreground = WhiteBrush,
            MaxWidth = 140, TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center,
        });
        pillStack.Children.Add(_collapsedText);
        _keyboardCaptureBadge = new TextBlock
        {
            Text = "本机键盘", FontSize = 12, Foreground = OrangeDot,
            VerticalAlignment = VerticalAlignment.Center, Visibility = Visibility.Collapsed,
        };
        pillStack.Children.Add(_keyboardCaptureBadge);

        var pillBtn = new Button
        {
            Content = pillStack,
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            Background = UiFactory.Transparent,
            BorderThickness = new Thickness(0),
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(15),
            Height = 28,
        };
        UiFactory.SetButtonHover(pillBtn, BtnBg, WhiteBrush);
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(pillBtn, $"展开远控控制栏，{deviceName}");
        pillBtn.Click += (_, _) =>
        {
            SetExpanded(true);
            _onReturnFocus();
        };

        var pill = new StackPanel { Orientation = Orientation.Horizontal };
        pill.Children.Add(MakeDragHandle(() => SetExpanded(true)));
        pill.Children.Add(pillBtn);
        _collapsedPill = new Border
        {
            Background = UiFactory.OverlayBg,
            BorderBrush = UiFactory.OverlayBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(15),
            Height = 30,
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = pill,
        };

        var dockStack = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 4, VerticalAlignment = VerticalAlignment.Center };
        _expandedDot = new Ellipse { Width = 6, Height = 6, Fill = OrangeDot, VerticalAlignment = VerticalAlignment.Center };
        _routeLabel = initialRouteLabel;
        _expandedTelemetry = new TextBlock
        {
            Text = $"{initialTargetFps} FPS",
            FontSize = 11,
            FontFamily = UiFactory.MonoFont,
            Foreground = WhiteBrush,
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
        if (!isLocalPreview)
        {
            var transport = new MenuFlyout();
            AddFlyoutItem(transport, "自动选择传输", () => onSelectTransport("auto"));
            foreach (string mode in new[] { "usb_wired", "lan_direct", "ipv6_direct", "kfr_udp_fec", "rustdesk_compat" })
                AddFlyoutItem(transport, TransportLabel(mode), () => onSelectTransport(mode));
            _routeButton = MakeFlyoutButton(initialRouteLabel, transport);
            _routeButton.IsTabStop = true;
            ToolTipService.SetToolTip(_routeButton, "切换传输协议");
            headerInner.Children.Add(_routeButton);
        }
        headerInner.Children.Add(_expandedTelemetry);

        _expandedDragHandle = MakeDragHandle(() => SetExpanded(false));
        _collapseButton = MakePillButton("收起", () => SetExpanded(false));
        dockStack.Children.Add(_expandedDragHandle);
        dockStack.Children.Add(headerInner);
        dockStack.Children.Add(MakeDivider());
        var qualityButton = MakePillButton("连接质量", onToggleQuality);
        qualityButton.IsTabStop = true;
        dockStack.Children.Add(qualityButton);

        if (!isLocalPreview)
        {
            var bitrate = new MenuFlyout();
            foreach (int mbps in new[] { 0, 10, 25, 50, 100, 200, 500 })
                AddFlyoutItem(bitrate, mbps == 0 ? "Auto" : $"{mbps} Mbps", () => onSelectBitrate(mbps));
            _bitrateButton = MakeFlyoutButton("码率", bitrate);
            _bitrateButton.IsTabStop = true;
            dockStack.Children.Add(_bitrateButton);
            _clipboardButton = MakePillButton("剪贴板：开", onToggleClipboard);
            _clipboardButton.IsTabStop = true;
            dockStack.Children.Add(_clipboardButton);
            if (mayControl)
            {
                _relativeMouseButton = MakePillButton("相对鼠标", onToggleRelativeMouse);
                _relativeMouseButton.IsEnabled = false;
                _relativeMouseButton.IsTabStop = true;
                ToolTipService.SetToolTip(_relativeMouseButton, "Ctrl+Alt+M 切换相对鼠标");
                dockStack.Children.Add(_relativeMouseButton);
            }

            _displayMenu = new MenuFlyout();
            _displayButton = MakeFlyoutButton("显示器", _displayMenu);
            _displayButton.Visibility = Visibility.Collapsed;
            dockStack.Children.Add(_displayButton);

            string targetLabel = PresetShortLabel(initialPreset);
            _fpsPresetBtn = MakeFlyoutButton(targetLabel, BuildQualityFlyout(onSelectPreset));
            UiFactory.SetMetricLabel(_fpsPresetBtn, targetLabel);
            dockStack.Children.Add(_fpsPresetBtn);

            _modeButton = MakePillButton("观看模式", onToggleViewOnly);
            _modeButton.IsEnabled = mayControl;
            dockStack.Children.Add(_modeButton);

            var keyboardMenu = SettingsView.BuildKeyboardMenu(readMapping, onMappingChanged, isTabStop: false);
            _mappingButton = MakeFlyoutButton("键盘映射", keyboardMenu);
            ToolTipService.SetToolTip(_mappingButton, "双击右 Ctrl 或按 Ctrl+Alt+Pause 切换键盘控制");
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
            dockStack.Children.Add(MakePillButton("文件", onOpenFileTransfer));
            dockStack.Children.Add(MakePillButton("终端", onOpenTerminal));

            var moreFlyout = new MenuFlyout();
            AddFlyoutItem(moreFlyout, "性能归因 OSD", onToggleOsd);
            dockStack.Children.Add(MakeFlyoutButton("···", moreFlyout));
        }
        else
        {
            _osdLocalBtn = MakePillButton("性能 OSD", () => { onToggleOsd(); _onReturnFocus(); });
            dockStack.Children.Add(_osdLocalBtn);
            _excludeSelfBtn = MakePillButton("排除本窗口：开", () => { onToggleExcludeSelf(); _onReturnFocus(); });
            dockStack.Children.Add(_excludeSelfBtn);
        }

        _directFlipButton = MakePillButton("独立低延迟窗口", onOpenDirectFlip, ActiveBlueBg);
        dockStack.Children.Add(_directFlipButton);
        _fullscreenButton = MakePillButton("全屏", onToggleFullscreen);
        dockStack.Children.Add(_fullscreenButton);
        dockStack.Children.Add(_collapseButton);
        _hideButton = MakePillButton("隐藏", () =>
        {
            _isHidden = true;
            SetExpanded(false);
        });
        dockStack.Children.Add(_hideButton);
        var disconnect = MakePillButton("断开", onDisconnect, UiFactory.OverlayDanger, FontWeights.SemiBold);

        _notice = new TextBlock
        {
            Foreground = WhiteBrush, FontSize = 12, TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(6, 2, 6, 1), Visibility = Visibility.Collapsed,
        };
        _keyboardCaptureNotice = new TextBlock
        {
            Text = "键盘已释放至本机（双击右 Ctrl 或 Ctrl+Alt+Pause 恢复远控）",
            Foreground = OrangeDot, FontSize = 12, TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(6, 2, 6, 1), Visibility = Visibility.Collapsed,
        };
        var controls = new Grid { ColumnSpacing = 4 };
        controls.ColumnDefinitions.Add(new ColumnDefinition());
        controls.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        controls.Children.Add(new ScrollViewer
        {
            Content = dockStack,
            HorizontalScrollMode = ScrollMode.Enabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
            VerticalScrollMode = ScrollMode.Disabled,
            VerticalScrollBarVisibility = ScrollBarVisibility.Disabled,
            IsTabStop = false,
        });
        Grid.SetColumn(disconnect, 1);
        controls.Children.Add(disconnect);
        _relativeMouseNotice = new TextBlock
        {
            Text = "相对鼠标已锁定（双击右 Ctrl / Ctrl+Alt+Pause / Ctrl+Alt+M 释放）",
            Foreground = OrangeDot, FontSize = 12, TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(6, 2, 6, 1), Visibility = Visibility.Collapsed,
        };
        _expandedDock = new Border
        {
            Background = UiFactory.OverlayBg,
            BorderBrush = UiFactory.OverlayBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(20),
            Padding = new Thickness(5),
            HorizontalAlignment = HorizontalAlignment.Center,
            Visibility = Visibility.Collapsed,
            Child = new StackPanel { Spacing = 4, Children = { controls, _notice, _keyboardCaptureNotice, _relativeMouseNotice } },
        };

        _hiddenHandle = MakePillButton("⌄", () =>
        {
            _isHidden = false;
            SetExpanded(true);
        });
        _hiddenHandle.MinWidth = 0;
        _hiddenHandle.Height = 14;
        _hiddenHandle.Width = 46;
        _hiddenHandle.Padding = new Thickness(0);
        _hiddenHandle.HorizontalContentAlignment = HorizontalAlignment.Center;
        _hiddenHandle.HorizontalAlignment = HorizontalAlignment.Center;
        _hiddenHandle.Visibility = Visibility.Collapsed;
        ToolTipService.SetToolTip(_hiddenHandle, "展开远控控制栏");
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(_hiddenHandle, "展开远控控制栏");
        _root.Children.Add(_hiddenHandle);
        _root.Children.Add(_collapsedPill);
        _root.Children.Add(_expandedDock);
        _autoCollapseTimer.Tick += (_, _) =>
        {
            _autoCollapseTimer.Stop();
            if (!_isPointerInside && !_menuOpen && _dragPointerId is null)
                SetExpanded(false);
        };

        _root.PointerEntered += (_, _) =>
        {
            _isPointerInside = true;
            _autoCollapseTimer.Stop();
        };
        _root.PointerExited += (_, _) =>
        {
            _isPointerInside = false;
            if (!_docked && _isExpanded && !_menuOpen)
            {
                _autoCollapseTimer.Stop();
                _autoCollapseTimer.Start();
            }
        };
    }

    public void Stop()
    {
        _autoCollapseTimer.Stop();
        _root.SizeChanged -= OnDockSizeChanged;
        _host.SizeChanged -= OnDockSizeChanged;
    }

    public void SetFullscreen(bool isFullScreen) =>
        _fullscreenButton.Content = isFullScreen ? "退出全屏" : "全屏";

    public void SetDockedMode(bool docked)
    {
        if (_docked == docked) return;
        _docked = docked;
        _isHidden = _isPointerInside = false;
        _expandedDragHandle.ReleasePointerCaptures();
        var alignment = docked ? HorizontalAlignment.Stretch : HorizontalAlignment.Center;
        _root.HorizontalAlignment = _expandedDock.HorizontalAlignment = alignment;
        _expandedDock.CornerRadius = new CornerRadius(docked ? 0 : 20);
        _expandedDock.BorderThickness = docked ? new Thickness(0, 0, 0, 1) : new Thickness(1);
        _dockOffset.X = docked ? 0 : ClampOffset(_preferredOffset);
        var floatingOnly = docked ? Visibility.Collapsed : Visibility.Visible;
        _expandedDragHandle.Visibility = _collapseButton.Visibility = _hideButton.Visibility = floatingOnly;
        SetExpanded(true);
    }

    public void SetDirectFlipActive(bool active) =>
        _directFlipButton.Content = active ? "关闭独立窗口" : "独立低延迟窗口";

    public void SetClipboardSync(bool enabled, bool available)
    {
        if (_clipboardButton is null) return;
        _clipboardButton.Content = enabled ? "剪贴板：开" : "剪贴板：关";
        _clipboardButton.IsEnabled = available;
    }

    public void SetStreamBitrate(int mbps)
    {
        if (_bitrateButton is not null) _bitrateButton.Content = mbps == 0 ? "码率：Auto" : $"{mbps} Mbps";
    }

    public void SetRelativeMouseLock(bool locked, bool available)
    {
        if (_relativeMouseButton is null) return;
        _relativeMouseButton.IsEnabled = available || locked;
        _relativeMouseButton.Background = locked ? ActiveBlueBg : BtnBg;
        _relativeMouseButton.Content = locked ? "释放相对鼠标" : "相对鼠标";
        var visibility = locked ? Visibility.Visible : Visibility.Collapsed;
        if (_relativeMouseNotice.Visibility == visibility) return;
        _relativeMouseNotice.Visibility = visibility;
        if (locked) { _isHidden = false; SetExpanded(true); }
        else if (!_docked && !_isPointerInside && !_menuOpen) _autoCollapseTimer.Start();
    }

    public void SetTransportChanging(bool changing)
    {
        if (_routeButton is not null) _routeButton.IsEnabled = !changing;
    }

    public void SetBitrateChanging(bool changing)
    {
        if (_bitrateButton is not null) _bitrateButton.IsEnabled = !changing;
    }

    public void SetViewOnly(bool value)
    {
        if (_modeButton is null || _chordButton is null) return;
        _modeButton.Content = value ? "观看中 · 切换控制" : "控制中 · 切换观看";
        if (!_modeButton.IsEnabled) _modeButton.Content = "仅可观看";
        _modeButton.Background = value ? ActiveBlueBg : BtnBg;
        _chordButton.IsEnabled = !value;
    }

    public void SetShortcutCaptureUnavailable()
    {
        if (_mappingButton is not null)
            ToolTipService.SetToolTip(_mappingButton, "系统快捷键透传不可用。重新打开串流窗口可重试。");
    }

    public void SetKeyboardCapturePaused(bool paused)
    {
        var visibility = paused ? Visibility.Visible : Visibility.Collapsed;
        _keyboardCaptureBadge.Visibility = _keyboardCaptureNotice.Visibility = visibility;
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

    private void SetRouteLabel(string routeLabel)
    {
        if (_routeLabel == routeLabel) return;
        _routeLabel = routeLabel;
        if (_routeButton is not null) _routeButton.Content = routeLabel;
        UpdateCollapsedTelemetry();
    }

    public void SetLiveRouteTag(string tag, string? tier) => SetRouteLabel(
        !string.IsNullOrWhiteSpace(tier) ? TransportLabel(tier) : TransportLabel(tag));

    public void SetEngineLabel(string? label)
    {
        ToolTipService.SetToolTip(_collapsedText, label);
        ToolTipService.SetToolTip(_expandedTelemetry, label);
        if (!string.IsNullOrEmpty(label) && label.Contains("已自动回退", StringComparison.Ordinal))
            SetNotice(label);
        else if (_notice.Text.Contains("已自动回退", StringComparison.Ordinal))
            SetNotice(null);
    }

    internal static string TransportLabel(string tag) => tag switch
    {
        "" => "等待连接",
        "usb_wired" => "USB 有线",
        "lan_direct" or "LAN" => "LAN 直连",
        "tailscale_vip" => "Tailscale",
        "kfr_udp_fec" => "UDP-FEC",
        "rustdesk_compat" => "RustDesk 兼容",
        "relay" or "DERP-Relay-PQ" or "DERP-Relay" or "QUIC-Relay-PQ" or "QUIC-Relay" or "Relay" => "Relay 中继",
        "ipv6_direct" or "WG-P2P-IPv6-PQ" or "WG-P2P-IPv6" or "IPv6" => "IPv6 直连",
        "WG-P2P-Cone-PQ" or "WG-P2P-Cone" or "WG-P2P-NAT4-PQ" or "WG-P2P-NAT4" or "WG" => "P2P 直连 (WG)",
        "P2P" or "Direct" => "P2P 直连",
        _ => tag,
    };

    public void SetStatusText(string text, bool isHealthy = false)
    {
        _connected = isHealthy;
        _collapsedMetrics = null;
        var dot = isHealthy ? GreenDot : OrangeDot;
        _collapsedDot.Fill = dot;
        _expandedDot.Fill = dot;
        _collapsedText.Text = text;
        _expandedTelemetry.Text = text;
    }

    public void UpdateTelemetry(double renderFps, double latencyMs, string? extraDetail = null, string? bitrate = null)
    {
        bool healthy = (_localPreview || _connected) && latencyMs < 150;
        var dot = healthy ? GreenDot : OrangeDot;
        _collapsedDot.Fill = dot;
        _expandedDot.Fill = dot;
        string latencyPart = latencyMs > 0 ? $"{latencyMs:F1} ms" : "— ms";
        _collapsedMetrics = bitrate is null
            ? $"{renderFps:F0} FPS · {latencyPart}"
            : $"{renderFps:F0} FPS · {latencyPart} · {bitrate}";
        UpdateCollapsedTelemetry();
        _expandedTelemetry.Text = string.IsNullOrWhiteSpace(extraDetail)
            ? $"{renderFps:F0} FPS · {latencyPart}"
            : extraDetail;
    }

    private void UpdateCollapsedTelemetry()
    {
        if (_collapsedMetrics is { } metrics)
            _collapsedText.Text = $"{metrics} · {(_localPreview ? "本机" : _routeLabel)}";
    }

    public void SetRemoteDisplays(IReadOnlyList<(uint Index, string Label)> displays, uint activeIndex)
    {
        if (_displayMenu is null || _displayButton is null) return;
        _displayMenu.Items.Clear();
        _displayButton.Visibility = displays.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
        _displayButton.Content = "显示器";
        for (int i = 0; i < displays.Count; i++)
        {
            var display = displays[i];
            string title = $"屏幕 {i + 1}";
            AddFlyoutItem(_displayMenu, $"{title} · {display.Label}", () => _onSelectDisplay(display.Index));
            if (display.Index == activeIndex) _displayButton.Content = title;
        }
    }

    public void SetPrivacyActive(bool enabled)
    {
        if (_privacyBtn is null) return;
        _privacyBtn.Content = enabled ? "隐私屏✓" : "隐私屏";
        _privacyBtn.Background = enabled ? ActiveBlueBg : BtnBg;
    }

    public void SetMuted(bool muted)
    {
        if (_muteBtn is null) return;
        _muteBtn.Content = muted ? "取消静音" : "静音";
        _muteBtn.Background = muted ? ActiveBlueBg : BtnBg;
    }


    public void SetTargetPreset(string preset)
    {
        if (_fpsPresetBtn is not null && _fpsPresetBtn.Content is TextBlock label)
            label.Text = PresetShortLabel(preset);
    }

    public void SetOsdVisible(bool visible)
    {
        if (_osdLocalBtn is not null) _osdLocalBtn.Content = visible ? "隐藏 OSD" : "性能 OSD";
    }

    public void SetExcludeSelf(bool enabled)
    {
        if (_excludeSelfBtn is not null) _excludeSelfBtn.Content = enabled ? "排除本窗口：开" : "排除本窗口：关";
    }

    private void SetExpanded(bool expanded)
    {
        _autoCollapseTimer.Stop();
        expanded |= _docked || _relativeMouseNotice.Visibility == Visibility.Visible;
        _isExpanded = expanded;
        _hiddenHandle.Visibility = _isHidden ? Visibility.Visible : Visibility.Collapsed;
        _collapsedPill.Visibility = expanded || _isHidden ? Visibility.Collapsed : Visibility.Visible;
        _expandedDock.Visibility = expanded ? Visibility.Visible : Visibility.Collapsed;
        if (!_docked && expanded && !_isPointerInside && !_menuOpen &&
            _relativeMouseNotice.Visibility != Visibility.Visible) _autoCollapseTimer.Start();
    }

    private Border MakeDragHandle(Action onClick)
    {
        var handle = new Border
        {
            Width = 22, Height = 28, Background = UiFactory.Transparent,
            Child = UiFactory.Icon("\uE700", 10, UiFactory.OverlayMuted),
        };
        ToolTipService.SetToolTip(handle, "左右拖动控制栏");
        handle.PointerPressed += (_, e) =>
        {
            var point = e.GetCurrentPoint(_host);
            if (_dragPointerId is not null || !point.Properties.IsLeftButtonPressed ||
                !handle.CapturePointer(e.Pointer)) return;
            _dragPointerId = e.Pointer.PointerId;
            _dragStartX = point.Position.X;
            _dragStartOffset = _dockOffset.X;
            _dragged = false;
            _autoCollapseTimer.Stop();
            e.Handled = true;
        };
        handle.PointerMoved += (_, e) =>
        {
            if (_dragPointerId != e.Pointer.PointerId) return;
            double delta = e.GetCurrentPoint(_host).Position.X - _dragStartX;
            if (!_dragged && Math.Abs(delta) < 4) return;
            _dragged = true;
            _preferredOffset = ClampOffset(_dragStartOffset + delta);
            _dockOffset.X = _preferredOffset;
            e.Handled = true;
        };
        handle.PointerReleased += (_, e) =>
        {
            if (_dragPointerId != e.Pointer.PointerId) return;
            var point = e.GetCurrentPoint(handle).Position;
            bool clicked = !_dragged && point.X >= 0 && point.X <= handle.ActualWidth &&
                point.Y >= 0 && point.Y <= handle.ActualHeight;
            _dragPointerId = null;
            handle.ReleasePointerCapture(e.Pointer);
            if (clicked) onClick();
            else if (_isExpanded && !_isPointerInside && !_menuOpen) _autoCollapseTimer.Start();
            _onReturnFocus();
            e.Handled = true;
        };
        handle.PointerCaptureLost += (_, e) =>
        {
            if (_dragPointerId != e.Pointer.PointerId) return;
            _dragPointerId = null;
            if (_isExpanded && !_isPointerInside && !_menuOpen) _autoCollapseTimer.Start();
        };
        return handle;
    }

    private double ClampOffset(double offset)
    {
        double limit = Math.Max(0, (_host.ActualWidth - _root.ActualWidth) / 2);
        return Math.Clamp(offset, -limit, limit);
    }

    private void OnDockSizeChanged(object sender, SizeChangedEventArgs args) =>
        _dockOffset.X = _docked ? 0 : ClampOffset(_preferredOffset);

    private MenuFlyout BuildQualityFlyout(Action<string> onSelectPreset)
    {
        var menu = new MenuFlyout();
        AddFlyoutItem(menu, "自动（跟随刷新率）", () => onSelectPreset("auto"));
        AddFlyoutItem(menu, "均衡 60Hz", () => onSelectPreset("balanced_60"));
        AddFlyoutItem(menu, "流畅高刷 120/144Hz", () => onSelectPreset("smooth_144"));
        AddFlyoutItem(menu, "极速原画 165/240Hz", () => onSelectPreset("ultra_240"));
        return menu;
    }

    private static string PresetShortLabel(string preset) => preset switch
    {
        "auto" => "自动帧率",
        "smooth_144" => "高刷 144Hz",
        "ultra_240" => "极速 240Hz",
        _ => "均衡 60Hz",
    };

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
            FontSize = 12,
            FontWeight = weight ?? FontWeights.Medium,
            Background = background ?? BtnBg,
            Foreground = WhiteBrush,
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(14),
            Padding = new Thickness(10, 0, 10, 0),
            Height = 28,
            VerticalAlignment = VerticalAlignment.Center,
        };
        UiFactory.SetButtonHover(btn, background == UiFactory.OverlayDanger ? background : UiFactory.OverlayButtonHover, WhiteBrush);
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
            if (!_docked && !_isPointerInside) _autoCollapseTimer.Start();
        };
        var button = new Button
        {
            Content = text,
            Flyout = flyout,
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Background = BtnBg,
            Foreground = WhiteBrush,
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(14),
            Padding = new Thickness(10, 0, 10, 0),
            Height = 28,
            VerticalAlignment = VerticalAlignment.Center,
        };
        UiFactory.SetButtonHover(button, UiFactory.OverlayButtonHover, WhiteBrush);
        return button;
    }

    private static Border MakeDivider() => new()
    {
        Width = 1,
        Height = 14,
        Background = UiFactory.OverlayBorder,
        VerticalAlignment = VerticalAlignment.Center,
    };
}
