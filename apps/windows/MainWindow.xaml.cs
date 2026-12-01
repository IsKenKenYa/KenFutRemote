// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Faithful WinUI 3 port of apps/macos MainSidebarView + real Zero-Copy DXGI/D3D11 loopback streaming
// and live Intel Arc B580 hardware diagnostics (D3D11VA + QSV + DirectFlip).

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Views;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;
using Windows.UI;

namespace KenFutRemote.WinUI;

public sealed partial class MainWindow : Window
{
    private enum StageMode
    {
        DeviceDetail,
        AllDevices,
        GpuDiagnostics,
        RemoteAssist,
        Settings,
    }

    private readonly LocalKfrCoreBridge _bridge = new();
    private readonly RustCoreControllerClient _rustCore = new();
    private readonly List<DeviceItem> _ownedDevices;
    private readonly List<DeviceItem> _sharedDevices = [];
    private readonly StreamSettings _settings = new()
    {
        Codec = VideoCodec.Av1,
        TargetFps = 120,
        BitrateKbps = 20_000,
        ServerUrl = "http://127.0.0.1:4432",
    };
    private readonly Dictionary<string, ActiveStreamSession> _activeSessions = new();
    private readonly Dictionary<string, StreamSessionWindow> _openStreamWindows = new();

    private StageMode _stageMode = StageMode.DeviceDetail;
    private string? _selectedDeviceId;
    private GpuDiagnosticReport _gpuReport;
    private RustPolicyVerdictDto _rustPolicyVerdict;
    private RustSessionSnapshotDto _rustSessionSnapshot;
    private string _serverUserId = "";
    private string _serverAdminToken = "";
    private string _syncStatus = "本机模式（未连接信令服务器）";
    private bool _isSyncing;

    private bool _ownedExpanded = true;
    private bool _sharedExpanded = true;
    private bool _assistExpanded = true;

    public MainWindow()
    {
        InitializeComponent();

        ExtendsContentIntoTitleBar = true;
        SetTitleBar(HeaderDragSpacer);

        var appWindow = AppWindow;
        appWindow.Resize(new SizeInt32(1060, 680));
        string icoPath = System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (System.IO.File.Exists(icoPath))
        {
            appWindow.SetIcon(icoPath);
        }
        string svgPath = System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "logo.svg");
        if (System.IO.File.Exists(svgPath))
        {
            BrandLogoImage.Source = new SvgImageSource(new Uri(svgPath));
        }
        if (AppWindowTitleBar.IsCustomizationSupported())
        {
            var tb = appWindow.TitleBar;
            tb.ButtonBackgroundColor = Colors.Transparent;
            tb.ButtonInactiveBackgroundColor = Colors.Transparent;
            tb.ButtonForegroundColor = Color.FromArgb(255, 212, 212, 216);
            tb.ButtonHoverForegroundColor = Colors.White;
            tb.ButtonHoverBackgroundColor = Color.FromArgb(40, 255, 255, 255);
        }

        // Run live Intel Arc / DXGI / D3D11 / D3D11VA / Media Foundation diagnostics + evaluate shared Rust policy engine
        _gpuReport = IntelGpuDiagnostics.Run();
        _rustPolicyVerdict = _rustCore.EvaluateGpuPolicy("client", "windows", _gpuReport.PrimaryGpu?.Description ?? "");
        _rustSessionSnapshot = _rustCore.GetSnapshot();

        string localGpuName = _gpuReport.PrimaryGpu?.Description ?? "Hardware GPU";
        _ownedDevices =
        [
            new DeviceItem
            {
                Id = "local-this-windows",
                DisplayName = Environment.MachineName,
                Platform = DevicePlatform.Windows,
                IsOnline = true,
                Route = ConnectionRoute.L1DirectUdp,
                ResolutionHint = _gpuReport.PrimaryDisplay.DisplayLabel,
                GpuHint = localGpuName,
            },
        ];

        _selectedDeviceId = _ownedDevices[0].Id;

        Closed += (_, _) =>
        {
            foreach (var win in _openStreamWindows.Values.ToList())
            {
                win.Close();
            }
            _openStreamWindows.Clear();
            _rustCore.Dispose();
        };

        RebuildSidebar();
        RenderStage();
    }

    private IEnumerable<DeviceItem> AllDevices => _ownedDevices.Concat(_sharedDevices);

    private DeviceItem? SelectedDevice =>
        _selectedDeviceId is null ? null : AllDevices.FirstOrDefault(d => d.Id == _selectedDeviceId);

    // MARK: - Left Sidebar (mirrors MainSidebarView.swift)

    private void RebuildSidebar()
    {
        OwnedDevicesPanel.Children.Clear();
        OwnedDevicesPanel.Visibility = _ownedExpanded ? Visibility.Visible : Visibility.Collapsed;
        OwnedChevron.Glyph = _ownedExpanded ? "\uE70E" : "\uE70D";

        foreach (var device in _ownedDevices)
        {
            OwnedDevicesPanel.Children.Add(CreateDeviceSidebarRow(device));
        }
        OwnedDevicesPanel.Children.Add(CreateSidebarActionRow(
            "全部设备",
            "\uF0E2",
            Color.FromArgb(255, 59, 130, 246),
            _stageMode == StageMode.AllDevices,
            () => { _stageMode = StageMode.AllDevices; RebuildSidebar(); RenderStage(); }));

        SharedDevicesPanel.Children.Clear();
        SharedDevicesPanel.Visibility = _sharedExpanded ? Visibility.Visible : Visibility.Collapsed;
        SharedChevron.Glyph = _sharedExpanded ? "\uE70E" : "\uE70D";

        if (_sharedDevices.Count == 0)
        {
            SharedDevicesPanel.Children.Add(new TextBlock
            {
                Text = "暂无好友共享设备",
                FontSize = 12,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 113, 113, 122)),
                Margin = new Thickness(30, 4, 0, 4),
            });
        }
        else
        {
            foreach (var device in _sharedDevices)
            {
                SharedDevicesPanel.Children.Add(CreateDeviceSidebarRow(device));
            }
        }

        AssistPanel.Children.Clear();
        AssistPanel.Visibility = _assistExpanded ? Visibility.Visible : Visibility.Collapsed;
        AssistChevron.Glyph = _assistExpanded ? "\uE70E" : "\uE70D";

        AssistPanel.Children.Add(CreateSidebarActionRow(
            "开始协助 / 局域网直连",
            "\uE710",
            Color.FromArgb(255, 59, 130, 246),
            _stageMode == StageMode.RemoteAssist,
            () => { _stageMode = StageMode.RemoteAssist; RebuildSidebar(); RenderStage(); }));

        AssistPanel.Children.Add(CreateSidebarActionRow(
            "权限与系统设置",
            "\uE713",
            Color.FromArgb(255, 161, 161, 170),
            _stageMode == StageMode.Settings,
            () => { _stageMode = StageMode.Settings; RebuildSidebar(); RenderStage(); }));
    }

    private UIElement CreateDeviceSidebarRow(DeviceItem device)
    {
        bool isSelected = _stageMode == StageMode.DeviceDetail && _selectedDeviceId == device.Id;
        bool isActive = _activeSessions.ContainsKey(device.Id);

        var rowGrid = new Grid { ColumnSpacing = 9 };
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(6) });
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var dot = new Border
        {
            Width = 6,
            Height = 6,
            CornerRadius = new CornerRadius(3),
            VerticalAlignment = VerticalAlignment.Center,
            Background = new SolidColorBrush(device.IsOnline
                ? Color.FromArgb(255, 34, 197, 94)
                : Colors.Transparent),
        };
        Grid.SetColumn(dot, 0);
        rowGrid.Children.Add(dot);

        var badge = new Border
        {
            Width = 22,
            Height = 22,
            CornerRadius = new CornerRadius(6),
            Background = new LinearGradientBrush
            {
                StartPoint = new Windows.Foundation.Point(0, 0),
                EndPoint = new Windows.Foundation.Point(1, 1),
                GradientStops =
                {
                    new GradientStop { Color = device.IsOnline ? Color.FromArgb(255, 43, 127, 250) : Color.FromArgb(115, 161, 161, 170), Offset = 0 },
                    new GradientStop { Color = device.IsOnline ? Color.FromArgb(255, 28, 100, 232) : Color.FromArgb(90, 161, 161, 170), Offset = 1 },
                },
            },
            Child = new FontIcon
            {
                Glyph = device.Platform == DevicePlatform.Macos ? "\uE7F8" : "\uE7F4",
                FontSize = 11,
                Foreground = new SolidColorBrush(Colors.White),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 1);
        rowGrid.Children.Add(badge);

        var nameText = new TextBlock
        {
            Text = device.DisplayName,
            FontSize = 13.5,
            FontWeight = isSelected ? FontWeights.SemiBold : FontWeights.Normal,
            Foreground = new SolidColorBrush(device.IsOnline
                ? Color.FromArgb(255, 244, 244, 245)
                : Color.FromArgb(255, 161, 161, 170)),
            TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(nameText, 2);
        rowGrid.Children.Add(nameText);

        if (isActive)
        {
            var pill = new Border
            {
                CornerRadius = new CornerRadius(9),
                Padding = new Thickness(6, 2, 6, 2),
                Background = new SolidColorBrush(Color.FromArgb(38, 59, 130, 246)),
                BorderBrush = new SolidColorBrush(Color.FromArgb(110, 59, 130, 246)),
                BorderThickness = new Thickness(1),
                Child = new TextBlock
                {
                    Text = "1",
                    FontSize = 10,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = new SolidColorBrush(Color.FromArgb(255, 96, 165, 250)),
                },
            };
            Grid.SetColumn(pill, 3);
            rowGrid.Children.Add(pill);
        }

        var btn = new Button
        {
            Content = rowGrid,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Padding = new Thickness(8, 7, 8, 7),
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(isSelected
                ? Color.FromArgb(25, 255, 255, 255)
                : Colors.Transparent),
        };
        btn.Click += (_, _) =>
        {
            _selectedDeviceId = device.Id;
            _stageMode = StageMode.DeviceDetail;
            RebuildSidebar();
            RenderStage();
        };
        return btn;
    }

    private UIElement CreateSidebarActionRow(string title, string glyph, Color tint, bool isSelected, Action onClick)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        panel.Children.Add(new Border { Width = 4 });
        panel.Children.Add(new FontIcon
        {
            Glyph = glyph,
            FontSize = 14,
            Foreground = new SolidColorBrush(tint),
            Width = 20,
        });
        panel.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 13,
            FontWeight = isSelected ? FontWeights.SemiBold : FontWeights.Normal,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 228, 228, 231)),
            VerticalAlignment = VerticalAlignment.Center,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });

        var btn = new Button
        {
            Content = panel,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Padding = new Thickness(8, 7, 8, 7),
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(isSelected
                ? Color.FromArgb(25, 255, 255, 255)
                : Colors.Transparent),
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

    // MARK: - Top Header Bar & Stage Router

    private void RebuildTopHeader()
    {
        HeaderLeftHost.Children.Clear();

        if (_stageMode == StageMode.DeviceDetail && SelectedDevice is DeviceItem device)
        {
            var statusPill = new Border
            {
                CornerRadius = new CornerRadius(12),
                Padding = new Thickness(10, 4, 10, 4),
                Background = new SolidColorBrush(device.IsOnline
                    ? Color.FromArgb(230, 244, 244, 245)
                    : Color.FromArgb(40, 161, 161, 170)),
                VerticalAlignment = VerticalAlignment.Center,
            };
            var pillRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
            pillRow.Children.Add(new Border
            {
                Width = 7,
                Height = 7,
                CornerRadius = new CornerRadius(3.5),
                VerticalAlignment = VerticalAlignment.Center,
                Background = new SolidColorBrush(device.IsOnline
                    ? Color.FromArgb(255, 34, 197, 94)
                    : Color.FromArgb(255, 161, 161, 170)),
            });
            pillRow.Children.Add(new TextBlock
            {
                Text = device.IsOnline ? "在线" : "离线",
                FontSize = 12,
                FontWeight = FontWeights.SemiBold,
                Foreground = new SolidColorBrush(device.IsOnline
                    ? Color.FromArgb(255, 24, 24, 27)
                    : Color.FromArgb(255, 161, 161, 170)),
            });
            statusPill.Child = pillRow;
            HeaderLeftHost.Children.Add(statusPill);

            HeaderLeftHost.Children.Add(new TextBlock
            {
                Text = device.DisplayName,
                FontSize = 16,
                FontWeight = FontWeights.Bold,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 244, 244, 245)),
                VerticalAlignment = VerticalAlignment.Center,
            });

            var moreBtn = new Button
            {
                Content = new FontIcon { Glyph = "\uE712", FontSize = 13, Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)) },
                Background = new SolidColorBrush(Colors.Transparent),
                BorderThickness = new Thickness(0),
                Padding = new Thickness(6),
                VerticalAlignment = VerticalAlignment.Center,
            };
            var flyout = new MenuFlyout();
            var itemControl = new MenuFlyoutItem { Text = "进入控制" };
            itemControl.Click += (_, _) => LaunchSession(device, viewOnly: false);
            var itemView = new MenuFlyoutItem { Text = "仅观看模式" };
            itemView.Click += (_, _) => LaunchSession(device, viewOnly: true);
            var itemCopy = new MenuFlyoutItem { Text = "复制设备 ID" };
            itemCopy.Click += (_, _) =>
            {
                var pkg = new DataPackage();
                pkg.SetText(device.Id);
                Clipboard.SetContent(pkg);
            };
            flyout.Items.Add(itemControl);
            flyout.Items.Add(itemView);
            flyout.Items.Add(new MenuFlyoutSeparator());
            flyout.Items.Add(itemCopy);
            moreBtn.Flyout = flyout;
            HeaderLeftHost.Children.Add(moreBtn);
        }
        else
        {
            string title = _stageMode switch
            {
                StageMode.AllDevices => "全部设备",
                StageMode.RemoteAssist => "远程协助与局域网直连",
                StageMode.GpuDiagnostics => "Intel 显卡与硬件诊断",
                StageMode.Settings => "偏好设置",
                _ => "KenFutRemote",
            };
            HeaderLeftHost.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 16,
                FontWeight = FontWeights.Bold,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 244, 244, 245)),
                VerticalAlignment = VerticalAlignment.Center,
            });
        }
    }

    private void RenderStage()
    {
        RebuildTopHeader();
        MainStageHost.Children.Clear();
        UIElement content = _stageMode switch
        {
            StageMode.DeviceDetail when SelectedDevice is DeviceItem dev => BuildDeviceDetailStage(dev),
            StageMode.AllDevices => BuildAllDevicesStage(),
            StageMode.GpuDiagnostics => BuildGpuDiagnosticsStage(),
            StageMode.RemoteAssist => BuildRemoteAssistStage(),
            StageMode.Settings => BuildSettingsStage(),
            _ => BuildAllDevicesStage(),
        };
        MainStageHost.Children.Add(content);
    }

    // MARK: - Single Device Hero Stage (1:1 macOS MainSidebarView.swift)

    private UIElement BuildDeviceDetailStage(DeviceItem device)
    {
        _activeSessions.TryGetValue(device.Id, out var session);
        var root = new StackPanel { Spacing = 18 };

        // Active Connection Banner
        if (session is not null)
        {
            var banner = new Border
            {
                CornerRadius = new CornerRadius(11),
                Background = new SolidColorBrush(Color.FromArgb(30, 59, 130, 246)),
                BorderBrush = new SolidColorBrush(Color.FromArgb(75, 59, 130, 246)),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(16, 11, 16, 11),
            };
            var bGrid = new Grid();
            bGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            bGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            bGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var leftInfo = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, VerticalAlignment = VerticalAlignment.Center };
            leftInfo.Children.Add(new FontIcon { Glyph = "\uE7F4", FontSize = 14, Foreground = new SolidColorBrush(Color.FromArgb(255, 96, 165, 250)) });
            leftInfo.Children.Add(new TextBlock
            {
                Text = session.EffectivePermission == SharePermission.ViewOnly ? "观看中" : "已连接",
                FontSize = 14,
                FontWeight = FontWeights.Bold,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 96, 165, 250)),
            });
            Grid.SetColumn(leftInfo, 0);
            bGrid.Children.Add(leftInfo);

            var midText = new TextBlock
            {
                Text = $"本机正在通过 {session.NegotiatedRoute switch { ConnectionRoute.L1DirectUdp => "L1 Direct", _ => "L2 QUIC Relay" }} 串流此设备",
                FontSize = 13,
                Foreground = new SolidColorBrush(Color.FromArgb(220, 147, 197, 253)),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(14, 0, 14, 0),
            };
            Grid.SetColumn(midText, 1);
            bGrid.Children.Add(midText);

            var disconnectBtn = new Button
            {
                Content = "断开连接",
                FontSize = 12,
                Background = new SolidColorBrush(Color.FromArgb(255, 39, 39, 42)),
                Foreground = new SolidColorBrush(Color.FromArgb(255, 244, 244, 245)),
                BorderBrush = new SolidColorBrush(Color.FromArgb(255, 63, 63, 70)),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(7),
                Padding = new Thickness(12, 5, 12, 5),
            };
            disconnectBtn.Click += (_, _) => DisconnectDevice(device.Id);
            Grid.SetColumn(disconnectBtn, 2);
            bGrid.Children.Add(disconnectBtn);

            banner.Child = bGrid;
            root.Children.Add(banner);
        }

        // Hero 16:9 Desktop Preview Card + Integrated Bottom Action Bar
        var heroCard = new Border
        {
            CornerRadius = new CornerRadius(16),
            Background = new SolidColorBrush(Color.FromArgb(255, 28, 28, 30)),
            BorderBrush = new SolidColorBrush(Color.FromArgb(30, 255, 255, 255)),
            BorderThickness = new Thickness(1),
        };
        var heroStack = new StackPanel();

        var previewGrid = new Grid { Height = 385 };
        var bgBrush = new LinearGradientBrush
        {
            StartPoint = new Windows.Foundation.Point(0, 0),
            EndPoint = new Windows.Foundation.Point(1, 1),
        };
        if (device.IsOnline)
        {
            bgBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 199, 222, 252), Offset = 0.0 });
            bgBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 112, 171, 247), Offset = 0.52 });
            bgBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 148, 230, 222), Offset = 1.0 });
        }
        else
        {
            bgBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 113, 113, 122), Offset = 0.0 });
            bgBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 63, 63, 70), Offset = 1.0 });
        }
        previewGrid.Background = bgBrush;

        previewGrid.Children.Add(new Ellipse
        {
            Width = 480,
            Height = 230,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(-120, -60, 0, 0),
            RenderTransformOrigin = new Windows.Foundation.Point(0.5, 0.5),
            RenderTransform = new RotateTransform { Angle = -18 },
            Fill = new RadialGradientBrush
            {
                GradientStops =
                {
                    new GradientStop { Color = Color.FromArgb(140, 255, 255, 255), Offset = 0.0 },
                    new GradientStop { Color = Color.FromArgb(0, 255, 255, 255), Offset = 1.0 },
                },
            },
        });

        previewGrid.Children.Add(new Ellipse
        {
            Width = 540,
            Height = 260,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(140, 90, 0, 0),
            RenderTransformOrigin = new Windows.Foundation.Point(0.5, 0.5),
            RenderTransform = new RotateTransform { Angle = 14 },
            Fill = new RadialGradientBrush
            {
                GradientStops =
                {
                    new GradientStop
                    {
                        Color = session is not null ? Color.FromArgb(110, 251, 146, 60) : Color.FromArgb(100, 34, 211, 238),
                        Offset = 0.0,
                    },
                    new GradientStop { Color = Color.FromArgb(0, 34, 211, 238), Offset = 1.0 },
                },
            },
        });

        if (session is not null)
        {
            previewGrid.Children.Add(new Border { Background = new SolidColorBrush(Color.FromArgb(72, 0, 0, 0)) });

            var centerOverlay = new StackPanel
            {
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
                Spacing = 12,
            };
            centerOverlay.Children.Add(new FontIcon
            {
                Glyph = "\uE7F4",
                FontSize = 40,
                Foreground = new SolidColorBrush(Color.FromArgb(235, 255, 255, 255)),
                HorizontalAlignment = HorizontalAlignment.Center,
            });
            centerOverlay.Children.Add(new TextBlock
            {
                Text = "已建立远程连接",
                FontSize = 15,
                FontWeight = FontWeights.Medium,
                Foreground = new SolidColorBrush(Color.FromArgb(235, 255, 255, 255)),
                HorizontalAlignment = HorizontalAlignment.Center,
            });
            var showWinBtn = new Button
            {
                Content = "显示远控窗口",
                FontSize = 13.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = new SolidColorBrush(Colors.White),
                Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
                CornerRadius = new CornerRadius(9),
                Padding = new Thickness(20, 9, 20, 9),
                HorizontalAlignment = HorizontalAlignment.Center,
            };
            // Opens or brings to front the REAL Zero-Copy D3D11 StreamSessionWindow!
            showWinBtn.Click += (_, _) => OpenOrActivateStreamWindow(session);
            centerOverlay.Children.Add(showWinBtn);
            previewGrid.Children.Add(centerOverlay);
        }
        else
        {
            var bottomBar = new Border
            {
                VerticalAlignment = VerticalAlignment.Bottom,
                Padding = new Thickness(20),
                Background = new LinearGradientBrush
                {
                    StartPoint = new Windows.Foundation.Point(0, 0),
                    EndPoint = new Windows.Foundation.Point(0, 1),
                    GradientStops =
                    {
                        new GradientStop { Color = Color.FromArgb(0, 0, 0, 0), Offset = 0 },
                        new GradientStop { Color = Color.FromArgb(115, 0, 0, 0), Offset = 1 },
                    },
                },
            };
            var bGrid = new Grid();
            bGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            bGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var metaStack = new StackPanel { Spacing = 4 };
            metaStack.Children.Add(new TextBlock
            {
                Text = device.DisplayName,
                FontSize = 18,
                FontWeight = FontWeights.Bold,
                Foreground = new SolidColorBrush(Colors.White),
            });
            metaStack.Children.Add(new TextBlock
            {
                Text = $"{device.PlatformDisplayName} · {device.ResolutionHint}",
                FontSize = 12.5,
                FontWeight = FontWeights.Medium,
                Foreground = new SolidColorBrush(Color.FromArgb(215, 255, 255, 255)),
            });
            Grid.SetColumn(metaStack, 0);
            bGrid.Children.Add(metaStack);

            var btnContent = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 7 };
            btnContent.Children.Add(new FontIcon { Glyph = "\uE768", FontSize = 11, Foreground = new SolidColorBrush(Colors.White) });
            btnContent.Children.Add(new TextBlock { Text = "进入远控", FontSize = 13.5, FontWeight = FontWeights.SemiBold, Foreground = new SolidColorBrush(Colors.White) });

            var connectBtn = new Button
            {
                Content = btnContent,
                Background = new SolidColorBrush(device.IsOnline
                    ? Color.FromArgb(255, 10, 132, 255)
                    : Color.FromArgb(255, 113, 113, 122)),
                IsEnabled = device.IsOnline,
                CornerRadius = new CornerRadius(9),
                Padding = new Thickness(18, 9, 18, 9),
                VerticalAlignment = VerticalAlignment.Center,
            };
            connectBtn.Click += (_, _) => LaunchSession(device, viewOnly: false);
            Grid.SetColumn(connectBtn, 1);
            bGrid.Children.Add(connectBtn);

            bottomBar.Child = bGrid;
            previewGrid.Children.Add(bottomBar);
        }

        heroStack.Children.Add(previewGrid);

        // Integrated Bottom Action Bar
        var actionBar = new Grid
        {
            Height = 48,
            Background = new SolidColorBrush(Color.FromArgb(255, 28, 28, 30)),
            BorderBrush = new SolidColorBrush(Color.FromArgb(28, 255, 255, 255)),
            BorderThickness = new Thickness(0, 1, 0, 0),
        };
        for (int i = 0; i < 4; i++)
        {
            actionBar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        }
        actionBar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(52) });

        actionBar.Children.Add(CreateActionBarCell(0, "\uE8B7", "文件传输", () =>
            _ = ShowInfoDialogAsync("文件传输", "延迟物化文件传输（Sidecar）将在 M2 接入，当前 M1 聚焦零拷贝低延迟画面与 QUIC 中转。")));
        actionBar.Children.Add(CreateActionBarCell(1, "\uE768", "观看模式", () => LaunchSession(device, viewOnly: true)));
        actionBar.Children.Add(CreateActionBarCell(2, "\uE756", "终端", () =>
            _ = ShowInfoDialogAsync("远程终端", "远程终端（含 KFR_IN_MUX=1 防套娃）将在 M2 接入。")));
        actionBar.Children.Add(CreateActionBarCell(3, "\uE968", "端口映射", () =>
            _ = ShowInfoDialogAsync("端口映射", "QUIC 可靠流端口映射将在 M2 接入。")));

        var quickParamsBtn = new Button
        {
            Content = new FontIcon { Glyph = "\uF0E2", FontSize = 14, Foreground = new SolidColorBrush(Color.FromArgb(200, 228, 228, 231)) },
            Background = new SolidColorBrush(Colors.Transparent),
            BorderThickness = new Thickness(0),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            Flyout = CreateQuickParamsFlyout(),
        };
        Grid.SetColumn(quickParamsBtn, 4);
        actionBar.Children.Add(quickParamsBtn);

        heroStack.Children.Add(actionBar);
        heroCard.Child = heroStack;
        root.Children.Add(heroCard);

        // Secondary Info Card (1:1 macOS "连接信息" card)
        var infoCard = new Border
        {
            CornerRadius = new CornerRadius(12),
            Background = new SolidColorBrush(Color.FromArgb(180, 32, 32, 34)),
            BorderBrush = new SolidColorBrush(Color.FromArgb(22, 255, 255, 255)),
            BorderThickness = new Thickness(1),
            Padding = new Thickness(18, 14, 18, 14),
        };
        var infoGrid = new Grid();
        infoGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        infoGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var leftMeta = new StackPanel { Spacing = 3 };
        leftMeta.Children.Add(new TextBlock
        {
            Text = "连接信息",
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 244, 244, 245)),
        });
        leftMeta.Children.Add(new TextBlock
        {
            Text = $"{device.RouteShortLabel} · {device.ResolutionHint} · {_settings.CodecDisplayName} {_settings.TargetFps} FPS · kfr_core.dll ABI v{_rustCore.CoreAbiVersion} ({_rustSessionSnapshot.State})",
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
        });
        Grid.SetColumn(leftMeta, 0);
        infoGrid.Children.Add(leftMeta);

        var rightMeta = new TextBlock
        {
            Text = _syncStatus,
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(rightMeta, 1);
        infoGrid.Children.Add(rightMeta);

        infoCard.Child = infoGrid;
        root.Children.Add(infoCard);

        return root;
    }

    private UIElement CreateActionBarCell(int col, string glyph, string title, Action onClick)
    {
        var panel = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 7,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        panel.Children.Add(new FontIcon { Glyph = glyph, FontSize = 13.5, Foreground = new SolidColorBrush(Color.FromArgb(220, 228, 228, 231)) });
        panel.Children.Add(new TextBlock { Text = title, FontSize = 13, FontWeight = FontWeights.Medium, Foreground = new SolidColorBrush(Color.FromArgb(220, 228, 228, 231)) });

        var btn = new Button
        {
            Content = panel,
            Background = new SolidColorBrush(Colors.Transparent),
            BorderThickness = new Thickness(0, 0, 1, 0),
            BorderBrush = new SolidColorBrush(Color.FromArgb(22, 255, 255, 255)),
            CornerRadius = new CornerRadius(0),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        btn.Click += (_, _) => onClick();
        Grid.SetColumn(btn, col);
        return btn;
    }

    private Flyout CreateQuickParamsFlyout()
    {
        var panel = new StackPanel { Spacing = 12, Width = 260 };
        panel.Children.Add(new TextBlock { Text = "快捷采集参数", FontSize = 14, FontWeight = FontWeights.SemiBold });

        var codecBox = new ComboBox { Header = "编码", HorizontalAlignment = HorizontalAlignment.Stretch };
        codecBox.Items.Add("H.264");
        codecBox.Items.Add("HEVC");
        codecBox.Items.Add("AV1");
        codecBox.SelectedIndex = (int)_settings.Codec;
        codecBox.SelectionChanged += (_, _) =>
        {
            if (codecBox.SelectedIndex >= 0)
            {
                _settings.Codec = (VideoCodec)codecBox.SelectedIndex;
                _rustCore.UpdateCaptureSettings(_settings, _gpuReport.PrimaryDisplay.Width, _gpuReport.PrimaryDisplay.Height);
                RenderStage();
            }
        };
        panel.Children.Add(codecBox);

        var fpsBox = new ComboBox { Header = "帧率", HorizontalAlignment = HorizontalAlignment.Stretch };
        int[] rates = [60, 120, 144];
        foreach (int r in rates) fpsBox.Items.Add($"{r} FPS");
        fpsBox.SelectedIndex = Array.IndexOf(rates, _settings.TargetFps);
        fpsBox.SelectionChanged += (_, _) =>
        {
            if (fpsBox.SelectedIndex >= 0)
            {
                _settings.TargetFps = rates[fpsBox.SelectedIndex];
                _rustCore.UpdateCaptureSettings(_settings, _gpuReport.PrimaryDisplay.Width, _gpuReport.PrimaryDisplay.Height);
                RenderStage();
            }
        };
        panel.Children.Add(fpsBox);

        var bitrateSlider = new Slider
        {
            Header = $"码率 ({_settings.BitrateMbps}M)",
            Minimum = 4,
            Maximum = 80,
            StepFrequency = 2,
            Value = _settings.BitrateMbps,
        };
        bitrateSlider.ValueChanged += (_, e) =>
        {
            _settings.BitrateKbps = (int)e.NewValue * 1000;
            _rustCore.UpdateCaptureSettings(_settings, _gpuReport.PrimaryDisplay.Width, _gpuReport.PrimaryDisplay.Height);
            bitrateSlider.Header = $"码率 ({_settings.BitrateMbps}M)";
        };
        panel.Children.Add(bitrateSlider);

        return new Flyout { Content = panel };
    }

    // MARK: - Intel Arc GPU Hardware Diagnostics Stage

    private UIElement BuildGpuDiagnosticsStage()
    {
        var root = new StackPanel { Spacing = 16 };

        var topRow = new Grid();
        topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var subtitle = new TextBlock
        {
            Text = $"DXGI 1.6 · D3D11 · D3D11VA 解码 · QSV 编码 · DirectFlip 实测（{_gpuReport.TestedAt:HH:mm:ss}）",
            FontSize = 12.5,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(subtitle, 0);
        topRow.Children.Add(subtitle);

        var retestBtn = new Button
        {
            Content = "重新检测",
            Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
            Foreground = new SolidColorBrush(Colors.White),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(14, 7, 14, 7),
        };
        retestBtn.Click += (_, _) =>
        {
            _gpuReport = IntelGpuDiagnostics.Run();
            _rustPolicyVerdict = _rustCore.EvaluateGpuPolicy("client", "windows", _gpuReport.PrimaryGpu?.Description ?? "");
            RenderStage();
        };
        Grid.SetColumn(retestBtn, 1);
        topRow.Children.Add(retestBtn);
        root.Children.Add(topRow);

        var verdictBanner = new Border
        {
            CornerRadius = new CornerRadius(11),
            Background = new SolidColorBrush(Color.FromArgb(30, 34, 197, 94)),
            BorderBrush = new SolidColorBrush(Color.FromArgb(80, 34, 197, 94)),
            BorderThickness = new Thickness(1),
            Padding = new Thickness(16, 12, 16, 12),
            Child = new TextBlock
            {
                Text = _gpuReport.PolicyVerdict,
                FontSize = 13,
                FontWeight = FontWeights.SemiBold,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 134, 239, 172)),
                TextWrapping = TextWrapping.Wrap,
            },
        };
        root.Children.Add(verdictBanner);

        var d3dCard = CreateSectionCard("D3D11 与 DirectFlip 呈现链路");
        var d3dPanel = (StackPanel)d3dCard.Child;
        d3dPanel.Children.Add(CreateKeyValueRow("主显卡适配器", _gpuReport.PrimaryGpu?.Description ?? "未检测到"));
        d3dPanel.Children.Add(CreateKeyValueRow("当前显示模式", _gpuReport.PrimaryDisplay.DisplayLabel));
        d3dPanel.Children.Add(CreateKeyValueRow("厂商 / 设备 ID", _gpuReport.PrimaryGpu is { } g ? $"{g.VendorName} (0x{g.VendorId:X4} / 0x{g.DeviceId:X4})" : "N/A"));
        d3dPanel.Children.Add(CreateKeyValueRow("独立显存 (VRAM)", _gpuReport.PrimaryGpu is { } g2 ? $"{g2.DedicatedVramGb:F2} GB" : "N/A"));
        d3dPanel.Children.Add(CreateKeyValueRow("D3D11 硬件设备", _gpuReport.D3D11HardwareDeviceOk ? $"通过 ({_gpuReport.D3D11FeatureLevel})" : $"失败 ({_gpuReport.ErrorMessage})"));
        d3dPanel.Children.Add(CreateKeyValueRow("DXGI Allow Tearing (DirectFlip)", _gpuReport.AllowTearingDirectFlipReady ? "支持（可启用零拷贝 Independent Flip）" : "未支持"));
        d3dPanel.Children.Add(CreateKeyValueRow("D3D11VA 解码配置总数", $"{_gpuReport.D3D11VideoDecoderProfileCount} 个硬件解码 Profile"));
        d3dPanel.Children.Add(CreateKeyValueRow("共享 Rust 核心 (kfr_core.dll)", $"ABI v{_rustCore.CoreAbiVersion} · StreamAPI={(_rustCore.StreamApiReady ? "已就绪" : "未就绪")} · MTU L1={_rustCore.LanPacketSizeBytes}B / L2={_rustCore.RelayPacketSizeBytes}B"));
        d3dPanel.Children.Add(CreateKeyValueRow("Rust 策略引擎匹配规则", $"{_rustPolicyVerdict.MatchedRuleId ?? "DefaultProfile"} (Max {_rustPolicyVerdict.MaxFps} FPS) — {_rustPolicyVerdict.Note}"));
        root.Children.Add(d3dCard);

        var codecCard = CreateSectionCard("硬件编解码能力矩阵 (Media Foundation QSV 编码 + D3D11VA 解码)");
        var codecPanel = (StackPanel)codecCard.Child;
        foreach (var c in _gpuReport.Codecs)
        {
            codecPanel.Children.Add(CreateKeyValueRow(
                c.CodecName,
                $"编码: {(c.HardwareEncode ? "✓ " + c.EncoderName : "✗ 不支持")}\n解码: {(c.HardwareDecode ? "✓ " + c.DecoderName : "✗ 不支持")}"));
        }
        root.Children.Add(codecCard);

        return root;
    }

    // MARK: - All Devices / Remote Assist / Settings Stages

    private UIElement BuildAllDevicesStage()
    {
        var root = new StackPanel { Spacing = 14 };
        foreach (var device in AllDevices)
        {
            var card = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = new SolidColorBrush(Color.FromArgb(255, 32, 32, 34)),
                BorderBrush = new SolidColorBrush(Color.FromArgb(24, 255, 255, 255)),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(16, 12, 16, 12),
            };
            var grid = new Grid();
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var info = new StackPanel { Spacing = 3 };
            info.Children.Add(new TextBlock
            {
                Text = $"{device.DisplayName}  {(device.IsOnline ? "● 在线" : "○ 离线")}",
                FontSize = 14,
                FontWeight = FontWeights.SemiBold,
            });
            info.Children.Add(new TextBlock
            {
                Text = $"{device.PlatformDisplayName} · {device.RouteShortLabel} · {device.ResolutionHint}",
                FontSize = 12,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            });
            Grid.SetColumn(info, 0);
            grid.Children.Add(info);

            var btnRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center };
            var connectBtn = new Button
            {
                Content = "进入远控",
                Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
                Foreground = new SolidColorBrush(Colors.White),
                CornerRadius = new CornerRadius(7),
                IsEnabled = device.IsOnline,
            };
            connectBtn.Click += (_, _) => LaunchSession(device, viewOnly: false);

            var openBtn = new Button
            {
                Content = "详情",
                CornerRadius = new CornerRadius(7),
            };
            openBtn.Click += (_, _) =>
            {
                _selectedDeviceId = device.Id;
                _stageMode = StageMode.DeviceDetail;
                RebuildSidebar();
                RenderStage();
            };
            btnRow.Children.Add(openBtn);
            btnRow.Children.Add(connectBtn);
            Grid.SetColumn(btnRow, 1);
            grid.Children.Add(btnRow);

            card.Child = grid;
            root.Children.Add(card);
        }
        return root;
    }

    private UIElement BuildRemoteAssistStage()
    {
        var root = new StackPanel { Spacing = 16 };
        var card = CreateSectionCard("局域网直连（LAN Direct IP）");
        var panel = (StackPanel)card.Child;
        panel.Children.Add(new TextBlock
        {
            Text = "无需公网服务器，直接通过 TLS 1.3 SPKI TOFU + 6 位口令连接局域网内的 Windows / macOS 被控端（默认端口 :52888）。",
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            TextWrapping = TextWrapping.Wrap,
        });
        var hostBox = new TextBox { Header = "主机地址", Text = "127.0.0.1:52888" };
        var codeBox = new TextBox { Header = "6 位口令", PlaceholderText = "例如 482910", Width = 180, HorizontalAlignment = HorizontalAlignment.Left };
        panel.Children.Add(hostBox);
        panel.Children.Add(codeBox);
        var btn = new Button
        {
            Content = "发起直连",
            Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
            Foreground = new SolidColorBrush(Colors.White),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(18, 8, 18, 8),
        };
        btn.Click += async (_, _) =>
        {
            await ShowInfoDialogAsync("局域网直连", "LAN Direct IP (:52888) 引导将在 M2 接入，当前 M1 先通过本机零拷贝环回与 kfr-server 完成设备发现与中转。");
        };
        panel.Children.Add(btn);
        root.Children.Add(card);
        return root;
    }

    private UIElement BuildSettingsStage()
    {
        var root = new StackPanel { Spacing = 16 };

        var card = CreateSectionCard("kfr-server 信令与中转服务");
        var panel = (StackPanel)card.Child;

        var urlBox = new TextBox { Header = "kfr-server 地址", Text = _settings.ServerUrl, PlaceholderText = "http://127.0.0.1:4432" };
        urlBox.TextChanged += (_, _) => _settings.ServerUrl = urlBox.Text;
        panel.Children.Add(urlBox);

        var uidBox = new TextBox { Header = "用户 ID（用于拉取自有设备与好友共享设备）", Text = _serverUserId, PlaceholderText = "例如 user-alice" };
        uidBox.TextChanged += (_, _) => _serverUserId = uidBox.Text;
        panel.Children.Add(uidBox);

        var tokenBox = new PasswordBox { Header = "Operator Admin Token（可选）", Password = _serverAdminToken, PlaceholderText = "Bearer Token" };
        tokenBox.PasswordChanged += (_, _) => _serverAdminToken = tokenBox.Password;
        panel.Children.Add(tokenBox);

        var syncRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        var syncBtn = new Button
        {
            Content = _isSyncing ? "同步中…" : "保存并同步设备",
            IsEnabled = !_isSyncing,
            Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
            Foreground = new SolidColorBrush(Colors.White),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(16, 7, 16, 7),
        };
        syncBtn.Click += async (_, _) => await SyncFromServerAsync();
        syncRow.Children.Add(syncBtn);
        syncRow.Children.Add(new TextBlock
        {
            Text = _syncStatus,
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            VerticalAlignment = VerticalAlignment.Center,
        });
        panel.Children.Add(syncRow);
        root.Children.Add(card);

        var gpuCard = CreateSectionCard("本机硬件加速摘要");
        var gpuPanel = (StackPanel)gpuCard.Child;
        gpuPanel.Children.Add(CreateKeyValueRow("主显卡", _gpuReport.PrimaryGpu?.Description ?? "未知"));
        gpuPanel.Children.Add(CreateKeyValueRow("显示模式", _gpuReport.PrimaryDisplay.DisplayLabel));
        gpuPanel.Children.Add(CreateKeyValueRow("DirectFlip Tearing", _gpuReport.AllowTearingDirectFlipReady ? "支持" : "未支持"));
        gpuPanel.Children.Add(CreateKeyValueRow("D3D11VA 解码配置", $"{_gpuReport.D3D11VideoDecoderProfileCount} 项"));
        var openDiagBtn = new Button { Content = "打开完整 Intel 显卡诊断", CornerRadius = new CornerRadius(7) };
        openDiagBtn.Click += (_, _) => { _stageMode = StageMode.GpuDiagnostics; RebuildSidebar(); RenderStage(); };
        gpuPanel.Children.Add(openDiagBtn);
        root.Children.Add(gpuCard);

        return root;
    }

    // MARK: - Session Lifecycle (Real Zero-Copy D3D11 Window)

    private void LaunchSession(DeviceItem device, bool viewOnly)
    {
        if (!device.IsOnline) return;

        if (!_activeSessions.TryGetValue(device.Id, out var session))
        {
            string sid = $"sess-{Guid.NewGuid():N}";
            _rustSessionSnapshot = _rustCore.BeginLocalSession(
                device.Id,
                sid,
                device.Route,
                _settings,
                _gpuReport.PrimaryDisplay.Width,
                _gpuReport.PrimaryDisplay.Height);

            session = new ActiveStreamSession
            {
                Id = sid,
                Device = device,
                Settings = _settings,
                EffectivePermission = viewOnly ? SharePermission.ViewOnly : SharePermission.Control,
                NegotiatedRoute = device.Route,
            };
            _activeSessions[device.Id] = session;
        }

        _selectedDeviceId = device.Id;
        _stageMode = StageMode.DeviceDetail;
        RebuildSidebar();
        RenderStage();

        OpenOrActivateStreamWindow(session);
    }

    private void OpenOrActivateStreamWindow(ActiveStreamSession session)
    {
        if (_openStreamWindows.TryGetValue(session.Device.Id, out var existing))
        {
            existing.Activate();
            return;
        }

        var streamWindow = new StreamSessionWindow(
            session,
            _gpuReport.AllowTearingDirectFlipReady,
            _ =>
            {
                DispatcherQueue.TryEnqueue(() =>
                {
                    _openStreamWindows.Remove(session.Device.Id);
                    _activeSessions.Remove(session.Device.Id);
                    _rustCore.Disconnect();
                    _rustSessionSnapshot = _rustCore.GetSnapshot();
                    RebuildSidebar();
                    RenderStage();
                });
            });

        _openStreamWindows[session.Device.Id] = streamWindow;
        streamWindow.Activate();
    }

    private void DisconnectDevice(string deviceId)
    {
        if (_openStreamWindows.TryGetValue(deviceId, out var win))
        {
            _openStreamWindows.Remove(deviceId);
            win.Close();
        }
        _activeSessions.Remove(deviceId);
        _rustCore.Disconnect();
        _rustSessionSnapshot = _rustCore.GetSnapshot();
        RebuildSidebar();
        RenderStage();
    }

    private async Task SyncFromServerAsync()
    {
        string uid = _serverUserId.Trim();
        if (string.IsNullOrEmpty(uid))
        {
            await ShowInfoDialogAsync("提示", "请先在「设置」中填写用户 ID 后再同步服务端设备。");
            return;
        }

        _isSyncing = true;
        RenderStage();
        try
        {
            var (owned, shared) = await _bridge.SyncFromServerAsync(
                _settings.ServerUrl,
                uid,
                string.IsNullOrWhiteSpace(_serverAdminToken) ? null : _serverAdminToken);

            if (owned.Count > 0)
            {
                _ownedDevices.Clear();
                _ownedDevices.AddRange(owned);
            }
            _sharedDevices.Clear();
            _sharedDevices.AddRange(shared);
            _syncStatus = $"已同步 {_ownedDevices.Count} 台自有 / {_sharedDevices.Count} 台共享设备";
            if (SelectedDevice is null && _ownedDevices.Count > 0)
            {
                _selectedDeviceId = _ownedDevices[0].Id;
            }
        }
        catch (Exception ex)
        {
            _syncStatus = "同步失败";
            await ShowInfoDialogAsync("同步失败", ex.Message);
        }
        finally
        {
            _isSyncing = false;
            RebuildSidebar();
            RenderStage();
        }
    }

    // MARK: - Helpers & Event Handlers

    private static Border CreateSectionCard(string title)
    {
        var panel = new StackPanel { Spacing = 10 };
        panel.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 244, 244, 245)),
        });

        return new Border
        {
            CornerRadius = new CornerRadius(12),
            Background = new SolidColorBrush(Color.FromArgb(255, 32, 32, 34)),
            BorderBrush = new SolidColorBrush(Color.FromArgb(24, 255, 255, 255)),
            BorderThickness = new Thickness(1),
            Padding = new Thickness(18, 14, 18, 14),
            Child = panel,
        };
    }

    private static Grid CreateKeyValueRow(string key, string value)
    {
        var g = new Grid();
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(210) });
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var k = new TextBlock
        {
            Text = key,
            FontSize = 13,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
        };
        var v = new TextBlock
        {
            Text = value,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 244, 244, 245)),
            TextWrapping = TextWrapping.Wrap,
        };
        Grid.SetColumn(k, 0);
        Grid.SetColumn(v, 1);
        g.Children.Add(k);
        g.Children.Add(v);
        return g;
    }

    private async Task ShowInfoDialogAsync(string title, string content)
    {
        var dialog = new ContentDialog
        {
            Title = title,
            Content = content,
            CloseButtonText = "好",
            RequestedTheme = ElementTheme.Dark,
            XamlRoot = Content.XamlRoot,
        };
        await dialog.ShowAsync();
    }

    private void OnToggleOwnedSection(object sender, RoutedEventArgs e) { _ownedExpanded = !_ownedExpanded; RebuildSidebar(); }
    private void OnToggleSharedSection(object sender, RoutedEventArgs e) { _sharedExpanded = !_sharedExpanded; RebuildSidebar(); }
    private void OnToggleAssistSection(object sender, RoutedEventArgs e) { _assistExpanded = !_assistExpanded; RebuildSidebar(); }
    private void OnAllDevicesClick(object sender, RoutedEventArgs e) { _stageMode = StageMode.AllDevices; RebuildSidebar(); RenderStage(); }
    private async void OnSyncClick(object sender, RoutedEventArgs e) => await SyncFromServerAsync();
    private void OnGpuDiagnosticsClick(object sender, RoutedEventArgs e)
    {
        _gpuReport = IntelGpuDiagnostics.Run();
        _rustPolicyVerdict = _rustCore.EvaluateGpuPolicy("client", "windows", _gpuReport.PrimaryGpu?.Description ?? "");
        _stageMode = StageMode.GpuDiagnostics;
        RebuildSidebar();
        RenderStage();
    }
    private void OnSettingsClick(object sender, RoutedEventArgs e) { _stageMode = StageMode.Settings; RebuildSidebar(); RenderStage(); }
}
