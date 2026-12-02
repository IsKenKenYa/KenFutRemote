// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Faithful WinUI 3 port of apps/macos MainSidebarView + M2 Remote Assist (:52888 LAN Direct IP),
// 5-tab Settings (with opt-in Diagnostics & Redacted Bundle Export), and Zero-Copy DXGI/D3D11 loopback.

using System.Diagnostics;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Media;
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
        AddDirectDevice,
        AllDevices,
        GpuDiagnostics,
        RemoteAssist,
        Settings,
    }

    private enum SettingsTab
    {
        General,
        Hardware,
        Stream,
        Network,
        Diagnostics,
    }

    private enum AssistPasscodePolicy
    {
        TemporaryOnly,
        CustomOnly,
        Both,
    }

    private enum AssistConnectMode
    {
        PartnerId,
        LanDirect,
    }

    private readonly LocalKfrCoreBridge _bridge = new();
    private readonly RustCoreControllerClient _rustCore = new();
    private readonly LanDirectClient _lanDirect = new();
    private readonly DaemonIpcClient _daemonIpc = new();
    private readonly WindowsRemoteMediaHost _mediaHost;
    private readonly AccountAuthClient _accountAuth = new();
    private readonly WindowsDiagnosticsManager _diagnostics = new();
    private readonly WindowsPermissionsManager _permissions = new();
    private readonly WindowsPreferencesStore _prefs = new();
    private bool _firstRunCheckDispatched;

    private readonly List<DeviceItem> _ownedDevices;
    private readonly List<DeviceItem> _sharedDevices = [];
    private readonly StreamSettings _settings = new()
    {
        Codec = VideoCodec.Av1,
        TargetFps = 120,
        BitrateKbps = 24_000,
        ServerUrl = "http://127.0.0.1:4432",
    };
    private readonly Dictionary<string, ActiveStreamSession> _activeSessions = new();
    private readonly Dictionary<string, StreamSessionWindow> _openStreamWindows = new();

    private StageMode _stageMode = StageMode.DeviceDetail;
    private SettingsTab _settingsTab = SettingsTab.General;
    private string? _selectedDeviceId;
    private GpuDiagnosticReport _gpuReport;
    private RustPolicyVerdictDto _rustClientPolicyVerdict;
    private RustPolicyVerdictDto _rustHostPolicyVerdict;
    private RustSessionSnapshotDto _rustSessionSnapshot;

    private string _serverUserId = "";
    private string _serverAdminToken = "";
    private string _loginUsername = "";
    private string _loginPassword = "";
    private string _loginInviteCode = "";
    private bool _isAuthBusy;
    private string _syncStatus = "本机模式（未连接信令服务器）";
    private bool _isSyncing;

    // Live kfrd :52888 IPC status (Milestone A)
    private DaemonIpcStatusDto? _daemonStatus;
    private string? _daemonSyncedPasscode;
    private string? _daemonStartupError;
    private string? _mediaHostCertMismatchError;
    private bool _isDaemonStarting;

    // Direct Device add form (LAN / Mesh / Public IPv4·IPv6 — separated from Remote Assist)
    private string _directDeviceAlias = "";

    // Remote Assist state (matching apps/macos RemoteAssistView.swift)
    private AssistPasscodePolicy _passcodePolicy = AssistPasscodePolicy.Both;
    private string _localAssistId;
    private string _temporaryAssistCode = LanDirectClient.GenerateSixDigitCode();
    private string _customAssistCode;
    private bool _showCodePlaintext = true;
    private bool _copiedAssistToast;
    private AssistConnectMode _assistConnectMode = AssistConnectMode.LanDirect;
    private string _partnerDeviceId = "";
    private string _partnerPasscode = "";
    private string _lanTargetAddress = "127.0.0.1:52888";
    private string _lanPasscode = "";
    private bool _isLanConnecting;
    private (bool IsError, string Title, string Detail)? _assistStatusBanner;
    private (string Endpoint, LanBootstrapResponseDto Response)? _lastVerifiedLan;

    private bool _ownedExpanded = true;
    private bool _sharedExpanded = true;
    private bool _assistExpanded = true;

    public MainWindow()
    {
        InitializeComponent();

        ExtendsContentIntoTitleBar = true;
        SetTitleBar(HeaderDragSpacer);

        var appWindow = AppWindow;
        appWindow.Resize(new SizeInt32(1080, 700));
        string icoPath = System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (File.Exists(icoPath))
        {
            appWindow.SetIcon(icoPath);
        }
        string svgPath = System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "logo.svg");
        if (File.Exists(svgPath))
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

        (_localAssistId, _customAssistCode) = _lanDirect.LoadOrCreateAssistPrefs();

        // Restore persisted user preferences (language, stream settings, passcode policy, saved LAN devices)
        AppStrings.CurrentLanguage = _prefs.Data.Language;
        _settings.Codec = Enum.IsDefined(typeof(VideoCodec), _prefs.Data.CodecIndex)
            ? (VideoCodec)_prefs.Data.CodecIndex
            : VideoCodec.Hevc;
        _settings.TargetFps = Math.Clamp(_prefs.Data.TargetFps, 30, 240);
        _settings.BitrateKbps = Math.Clamp(_prefs.Data.BitrateKbps, 4_000, 500_000);
        if (!string.IsNullOrWhiteSpace(_prefs.Data.ServerUrl))
        {
            _settings.ServerUrl = _prefs.Data.ServerUrl;
        }
        _passcodePolicy = Enum.IsDefined(typeof(AssistPasscodePolicy), _prefs.Data.PasscodePolicyIndex)
            ? (AssistPasscodePolicy)_prefs.Data.PasscodePolicyIndex
            : AssistPasscodePolicy.Both;
        if (!string.IsNullOrWhiteSpace(_prefs.Data.LastLanTargetAddress))
        {
            _lanTargetAddress = _prefs.Data.LastLanTargetAddress;
        }
        _syncStatus = AppStrings.T("status.local_mode");

        _mediaHost = new WindowsRemoteMediaHost(_daemonIpc, msg =>
            _diagnostics.Log("INFO", "media_host", msg, _rustCore));

        // Run live DXGI / D3D11 / D3D11VA / Media Foundation diagnostics + evaluate shared Rust policy engine
        _gpuReport = IntelGpuDiagnostics.Run();
        string gpuName = _gpuReport.PrimaryGpu?.Description ?? "";
        _rustClientPolicyVerdict = _rustCore.EvaluateGpuPolicy("client", "windows", gpuName);
        _rustHostPolicyVerdict = _rustCore.EvaluateGpuPolicy("host", "windows", gpuName);
        _rustSessionSnapshot = _rustCore.GetSnapshot();
        _diagnostics.RefreshHardwareProfile(_gpuReport, _rustCore);

        _ownedDevices =
        [
            new DeviceItem
            {
                Id = "local-this-windows",
                DisplayName = Environment.MachineName,
                Platform = DevicePlatform.Windows,
                IsOnline = true,
                Route = ConnectionRoute.L1DirectUdp,
                ObservedAddress = "127.0.0.1:47989",
                ResolutionHint = _gpuReport.PrimaryDisplay.DisplayLabel,
                GpuHint = string.IsNullOrEmpty(gpuName) ? "Hardware GPU" : gpuName,
            },
        ];
        _ownedDevices.AddRange(_prefs.RestoreLanDevices());

        // Auto-migrate any previously trusted hosts from lan-direct-pins.json that aren't in app-preferences.json yet
        foreach (var (endpointKey, pinHex) in _lanDirect.ListAllStoredPins())
        {
            string hostIp = LanDirectClient.ExtractHostPart(endpointKey);
            if (string.IsNullOrWhiteSpace(hostIp)) continue;
            string devId = $"lan-{hostIp}-52889";
            if (_ownedDevices.Any(d => string.Equals(d.Id, devId, StringComparison.Ordinal))) continue;

            var migrated = new DeviceItem
            {
                Id = devId,
                DisplayName = hostIp,
                Platform = DevicePlatform.Macos,
                IsOnline = true,
                Route = ConnectionRoute.L1DirectUdp,
                ObservedAddress = $"{hostIp}:52889",
                LanDirectSpkiPin = pinHex,
                LanDirectSessionId = null,
                ResolutionHint = AppStrings.T("stage.lan_ready_hint"),
            };
            _ownedDevices.Add(migrated);
            _prefs.UpsertLanDevice(migrated, hostIp, pinHex);
        }

        _selectedDeviceId = _ownedDevices[0].Id;

        Closed += (_, _) =>
        {
            foreach (var win in _openStreamWindows.Values.ToList())
            {
                win.Close();
            }
            _openStreamWindows.Clear();
            _mediaHost.Dispose();
            _daemonIpc.Dispose();
            _rustCore.Dispose();
        };

        if (_accountAuth.CurrentSession is { } saved)
        {
            _settings.ServerUrl = saved.ServerUrl;
            _syncStatus = AppStrings.IsEnglish
                ? $"Signed in: {saved.User.Username}"
                : $"已登录账号：{saved.User.Username}";
        }

        RebuildSidebar();
        RenderStage();

        // Milestone A: Automatically ensure local kfrd.exe :52888 listener + Named Pipe IPC is live
        _ = EnsureHostDaemonListeningAsync();

        // First-run guided permission & firewall onboarding (once XamlRoot is loaded)
        if (Content is FrameworkElement rootFe)
        {
            rootFe.Loaded += async (_, _) =>
            {
                if (_firstRunCheckDispatched) return;
                _firstRunCheckDispatched = true;
                await MaybePromptFirstRunPermissionsAsync();
            };
        }
    }

    private IEnumerable<DeviceItem> AllDevices => _ownedDevices.Concat(_sharedDevices);

    private DeviceItem? SelectedDevice =>
        _selectedDeviceId is null ? null : AllDevices.FirstOrDefault(d => d.Id == _selectedDeviceId);

    // MARK: - Left Sidebar (mirrors MainSidebarView.swift)

    private void RebuildSidebar()
    {
        OwnedSectionTitle.Text = AppStrings.T("nav.my_devices");
        SharedSectionTitle.Text = AppStrings.T("nav.shared_devices");
        AssistSectionTitle.Text = AppStrings.T("nav.remote_assist");

        OwnedDevicesPanel.Children.Clear();
        OwnedDevicesPanel.Visibility = _ownedExpanded ? Visibility.Visible : Visibility.Collapsed;
        OwnedChevron.Glyph = _ownedExpanded ? "\uE70E" : "\uE70D";

        foreach (var device in _ownedDevices)
        {
            OwnedDevicesPanel.Children.Add(CreateDeviceSidebarRow(device));
        }
        OwnedDevicesPanel.Children.Add(CreateSidebarActionRow(
            AppStrings.T("nav.add_direct"),
            "\uE710",
            Color.FromArgb(255, 34, 197, 94),
            _stageMode == StageMode.AddDirectDevice,
            () => { _stageMode = StageMode.AddDirectDevice; RebuildSidebar(); RenderStage(); }));
        OwnedDevicesPanel.Children.Add(CreateSidebarActionRow(
            AppStrings.T("nav.all_devices"),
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
                Text = AppStrings.T("nav.no_shared"),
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
            AppStrings.T("nav.start_assist"),
            "\uE710",
            Color.FromArgb(255, 59, 130, 246),
            _stageMode == StageMode.RemoteAssist,
            () => { _stageMode = StageMode.RemoteAssist; RebuildSidebar(); RenderStage(); }));

        AssistPanel.Children.Add(CreateSidebarActionRow(
            AppStrings.T("nav.settings"),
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
                Text = device.IsOnline ? AppStrings.T("status.online") : AppStrings.T("status.offline"),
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
            var itemControl = new MenuFlyoutItem { Text = AppStrings.T("action.enter_control") };
            itemControl.Click += async (_, _) => await LaunchSessionAsync(device, viewOnly: false);
            var itemView = new MenuFlyoutItem { Text = AppStrings.T("action.watch_mode") };
            itemView.Click += async (_, _) => await LaunchSessionAsync(device, viewOnly: true);
            var itemCopy = new MenuFlyoutItem { Text = AppStrings.T("action.copy_id") };
            itemCopy.Click += (_, _) => CopyTextToClipboard(device.Id);
            flyout.Items.Add(itemControl);
            flyout.Items.Add(itemView);
            flyout.Items.Add(new MenuFlyoutSeparator());
            flyout.Items.Add(itemCopy);
            if (device.Id.StartsWith("lan-", StringComparison.Ordinal))
            {
                var itemRemove = new MenuFlyoutItem { Text = AppStrings.IsEnglish ? "Remove Saved Device" : "从列表移除此设备" };
                itemRemove.Click += (_, _) =>
                {
                    _ownedDevices.RemoveAll(d => d.Id == device.Id);
                    _prefs.RemoveLanDevice(device.Id);
                    _selectedDeviceId = _ownedDevices.FirstOrDefault()?.Id;
                    RebuildSidebar();
                    RenderStage();
                };
                flyout.Items.Add(itemRemove);
            }
            moreBtn.Flyout = flyout;
            HeaderLeftHost.Children.Add(moreBtn);
        }
        else
        {
            string title = _stageMode switch
            {
                StageMode.AddDirectDevice => AppStrings.T("direct.title"),
                StageMode.AllDevices => AppStrings.T("nav.all_devices"),
                StageMode.RemoteAssist => AppStrings.T("nav.start_assist"),
                StageMode.GpuDiagnostics => AppStrings.T("nav.gpu_diag"),
                StageMode.Settings => AppStrings.T("nav.preferences"),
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
            StageMode.AddDirectDevice => BuildAddDirectDeviceStage(),
            StageMode.AllDevices => BuildAllDevicesStage(),
            StageMode.GpuDiagnostics => BuildGpuDiagnosticsStage(),
            StageMode.RemoteAssist => BuildRemoteAssistStage(),
            StageMode.Settings => BuildSettingsStage(),
            _ => BuildAllDevicesStage(),
        };
        MainStageHost.Children.Add(content);
    }

    // MARK: - Single Device Hero Stage

    private UIElement BuildDeviceDetailStage(DeviceItem device)
    {
        _activeSessions.TryGetValue(device.Id, out var session);
        var root = new StackPanel { Spacing = 18 };

        // Proactive Windows Firewall readiness banner (mirrors macOS permissionMissingBanner)
        if (_permissions.Snapshot.MissingRequiredCount > 0)
        {
            root.Children.Add(BuildPermissionMissingBanner());
        }
        if (!string.IsNullOrEmpty(_mediaHostCertMismatchError))
        {
            root.Children.Add(BuildCertMismatchBanner());
        }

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
            bool canPlay = CanLaunchDevice(device);
            btnContent.Children.Add(new FontIcon { Glyph = canPlay ? "\uE768" : "\uE838", FontSize = 11, Foreground = new SolidColorBrush(Colors.White) });
            btnContent.Children.Add(new TextBlock
            {
                Text = AppStrings.T("action.enter_control"),
                FontSize = 13.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = new SolidColorBrush(Colors.White),
            });

            var connectBtn = new Button
            {
                Content = btnContent,
                Background = new SolidColorBrush(device.IsOnline && canPlay
                    ? Color.FromArgb(255, 10, 132, 255)
                    : Color.FromArgb(255, 82, 82, 91)),
                IsEnabled = device.IsOnline && canPlay,
                CornerRadius = new CornerRadius(9),
                Padding = new Thickness(18, 9, 18, 9),
                VerticalAlignment = VerticalAlignment.Center,
            };
            connectBtn.Click += async (_, _) => await LaunchSessionAsync(device, viewOnly: false);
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

        actionBar.Children.Add(CreateActionBarCell(0, "\uE8B7", AppStrings.T("action.file_transfer"), () =>
            _ = ShowInfoDialogAsync(AppStrings.T("action.file_transfer"), AppStrings.IsEnglish
                ? "Drag-and-drop file transfer & clipboard sync is coming in the next update."
                : "文件传输与跨机剪贴板同步将在下个版本开放。")));
        actionBar.Children.Add(CreateActionBarCell(1, "\uE768", AppStrings.T("action.watch_mode"), async () => await LaunchSessionAsync(device, viewOnly: true)));
        actionBar.Children.Add(CreateActionBarCell(2, "\uE756", AppStrings.T("action.terminal"), () =>
            _ = ShowInfoDialogAsync(AppStrings.T("action.terminal"), AppStrings.IsEnglish
                ? "Remote terminal UI will open in the next update."
                : "远程终端界面将在下个版本开放。")));
        actionBar.Children.Add(CreateActionBarCell(3, "\uE968", AppStrings.T("action.port_forward"), async () => await ShowPortForwardCheckDialogAsync()));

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

        // Secondary Info Card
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
            Text = AppStrings.T("stage.connection_info"),
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 244, 244, 245)),
        });
        string routeLabel = device.Route switch
        {
            ConnectionRoute.L1DirectUdp => AppStrings.T("stage.lan_direct"),
            ConnectionRoute.L2QuicRelay => AppStrings.T("stage.relay"),
            _ => AppStrings.T("stage.tls_fallback"),
        };
        leftMeta.Children.Add(new TextBlock
        {
            Text = $"{routeLabel} · {device.ResolutionHint} · {_settings.CodecDisplayName} {_settings.TargetFps} FPS · {_settings.BitrateMbps} Mbps",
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
        var panel = new StackPanel { Spacing = 12, Width = 280 };
        panel.Children.Add(new TextBlock { Text = "快捷采集参数（最高 240 FPS / 500 Mbps）", FontSize = 13.5, FontWeight = FontWeights.SemiBold });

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
                ApplyStreamSettingsToCore();
                RenderStage();
            }
        };
        panel.Children.Add(codecBox);

        var fpsBox = new ComboBox { Header = "帧率", HorizontalAlignment = HorizontalAlignment.Stretch };
        foreach (int r in StreamSettings.SupportedFrameRates) fpsBox.Items.Add($"{r} FPS");
        fpsBox.SelectedIndex = Math.Max(0, Array.IndexOf(StreamSettings.SupportedFrameRates, _settings.TargetFps));
        fpsBox.SelectionChanged += (_, _) =>
        {
            if (fpsBox.SelectedIndex >= 0)
            {
                _settings.TargetFps = StreamSettings.SupportedFrameRates[fpsBox.SelectedIndex];
                ApplyStreamSettingsToCore();
                RenderStage();
            }
        };
        panel.Children.Add(fpsBox);

        var bitrateSlider = new Slider
        {
            Header = $"码率 ({_settings.BitrateMbps} Mbps)",
            Minimum = StreamSettings.MinBitrateMbps,
            Maximum = StreamSettings.MaxBitrateMbps,
            StepFrequency = 4,
            Value = Math.Clamp(_settings.BitrateMbps, StreamSettings.MinBitrateMbps, StreamSettings.MaxBitrateMbps),
        };
        bitrateSlider.ValueChanged += (_, e) =>
        {
            _settings.BitrateKbps = (int)Math.Round(e.NewValue) * 1000;
            ApplyStreamSettingsToCore();
            bitrateSlider.Header = $"码率 ({_settings.BitrateMbps} Mbps)";
        };
        panel.Children.Add(bitrateSlider);

        return new Flyout { Content = panel };
    }

    // MARK: - Add Direct Device Stage (LAN / Mesh / Public IPv4·IPv6 — separated from Remote Assist)

    private UIElement BuildAddDirectDeviceStage()
    {
        var root = new StackPanel { Spacing = 18 };
        if (_permissions.Snapshot.MissingRequiredCount > 0)
        {
            root.Children.Add(BuildPermissionMissingBanner());
        }
        if (!string.IsNullOrEmpty(_mediaHostCertMismatchError))
        {
            root.Children.Add(BuildCertMismatchBanner());
        }

        var addCard = CreateSectionCard(AppStrings.T("direct.card_title"));
        var panel = (StackPanel)addCard.Child;
        panel.Children.Add(new TextBlock
        {
            Text = AppStrings.T("direct.desc"),
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            TextWrapping = TextWrapping.Wrap,
        });

        var aliasBox = new TextBox
        {
            PlaceholderText = AppStrings.T("direct.alias_placeholder"),
            Text = _directDeviceAlias,
        };
        aliasBox.TextChanged += (_, _) => _directDeviceAlias = aliasBox.Text;
        panel.Children.Add(aliasBox);

        var row = new Grid { ColumnSpacing = 10 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(130) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var addrBox = new TextBox { PlaceholderText = AppStrings.T("direct.addr_placeholder"), Text = _lanTargetAddress };
        var codeBox = new TextBox { PlaceholderText = AppStrings.T("assist.code_placeholder"), Text = _lanPasscode, MaxLength = 6 };
        var addBtn = new Button
        {
            Content = _isLanConnecting ? AppStrings.T("assist.connecting") : AppStrings.T("direct.add_btn"),
            IsEnabled = !_isLanConnecting && LanDirectClient.IsValidSixDigitCode(_lanPasscode.Trim()),
            Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
            Foreground = new SolidColorBrush(Colors.White),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(18, 7, 18, 7),
        };

        var pinRowHost = new StackPanel();
        void RefreshDirectPinRow(string currentAddr)
        {
            pinRowHost.Children.Clear();
            string endpointKey = LanDirectClient.NormalizeEndpointKey(currentAddr);
            if (string.IsNullOrEmpty(endpointKey)) return;
            if (!_lanDirect.TryLoadStoredPin(endpointKey, out string? pinned, out string? readError))
            {
                pinRowHost.Children.Add(new TextBlock { Text = $"⚠ {readError}", FontSize = 12, Foreground = new SolidColorBrush(Color.FromArgb(255, 253, 186, 116)), TextWrapping = TextWrapping.Wrap });
                return;
            }
            if (!string.IsNullOrEmpty(pinned))
            {
                var pinBar = new Border
                {
                    CornerRadius = new CornerRadius(8),
                    Background = new SolidColorBrush(Color.FromArgb(24, 34, 197, 94)),
                    BorderBrush = new SolidColorBrush(Color.FromArgb(70, 34, 197, 94)),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(10, 7, 10, 7),
                };
                var pg = new Grid();
                pg.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                pg.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                pg.Children.Add(new TextBlock
                {
                    Text = AppStrings.F("assist.trusted_device", endpointKey),
                    FontSize = 12,
                    Foreground = new SolidColorBrush(Color.FromArgb(255, 134, 239, 172)),
                    VerticalAlignment = VerticalAlignment.Center,
                });
                string boundKey = endpointKey;
                var clearBtn = new Button { Content = AppStrings.T("assist.clear_trust"), FontSize = 11.5, Padding = new Thickness(10, 3, 10, 3), CornerRadius = new CornerRadius(6) };
                clearBtn.Click += (_, _) => { try { _lanDirect.ClearStoredPin(boundKey); } catch { } RefreshDirectPinRow(_lanTargetAddress); };
                Grid.SetColumn(clearBtn, 1);
                pg.Children.Add(clearBtn);
                pinBar.Child = pg;
                pinRowHost.Children.Add(pinBar);
            }
        }

        addrBox.TextChanged += (_, _) => { _lanTargetAddress = addrBox.Text; RefreshDirectPinRow(_lanTargetAddress); };
        codeBox.TextChanged += (_, _) => { _lanPasscode = codeBox.Text; addBtn.IsEnabled = !_isLanConnecting && LanDirectClient.IsValidSixDigitCode(_lanPasscode.Trim()); };
        addBtn.Click += async (_, _) => await PerformLanDirectBootstrapAsync();

        Grid.SetColumn(addrBox, 0);
        Grid.SetColumn(codeBox, 1);
        Grid.SetColumn(addBtn, 2);
        row.Children.Add(addrBox);
        row.Children.Add(codeBox);
        row.Children.Add(addBtn);
        panel.Children.Add(row);
        RefreshDirectPinRow(_lanTargetAddress);
        panel.Children.Add(pinRowHost);
        root.Children.Add(addCard);

        if (_assistStatusBanner is { } banner)
        {
            root.Children.Add(BuildAssistStatusCard(banner));
        }

        // Saved direct devices quick management list
        var savedDevices = _ownedDevices.Where(d => d.Id.StartsWith("lan-", StringComparison.Ordinal)).ToList();
        var listCard = CreateSectionCard($"{AppStrings.T("direct.saved_list")} ({savedDevices.Count})");
        var listPanel = (StackPanel)listCard.Child;
        if (savedDevices.Count == 0)
        {
            listPanel.Children.Add(new TextBlock
            {
                Text = AppStrings.T("direct.none_saved"),
                FontSize = 12,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            });
        }
        else
        {
            foreach (var dev in savedDevices)
            {
                var g = new Grid { ColumnSpacing = 10 };
                g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                var meta = new StackPanel { Spacing = 2 };
                meta.Children.Add(new TextBlock { Text = dev.DisplayName, FontSize = 13.5, FontWeight = FontWeights.SemiBold });
                meta.Children.Add(new TextBlock { Text = $"{dev.PlatformDisplayName} · {dev.ObservedAddress}", FontSize = 12, Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)) });
                g.Children.Add(meta);

                var connBtn = new Button { Content = AppStrings.T("action.enter_control"), Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)), Foreground = new SolidColorBrush(Colors.White), CornerRadius = new CornerRadius(7), VerticalAlignment = VerticalAlignment.Center };
                connBtn.Click += async (_, _) => await LaunchSessionAsync(dev, viewOnly: false);
                Grid.SetColumn(connBtn, 1);
                g.Children.Add(connBtn);

                var delBtn = new Button { Content = AppStrings.IsEnglish ? "Remove" : "移除", CornerRadius = new CornerRadius(7), VerticalAlignment = VerticalAlignment.Center };
                delBtn.Click += (_, _) =>
                {
                    _ownedDevices.RemoveAll(d => d.Id == dev.Id);
                    _prefs.RemoveLanDevice(dev.Id);
                    RebuildSidebar();
                    RenderStage();
                };
                Grid.SetColumn(delBtn, 2);
                g.Children.Add(delBtn);

                listPanel.Children.Add(g);
            }
        }
        root.Children.Add(listCard);
        return root;
    }

    private UIElement BuildAssistStatusCard((bool IsError, string Title, string Detail) banner)
    {
        Color accent = banner.IsError ? Color.FromArgb(255, 251, 146, 60) : Color.FromArgb(255, 34, 197, 94);
        var statusCard = new Border
        {
            CornerRadius = new CornerRadius(12),
            Background = new SolidColorBrush(Color.FromArgb(26, accent.R, accent.G, accent.B)),
            BorderBrush = new SolidColorBrush(Color.FromArgb(85, accent.R, accent.G, accent.B)),
            BorderThickness = new Thickness(1),
            Padding = new Thickness(16, 14, 16, 14),
        };
        var sPanel = new StackPanel { Spacing = 8 };
        sPanel.Children.Add(new TextBlock { Text = banner.Title, FontSize = 13.5, FontWeight = FontWeights.SemiBold, Foreground = new SolidColorBrush(accent) });
        sPanel.Children.Add(new TextBlock { Text = banner.Detail, FontSize = 12, Foreground = new SolidColorBrush(Color.FromArgb(255, 212, 212, 216)), TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true });

        if (_lastVerifiedLan is { Response.Accepted: true } verified)
        {
            var openDevBtn = new Button
            {
                Content = AppStrings.T("assist.open_device"),
                Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
                Foreground = new SolidColorBrush(Colors.White),
                CornerRadius = new CornerRadius(7),
                Padding = new Thickness(14, 6, 14, 6),
            };
            openDevBtn.Click += (_, _) => RegisterVerifiedLanDevice(verified.Endpoint, verified.Response, navigateToDetail: true);
            sPanel.Children.Add(openDevBtn);
        }

        statusCard.Child = sPanel;
        return statusCard;
    }

    // MARK: - Pure Remote Assist Stage (Temporary Assist — separated from Saved Direct Devices)

    private UIElement BuildRemoteAssistStage()
    {
        var root = new StackPanel { Spacing = 18 };

        if (_permissions.Snapshot.MissingRequiredCount > 0)
        {
            root.Children.Add(BuildPermissionMissingBanner());
        }
        if (!string.IsNullOrEmpty(_mediaHostCertMismatchError))
        {
            root.Children.Add(BuildCertMismatchBanner());
        }

        // Card 1: 本机协助信息
        var localCard = CreateSectionCard(AppStrings.T("assist.local_card"));
        var localPanel = (StackPanel)localCard.Child;

        var topToggleRow = new Grid();
        topToggleRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        topToggleRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        bool isListening = _daemonStatus is { Running: true };
        bool incomingOn = _daemonStatus?.IncomingEnabled ?? false;
        string shareEndpoint = DaemonIpcClient.ResolveShareEndpoint(_daemonStatus);

        topToggleRow.Children.Add(new TextBlock
        {
            Text = isListening
                ? (incomingOn
                    ? (_mediaHost.IsRunning
                        ? AppStrings.F("assist.status_ready_on", shareEndpoint)
                        : (AppStrings.IsEnglish
                            ? $"Auth ready ({shareEndpoint}), media stream port :52889 failed to start — check diagnostics."
                            : $"验证服务已开启（{shareEndpoint}），但画面推流服务未启动，请检查诊断日志。"))
                    : AppStrings.F("assist.status_ready_off", shareEndpoint))
                : (_isDaemonStarting
                    ? AppStrings.T("assist.status_starting")
                    : AppStrings.F("assist.status_error", _daemonStartupError ?? "")),
            FontSize = 12,
            Foreground = new SolidColorBrush(isListening && incomingOn && _mediaHost.IsRunning
                ? Color.FromArgb(255, 134, 239, 172)
                : Color.FromArgb(255, 251, 146, 60)),
            VerticalAlignment = VerticalAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
        });

        var rightControls = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10, VerticalAlignment = VerticalAlignment.Center };
        if (isListening)
        {
            var allowToggle = new ToggleSwitch
            {
                Header = null,
                OnContent = AppStrings.T("assist.allow_on"),
                OffContent = AppStrings.T("assist.allow_off"),
                IsOn = incomingOn,
                MinWidth = 0,
            };
            allowToggle.Toggled += async (_, _) =>
            {
                if (allowToggle.IsOn)
                {
                    bool synced = await SyncActivePasscodeToDaemonAsync();
                    if (!synced)
                    {
                        await ShowInfoDialogAsync("无法开启协助", "当前验证方式下未配置有效 6 位验证码或本地同步失败，已保持关闭。");
                        RenderStage();
                        return;
                    }
                    if (_permissions.RefreshNoPrompt().MissingRequiredCount > 0)
                    {
                        await PromptFirewallAuthorizationAsync("开启「允许协助」前建议放行局域网防火墙");
                    }
                }
                var res = await _daemonIpc.SetIncomingEnabledAsync(allowToggle.IsOn);
                if (res.Ok && res.Status is not null)
                {
                    _daemonStatus = res.Status;
                    _prefs.Data.IncomingAssistEnabled = allowToggle.IsOn;
                    _prefs.Save();
                    if (allowToggle.IsOn)
                    {
                        StartMediaHostIfReady();
                    }
                    else
                    {
                        _mediaHost.Stop();
                    }
                    _diagnostics.Log("INFO", "daemon_ipc", $"已切换允许被控={allowToggle.IsOn} (mediaHost={_mediaHost.IsRunning})", _rustCore);
                }
                RenderStage();
            };
            rightControls.Children.Add(allowToggle);
        }
        else
        {
            var startBtn = new Button
            {
                Content = _isDaemonStarting ? AppStrings.T("assist.connecting") : AppStrings.T("assist.start_service"),
                IsEnabled = !_isDaemonStarting,
                CornerRadius = new CornerRadius(7),
                Padding = new Thickness(12, 5, 12, 5),
            };
            startBtn.Click += async (_, _) => await EnsureHostDaemonListeningAsync();
            rightControls.Children.Add(startBtn);
        }
        Grid.SetColumn(rightControls, 1);
        topToggleRow.Children.Add(rightControls);
        localPanel.Children.Add(topToggleRow);

        // 2-row Grid guarantees exact horizontal baseline alignment between Device ID and 6-digit verification code
        var idCodeGrid = new Grid { ColumnSpacing = 28, RowSpacing = 6 };
        idCodeGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(34) });
        idCodeGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        idCodeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        idCodeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        idCodeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        // Row 0, Col 0: "本设备 ID" label aligned vertically with the ComboBox row
        var idHeader = new TextBlock
        {
            Text = "本设备 ID",
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetRow(idHeader, 0);
        Grid.SetColumn(idHeader, 0);
        idCodeGrid.Children.Add(idHeader);

        // Row 1, Col 0: Formatted 9-digit Assist ID (FontSize 26, aligned with 6-digit verification code)
        var idValue = new TextBlock
        {
            Text = FormatAssistId(_localAssistId),
            FontSize = 26,
            FontWeight = FontWeights.Bold,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            IsTextSelectionEnabled = true,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 244, 244, 245)),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetRow(idValue, 1);
        Grid.SetColumn(idValue, 0);
        idCodeGrid.Children.Add(idValue);

        // Row 0, Col 1: Verification policy selector + custom code button
        var policyRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };
        policyRow.Children.Add(new TextBlock
        {
            Text = "验证方式：",
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            VerticalAlignment = VerticalAlignment.Center,
        });
        var policyCombo = new ComboBox { MinWidth = 170, FontSize = 12, VerticalAlignment = VerticalAlignment.Center };
        policyCombo.Items.Add("仅使用临时验证码");
        policyCombo.Items.Add("仅使用自定义验证码");
        policyCombo.Items.Add("同时使用两种验证码");
        policyCombo.SelectedIndex = (int)_passcodePolicy;
        policyCombo.SelectionChanged += async (_, _) =>
        {
            if (policyCombo.SelectedIndex >= 0 && policyCombo.SelectedIndex != (int)_passcodePolicy)
            {
                _passcodePolicy = (AssistPasscodePolicy)policyCombo.SelectedIndex;
                await SyncActivePasscodeToDaemonAsync();
                RenderStage();
            }
        };
        policyRow.Children.Add(policyCombo);

        var editCustomBtn = new Button
        {
            Content = "自定义验证码…",
            FontSize = 11.5,
            Padding = new Thickness(10, 5, 10, 5),
            CornerRadius = new CornerRadius(6),
            VerticalAlignment = VerticalAlignment.Center,
        };
        editCustomBtn.Click += async (_, _) => await ShowCustomCodeDialogAsync();
        policyRow.Children.Add(editCustomBtn);
        Grid.SetRow(policyRow, 0);
        Grid.SetColumn(policyRow, 1);
        idCodeGrid.Children.Add(policyRow);

        // Row 1, Col 1: 6-digit verification code (same FontSize 26 + Center baseline as Device ID!)
        var codeValueRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };
        codeValueRow.Children.Add(new TextBlock
        {
            Text = GetDisplayedAssistCode(),
            FontSize = 26,
            FontWeight = FontWeights.Bold,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            Foreground = new SolidColorBrush(isListening && incomingOn
                ? Color.FromArgb(255, 244, 244, 245)
                : Color.FromArgb(255, 161, 161, 170)),
            VerticalAlignment = VerticalAlignment.Center,
        });

        var eyeBtn = new Button
        {
            Content = new FontIcon { Glyph = _showCodePlaintext ? "\uE7B3" : "\uED1A", FontSize = 14 },
            Background = new SolidColorBrush(Colors.Transparent),
            BorderThickness = new Thickness(0),
            Padding = new Thickness(6),
            VerticalAlignment = VerticalAlignment.Center,
        };
        eyeBtn.Click += (_, _) => { _showCodePlaintext = !_showCodePlaintext; RenderStage(); };
        codeValueRow.Children.Add(eyeBtn);

        var refreshBtn = new Button
        {
            Content = new FontIcon { Glyph = "\uE72C", FontSize = 14 },
            Background = new SolidColorBrush(Colors.Transparent),
            BorderThickness = new Thickness(0),
            Padding = new Thickness(6),
            VerticalAlignment = VerticalAlignment.Center,
        };
        refreshBtn.Click += async (_, _) =>
        {
            _temporaryAssistCode = LanDirectClient.GenerateSixDigitCode();
            await SyncActivePasscodeToDaemonAsync();
            RenderStage();
        };
        codeValueRow.Children.Add(refreshBtn);
        Grid.SetRow(codeValueRow, 1);
        Grid.SetColumn(codeValueRow, 1);
        idCodeGrid.Children.Add(codeValueRow);

        // Col 2 (spans Row 0..1): Copy ONLY the daemon-acknowledged verification code + real bound endpoint
        var copyBtn = new Button
        {
            Content = _copiedAssistToast ? "已复制 ✓" : "复制并分享",
            IsEnabled = isListening && incomingOn && LanDirectClient.IsValidSixDigitCode(_daemonSyncedPasscode),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(14, 8, 14, 8),
            VerticalAlignment = VerticalAlignment.Center,
        };
        ToolTipService.SetToolTip(copyBtn, "复制已与本地 kfrd 确认生效的局域网直连地址与 6 位验证码");
        copyBtn.Click += async (_, _) =>
        {
            if (!LanDirectClient.IsValidSixDigitCode(_daemonSyncedPasscode))
            {
                await ShowInfoDialogAsync("验证码尚未同步", "请先刷新或确认 6 位验证码并开启「允许协助」。");
                return;
            }
            CopyTextToClipboard($"KenFutRemote 局域网直连\n地址：{shareEndpoint}\n6 位验证码：{_daemonSyncedPasscode}\n设备 ID：{FormatAssistId(_localAssistId)}");
            _copiedAssistToast = true;
            RenderStage();
            await Task.Delay(1500);
            _copiedAssistToast = false;
            if (_stageMode == StageMode.RemoteAssist) RenderStage();
        };
        Grid.SetRow(copyBtn, 0);
        Grid.SetRowSpan(copyBtn, 2);
        Grid.SetColumn(copyBtn, 2);
        idCodeGrid.Children.Add(copyBtn);

        localPanel.Children.Add(idCodeGrid);
        root.Children.Add(localCard);

        // Card 2: 远控伙伴设备 / 去中心化局域网直连 (:52888)
        var outCard = CreateSectionCard("远控伙伴设备");
        var outPanel = (StackPanel)outCard.Child;

        var modeRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var partnerModeBtn = CreateSegmentButton("伙伴设备 ID", _assistConnectMode == AssistConnectMode.PartnerId, () =>
        {
            _assistConnectMode = AssistConnectMode.PartnerId;
            RenderStage();
        });
        var lanModeBtn = CreateSegmentButton("局域网直连 (:52888)", _assistConnectMode == AssistConnectMode.LanDirect, () =>
        {
            _assistConnectMode = AssistConnectMode.LanDirect;
            RenderStage();
        });
        modeRow.Children.Add(partnerModeBtn);
        modeRow.Children.Add(lanModeBtn);
        outPanel.Children.Add(modeRow);

        if (_assistConnectMode == AssistConnectMode.PartnerId)
        {
            outPanel.Children.Add(new TextBlock
            {
                Text = "伙伴设备 ID 信令协助模式将在跨机媒体传输与信令打通后开放；当前请切换到右侧「局域网直连 (:52888)」进行真实的 QUIC/TLS 1.3 TOFU 引导连接。",
                FontSize = 12,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 251, 146, 60)),
                TextWrapping = TextWrapping.Wrap,
            });
            var row = new Grid { ColumnSpacing = 10 };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(130) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var pidBox = new TextBox { PlaceholderText = "伙伴 9 位设备 ID（暂未开放）", Text = _partnerDeviceId, IsEnabled = false };
            var pcodeBox = new TextBox { PlaceholderText = "6 位验证码", Text = _partnerPasscode, MaxLength = 6, IsEnabled = false };

            var connectPartnerBtn = new Button
            {
                Content = "暂未开放",
                IsEnabled = false,
                Background = new SolidColorBrush(Color.FromArgb(255, 63, 63, 70)),
                Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
                CornerRadius = new CornerRadius(8),
                Padding = new Thickness(18, 7, 18, 7),
            };

            Grid.SetColumn(pidBox, 0);
            Grid.SetColumn(pcodeBox, 1);
            Grid.SetColumn(connectPartnerBtn, 2);
            row.Children.Add(pidBox);
            row.Children.Add(pcodeBox);
            row.Children.Add(connectPartnerBtn);
            outPanel.Children.Add(row);
        }
        else
        {
            outPanel.Children.Add(new TextBlock
            {
                Text = AppStrings.T("assist.lan_desc"),
                FontSize = 12,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
                TextWrapping = TextWrapping.Wrap,
            });

            var row = new Grid { ColumnSpacing = 10 };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(130) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var addrBox = new TextBox { PlaceholderText = AppStrings.T("assist.ip_placeholder"), Text = _lanTargetAddress };
            var codeBox = new TextBox { PlaceholderText = AppStrings.T("assist.code_placeholder"), Text = _lanPasscode, MaxLength = 6 };

            var bootstrapBtn = new Button
            {
                Content = _isLanConnecting ? AppStrings.T("assist.connecting") : AppStrings.T("assist.add_device"),
                IsEnabled = !_isLanConnecting && LanDirectClient.IsValidSixDigitCode(_lanPasscode.Trim()),
                Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
                Foreground = new SolidColorBrush(Colors.White),
                CornerRadius = new CornerRadius(8),
                Padding = new Thickness(18, 7, 18, 7),
            };

            // Live container for TOFU pin status bound strictly to the exact displayed endpoint
            var pinRowHost = new StackPanel();
            void RefreshPinRow(string currentAddr)
            {
                pinRowHost.Children.Clear();
                string endpointKey = LanDirectClient.NormalizeEndpointKey(currentAddr);
                if (string.IsNullOrEmpty(endpointKey)) return;

                if (!_lanDirect.TryLoadStoredPin(endpointKey, out string? pinned, out string? readError))
                {
                    pinRowHost.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(8),
                        Background = new SolidColorBrush(Color.FromArgb(28, 251, 146, 60)),
                        BorderBrush = new SolidColorBrush(Color.FromArgb(80, 251, 146, 60)),
                        BorderThickness = new Thickness(1),
                        Padding = new Thickness(10, 7, 10, 7),
                        Child = new TextBlock
                        {
                            Text = $"⚠ {readError}",
                            FontSize = 12,
                            Foreground = new SolidColorBrush(Color.FromArgb(255, 253, 186, 116)),
                            TextWrapping = TextWrapping.Wrap,
                        },
                    });
                    return;
                }

                if (!string.IsNullOrEmpty(pinned))
                {
                    var pinBar = new Border
                    {
                        CornerRadius = new CornerRadius(8),
                        Background = new SolidColorBrush(Color.FromArgb(24, 34, 197, 94)),
                        BorderBrush = new SolidColorBrush(Color.FromArgb(70, 34, 197, 94)),
                        BorderThickness = new Thickness(1),
                        Padding = new Thickness(10, 7, 10, 7),
                    };
                    var pinGrid = new Grid();
                    pinGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                    pinGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                    pinGrid.Children.Add(new TextBlock
                    {
                        Text = AppStrings.F("assist.trusted_device", endpointKey),
                        FontSize = 12,
                        Foreground = new SolidColorBrush(Color.FromArgb(255, 134, 239, 172)),
                        VerticalAlignment = VerticalAlignment.Center,
                        TextWrapping = TextWrapping.Wrap,
                    });

                    // Capture the exact endpointKey displayed in this row (never read mutable text field!)
                    string boundKey = endpointKey;
                    var clearPinBtn = new Button
                    {
                        Content = AppStrings.T("assist.clear_trust"),
                        FontSize = 11.5,
                        Padding = new Thickness(10, 3, 10, 3),
                        CornerRadius = new CornerRadius(6),
                    };
                    clearPinBtn.Click += (_, _) =>
                    {
                        try
                        {
                            _lanDirect.ClearStoredPin(boundKey);
                            _diagnostics.Log("WARN", "lan_direct", $"用户手动清除了 {boundKey} 的 TOFU SPKI 指纹", _rustCore);
                        }
                        catch (Exception ex)
                        {
                            _assistStatusBanner = (true, "清除指纹失败", ex.Message);
                        }
                        RefreshPinRow(_lanTargetAddress);
                    };
                    Grid.SetColumn(clearPinBtn, 1);
                    pinGrid.Children.Add(clearPinBtn);
                    pinBar.Child = pinGrid;
                    pinRowHost.Children.Add(pinBar);
                }
            }

            addrBox.TextChanged += (_, _) =>
            {
                _lanTargetAddress = addrBox.Text;
                RefreshPinRow(_lanTargetAddress);
            };
            codeBox.TextChanged += (_, _) =>
            {
                _lanPasscode = codeBox.Text;
                bootstrapBtn.IsEnabled = !_isLanConnecting && LanDirectClient.IsValidSixDigitCode(_lanPasscode.Trim());
            };
            bootstrapBtn.Click += async (_, _) => await PerformLanDirectBootstrapAsync();

            Grid.SetColumn(addrBox, 0);
            Grid.SetColumn(codeBox, 1);
            Grid.SetColumn(bootstrapBtn, 2);
            row.Children.Add(addrBox);
            row.Children.Add(codeBox);
            row.Children.Add(bootstrapBtn);
            outPanel.Children.Add(row);

            RefreshPinRow(_lanTargetAddress);
            outPanel.Children.Add(pinRowHost);
        }

        root.Children.Add(outCard);

        // Status result card (with SPKI mismatch security warning or "添加到设备列表并选中")
        if (_assistStatusBanner is { } banner)
        {
            Color accent = banner.IsError ? Color.FromArgb(255, 251, 146, 60) : Color.FromArgb(255, 34, 197, 94);
            var statusCard = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = new SolidColorBrush(Color.FromArgb(26, accent.R, accent.G, accent.B)),
                BorderBrush = new SolidColorBrush(Color.FromArgb(85, accent.R, accent.G, accent.B)),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(16, 14, 16, 14),
            };
            var sPanel = new StackPanel { Spacing = 8 };
            sPanel.Children.Add(new TextBlock
            {
                Text = banner.Title,
                FontSize = 13.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = new SolidColorBrush(accent),
            });
            sPanel.Children.Add(new TextBlock
            {
                Text = banner.Detail,
                FontSize = 12,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 212, 212, 216)),
                TextWrapping = TextWrapping.Wrap,
                IsTextSelectionEnabled = true,
            });

            if (_lastVerifiedLan is { Response.Accepted: true } verified)
            {
                var openDevBtn = new Button
                {
                    Content = $"立即查看「{verified.Response.HostDisplayName}」",
                    Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
                    Foreground = new SolidColorBrush(Colors.White),
                    CornerRadius = new CornerRadius(7),
                    Padding = new Thickness(14, 6, 14, 6),
                };
                openDevBtn.Click += (_, _) => RegisterVerifiedLanDevice(verified.Endpoint, verified.Response, navigateToDetail: true);
                sPanel.Children.Add(openDevBtn);
            }

            statusCard.Child = sPanel;
            root.Children.Add(statusCard);
        }

        return root;
    }

    private async Task PerformLanDirectBootstrapAsync()
    {
        if (_isLanConnecting) return;
        _isLanConnecting = true;
        _lastVerifiedLan = null;
        string requestedEndpoint = _lanTargetAddress.Trim();
        string requestedPasscode = _lanPasscode.Trim();
        RenderStage();

        try
        {
            var result = await _lanDirect.ConnectAsync(requestedEndpoint, requestedPasscode);
            if (result.Ok && result.Response is { } resp)
            {
                if (resp.Accepted)
                {
                    _lastVerifiedLan = (requestedEndpoint, resp);
                    // Automatically add the authenticated host into "我的设备" immediately!
                    RegisterVerifiedLanDevice(requestedEndpoint, resp, navigateToDetail: false);
                    _diagnostics.Log("INFO", "lan_direct", $"LAN Direct TOFU 认证成功并已添加到设备列表：{resp.HostDisplayName} ({resp.HostPlatform}) endpoint={requestedEndpoint} port={resp.GameStreamPort}", _rustCore);
                    _assistStatusBanner = (
                        false,
                        $"验证成功：已自动添加「{resp.HostDisplayName}」到我的设备",
                        $"地址：{requestedEndpoint} · 平台：{resp.HostPlatform} · 指纹已固定：{resp.SpkiSha256Hex[..Math.Min(16, resp.SpkiSha256Hex.Length)]}…");
                }
                else
                {
                    string reasonText = resp.Reason switch
                    {
                        "incoming_disabled" => "对方暂未开启「允许协助」，请在对方设备的远程协助页面打开开关后重试。",
                        "incorrect_passcode" => "6 位验证码错误，请核对对方屏幕上的验证码。",
                        "rate_limited" => "连续验证错误次数过多，已被对方限流锁定 30 秒。",
                        _ => resp.Reason ?? "对方拒绝了连接请求。",
                    };
                    _diagnostics.Log("WARN", "lan_direct", $"LAN Direct 连接被拒绝：{resp.Reason}", _rustCore);
                    _assistStatusBanner = (true, "连接被拒绝", reasonText);
                }
            }
            else if (result.IsSpkiMismatch)
            {
                _diagnostics.Log("ERROR", "lan_direct", $"安全告警：{requestedEndpoint} 证书 SPKI 指纹不匹配！", _rustCore);
                _assistStatusBanner = (
                    true,
                    "安全告警：远端证书指纹（SPKI）发生变化！",
                    $"当前主机 ({requestedEndpoint}) 证书与已固定的 TOFU 指纹不匹配，已阻止发送验证码。若确认主机重新生成了证书，请点击上方「清除指纹」后重试。\n详情：{result.ErrorMessage}");
                await ShowInfoDialogAsync(
                    "安全告警：SPKI 证书指纹变更",
                    $"目标主机 {requestedEndpoint} 的 TLS 1.3 证书指纹与本地固定记录不一致，已中止握手并阻止发送验证码。\n\n如确认是主机重装/重新生成证书，请在界面点击「清除指纹」后重试。");
            }
            else
            {
                _diagnostics.Log("WARN", "lan_direct", $"LAN Direct 失败：{result.ErrorMessage}", _rustCore);
                _assistStatusBanner = (true, "局域网连接失败", result.ErrorMessage ?? "未知错误");
            }
        }
        finally
        {
            _isLanConnecting = false;
            RenderStage();
        }
    }

    private void RegisterVerifiedLanDevice(string verifiedEndpoint, LanBootstrapResponseDto response, bool navigateToDetail = true)
    {
        string hostIp = LanDirectClient.ExtractHostPart(verifiedEndpoint);
        var platform = response.HostPlatform.ToLowerInvariant() switch
        {
            "macos" => DevicePlatform.Macos,
            "linux" => DevicePlatform.Linux,
            "ios" => DevicePlatform.Ios,
            "android" => DevicePlatform.Android,
            _ => DevicePlatform.Windows,
        };
        string deviceId = $"lan-{hostIp}-52889";
        string preferredName = !string.IsNullOrWhiteSpace(_directDeviceAlias)
            ? _directDeviceAlias.Trim()
            : (string.IsNullOrWhiteSpace(response.HostDisplayName) ? hostIp : response.HostDisplayName);
        var item = new DeviceItem
        {
            Id = deviceId,
            DisplayName = preferredName,
            Platform = platform,
            IsOnline = true,
            Route = ConnectionRoute.L1DirectUdp,
            ObservedAddress = $"{hostIp}:52889",
            LanDirectSpkiPin = response.SpkiSha256Hex,
            LanDirectSessionId = response.SessionId,
            ResolutionHint = AppStrings.T("stage.lan_ready_hint"),
        };
        _directDeviceAlias = "";
        _ownedDevices.RemoveAll(d => d.Id == deviceId);
        _ownedDevices.Add(item);
        _prefs.Data.LastLanTargetAddress = verifiedEndpoint;
        _prefs.UpsertLanDevice(item, hostIp, response.SpkiSha256Hex);
        if (navigateToDetail)
        {
            _selectedDeviceId = deviceId;
            _stageMode = StageMode.DeviceDetail;
        }
        RebuildSidebar();
        RenderStage();
    }

    // MARK: - 5-Tab Settings Stage (mirrors macOS SettingsSheetView.swift including Tab 5 「诊断与日志」)

    private UIElement BuildSettingsStage()
    {
        var root = new StackPanel { Spacing = 16 };

        var tabBar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
        tabBar.Children.Add(CreateSegmentButton(AppStrings.T("settings.tab_general"), _settingsTab == SettingsTab.General, () => { _settingsTab = SettingsTab.General; RenderStage(); }));
        tabBar.Children.Add(CreateSegmentButton(AppStrings.T("settings.tab_hardware"), _settingsTab == SettingsTab.Hardware, () => { _settingsTab = SettingsTab.Hardware; RenderStage(); }));
        tabBar.Children.Add(CreateSegmentButton(AppStrings.T("settings.tab_stream"), _settingsTab == SettingsTab.Stream, () => { _settingsTab = SettingsTab.Stream; RenderStage(); }));
        tabBar.Children.Add(CreateSegmentButton(AppStrings.T("settings.tab_network"), _settingsTab == SettingsTab.Network, () => { _settingsTab = SettingsTab.Network; RenderStage(); }));
        tabBar.Children.Add(CreateSegmentButton(AppStrings.T("settings.tab_diagnostics"), _settingsTab == SettingsTab.Diagnostics, () => { _settingsTab = SettingsTab.Diagnostics; RenderStage(); }));
        root.Children.Add(tabBar);

        UIElement tabContent = _settingsTab switch
        {
            SettingsTab.General => BuildSettingsGeneralTab(),
            SettingsTab.Hardware => BuildSettingsHardwareTab(),
            SettingsTab.Stream => BuildSettingsStreamTab(),
            SettingsTab.Network => BuildSettingsNetworkTab(),
            SettingsTab.Diagnostics => BuildSettingsDiagnosticsTab(),
            _ => BuildSettingsGeneralTab(),
        };
        root.Children.Add(tabContent);
        return root;
    }

    private UIElement BuildSettingsGeneralTab()
    {
        var stack = new StackPanel { Spacing = 14 };

        // Language selector card (zh-CN + en-US built-in, extensible for community locales)
        var langCard = CreateSectionCard(AppStrings.T("settings.language"));
        var langPanel = (StackPanel)langCard.Child;
        var langCombo = new ComboBox { MinWidth = 240 };
        langCombo.Items.Add("简体中文 (zh-CN)");
        langCombo.Items.Add("English - United States (en-US)");
        langCombo.SelectedIndex = AppStrings.IsEnglish ? 1 : 0;
        langCombo.SelectionChanged += (_, _) =>
        {
            string nextLang = langCombo.SelectedIndex == 1 ? AppStrings.EnUs : AppStrings.ZhCn;
            if (!string.Equals(AppStrings.CurrentLanguage, nextLang, StringComparison.OrdinalIgnoreCase))
            {
                AppStrings.CurrentLanguage = nextLang;
                _prefs.Data.Language = nextLang;
                _prefs.Save();
                RebuildSidebar();
                RenderStage();
            }
        };
        langPanel.Children.Add(langCombo);
        stack.Children.Add(langCard);

        var card = CreateSectionCard(AppStrings.IsEnglish ? "Host Service & Unattended Mode" : "本机服务与无人值守模式");
        var panel = (StackPanel)card.Child;
        panel.Children.Add(CreateKeyValueRow(AppStrings.IsEnglish ? "Device Name" : "本机名称", Environment.MachineName));
        panel.Children.Add(CreateKeyValueRow(AppStrings.IsEnglish ? "Media Stream Service" : "画面推流服务", _mediaHost.IsRunning ? (AppStrings.IsEnglish ? "Active (UDP :52889)" : "运行中（UDP :52889）") : (AppStrings.IsEnglish ? "Standby (starts when Assist is ON)" : "待机中（开启「允许协助」后自动启动）")));
        panel.Children.Add(CreateKeyValueRow(AppStrings.IsEnglish ? "Local Data Folder" : "本地配置目录", _diagnostics.AppDataDirectory));

        var serviceRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10, Margin = new Thickness(0, 6, 0, 0) };
        var installSvcBtn = new Button
        {
            Content = "安装为系统服务（无人值守 / 锁屏防断连）",
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(14, 7, 14, 7),
        };
        installSvcBtn.Click += async (_, _) => await LaunchElevatedServiceInstallerAsync(uninstall: false);
        var uninstallSvcBtn = new Button
        {
            Content = "卸载系统服务",
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(12, 7, 12, 7),
        };
        uninstallSvcBtn.Click += async (_, _) => await LaunchElevatedServiceInstallerAsync(uninstall: true);
        serviceRow.Children.Add(installSvcBtn);
        serviceRow.Children.Add(uninstallSvcBtn);
        panel.Children.Add(serviceRow);
        stack.Children.Add(card);
        return stack;
    }

    private UIElement BuildSettingsHardwareTab()
    {
        var stack = new StackPanel { Spacing = 14 };
        var perm = _permissions.RefreshNoPrompt();

        // Windows Firewall & System Permission Readiness Card (mirrors macOS Permissions tab)
        var permCard = CreateSectionCard("Windows 通信与系统权限检查");
        var permPanel = (StackPanel)permCard.Child;
        permPanel.Children.Add(CreateKeyValueRow("局域网验证端口 (UDP 52888)", perm.FirewallUdp52888Allowed ? "✓ 已放行（专用/域网络）" : "⚠ 未放行（对端可能连接超时）"));
        permPanel.Children.Add(CreateKeyValueRow("局域网媒体流端口 (UDP 52889)", perm.FirewallUdp52889Allowed ? "✓ 已放行（专用/域网络）" : "⚠ 未放行（Mac 无法拉取 Windows 画面）"));
        permPanel.Children.Add(CreateKeyValueRow("无人值守系统服务 (锁屏/UAC)", perm.UnattendedServiceInstalled ? "✓ 已安装 SYSTEM 服务" : "○ 未安装（当前为用户态按需运行）"));
        permPanel.Children.Add(CreateKeyValueRow("当前进程权限", perm.IsProcessElevated ? "管理员权限" : "标准用户（推荐日常模式）"));

        var permBtnRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10, Margin = new Thickness(0, 4, 0, 0) };
        var authFwBtn = new Button
        {
            Content = perm.AllLanFirewallRulesReady ? "重新校验并修复防火墙规则" : "一键放行局域网防火墙 (UAC)",
            Background = new SolidColorBrush(perm.AllLanFirewallRulesReady ? Color.FromArgb(255, 39, 39, 42) : Color.FromArgb(255, 10, 132, 255)),
            Foreground = new SolidColorBrush(Colors.White),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(14, 7, 14, 7),
        };
        authFwBtn.Click += async (_, _) => await RunFirewallAuthorizationAsync();
        var refreshPermBtn = new Button { Content = "刷新状态", CornerRadius = new CornerRadius(8), Padding = new Thickness(12, 7, 12, 7) };
        refreshPermBtn.Click += (_, _) => { _permissions.RefreshNoPrompt(); RenderStage(); };
        permBtnRow.Children.Add(authFwBtn);
        permBtnRow.Children.Add(refreshPermBtn);
        permPanel.Children.Add(permBtnRow);
        stack.Children.Add(permCard);

        var gpuCard = CreateSectionCard("本机硬件加速摘要");
        var gpuPanel = (StackPanel)gpuCard.Child;
        gpuPanel.Children.Add(CreateKeyValueRow("主显卡", _gpuReport.PrimaryGpu?.Description ?? "未知"));
        gpuPanel.Children.Add(CreateKeyValueRow("Adapter LUID", _gpuReport.PrimaryGpu?.AdapterLuidHex ?? "N/A"));
        gpuPanel.Children.Add(CreateKeyValueRow("显示模式", _gpuReport.PrimaryDisplay.DisplayLabel));
        gpuPanel.Children.Add(CreateKeyValueRow("DirectFlip Tearing", _gpuReport.AllowTearingDirectFlipReady ? "支持" : "未支持"));
        gpuPanel.Children.Add(CreateKeyValueRow("D3D11VA 解码配置", $"{_gpuReport.D3D11VideoDecoderProfileCount} 项"));
        gpuPanel.Children.Add(CreateKeyValueRow("Rust Client 策略", $"{_rustClientPolicyVerdict.MatchedRuleId ?? "DefaultProfile"} (Max {_rustClientPolicyVerdict.MaxFps} FPS)"));
        gpuPanel.Children.Add(CreateKeyValueRow("Rust Host 策略", $"{_rustHostPolicyVerdict.MatchedRuleId ?? "DefaultProfile"} (Max {_rustHostPolicyVerdict.MaxFps} FPS)"));

        var openDiagBtn = new Button { Content = "打开完整显卡诊断页", CornerRadius = new CornerRadius(7) };
        openDiagBtn.Click += (_, _) => { _stageMode = StageMode.GpuDiagnostics; RebuildSidebar(); RenderStage(); };
        gpuPanel.Children.Add(openDiagBtn);
        stack.Children.Add(gpuCard);
        return stack;
    }

    private UIElement BuildSettingsStreamTab()
    {
        var stack = new StackPanel { Spacing = 14 };
        var card = CreateSectionCard("串流参数（与共享 Rust 核心对齐：最高 240 FPS / 500 Mbps）");
        var panel = (StackPanel)card.Child;

        var codecBox = new ComboBox { Header = "视频编码格式", HorizontalAlignment = HorizontalAlignment.Stretch };
        codecBox.Items.Add("H.264");
        codecBox.Items.Add("HEVC");
        codecBox.Items.Add("AV1");
        codecBox.SelectedIndex = (int)_settings.Codec;
        codecBox.SelectionChanged += (_, _) =>
        {
            if (codecBox.SelectedIndex >= 0) _settings.Codec = (VideoCodec)codecBox.SelectedIndex;
        };
        panel.Children.Add(codecBox);

        var fpsBox = new ComboBox { Header = "目标帧率", HorizontalAlignment = HorizontalAlignment.Stretch };
        foreach (int r in StreamSettings.SupportedFrameRates) fpsBox.Items.Add($"{r} FPS");
        fpsBox.SelectedIndex = Math.Max(0, Array.IndexOf(StreamSettings.SupportedFrameRates, _settings.TargetFps));
        fpsBox.SelectionChanged += (_, _) =>
        {
            if (fpsBox.SelectedIndex >= 0) _settings.TargetFps = StreamSettings.SupportedFrameRates[fpsBox.SelectedIndex];
        };
        panel.Children.Add(fpsBox);

        var bitrateSlider = new Slider
        {
            Header = $"目标码率 ({_settings.BitrateMbps} Mbps)",
            Minimum = StreamSettings.MinBitrateMbps,
            Maximum = StreamSettings.MaxBitrateMbps,
            StepFrequency = 4,
            Value = Math.Clamp(_settings.BitrateMbps, StreamSettings.MinBitrateMbps, StreamSettings.MaxBitrateMbps),
        };
        bitrateSlider.ValueChanged += (_, e) =>
        {
            _settings.BitrateKbps = (int)Math.Round(e.NewValue) * 1000;
            bitrateSlider.Header = $"目标码率 ({_settings.BitrateMbps} Mbps)";
        };
        panel.Children.Add(bitrateSlider);

        var saveBtn = new Button
        {
            Content = "应用并同步至共享 Rust 核心",
            Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
            Foreground = new SolidColorBrush(Colors.White),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(16, 7, 16, 7),
        };
        saveBtn.Click += async (_, _) =>
        {
            string syncFeedback = ApplyStreamSettingsToCore();
            await ShowInfoDialogAsync(
                "串流参数更新结果",
                $"配置：{_settings.CodecDisplayName} · {_settings.TargetFps} FPS · {_settings.BitrateMbps} Mbps\n状态：{syncFeedback}");
        };
        panel.Children.Add(saveBtn);
        stack.Children.Add(card);
        return stack;
    }

    private UIElement BuildSettingsNetworkTab()
    {
        var stack = new StackPanel { Spacing = 14 };

        // Card 1: Optional Self-Hosted Account Auth (DPAPI encrypted tokens; zero forced login wall!)
        var authCard = CreateSectionCard("自建 kfr-server 账户登录（可选 · Windows DPAPI 加密凭证）");
        var authPanel = (StackPanel)authCard.Child;

        var urlBox = new TextBox { Header = "kfr-server 地址", Text = _settings.ServerUrl, PlaceholderText = "http://127.0.0.1:4432" };
        urlBox.TextChanged += (_, _) => _settings.ServerUrl = urlBox.Text;
        authPanel.Children.Add(urlBox);

        if (_accountAuth.CurrentSession is { } sess)
        {
            authPanel.Children.Add(CreateKeyValueRow("当前登录账号", $"{sess.User.Username} ({sess.User.Id} · tenant={sess.User.TenantId})"));
            authPanel.Children.Add(CreateKeyValueRow("凭证存储", "Windows DPAPI CurrentUser 加密（零明文落盘）"));

            var signedRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10 };
            var syncMeBtn = new Button
            {
                Content = _isSyncing ? "同步中…" : "同步账号设备",
                IsEnabled = !_isSyncing,
                Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
                Foreground = new SolidColorBrush(Colors.White),
                CornerRadius = new CornerRadius(8),
                Padding = new Thickness(16, 7, 16, 7),
            };
            syncMeBtn.Click += async (_, _) => await SyncMyAccountDevicesAsync();

            var logoutBtn = new Button
            {
                Content = "退出登录并撤销令牌",
                CornerRadius = new CornerRadius(8),
                Padding = new Thickness(14, 7, 14, 7),
            };
            logoutBtn.Click += async (_, _) =>
            {
                bool revokedOnServer = await _accountAuth.LogoutAsync();
                // Clear account-derived devices from sidebar while preserving local and LAN devices
                _ownedDevices.RemoveAll(d => !IsLocalLoopbackDevice(d) && !d.Id.StartsWith("lan-", StringComparison.Ordinal));
                _sharedDevices.Clear();
                if (SelectedDevice is null && _ownedDevices.Count > 0)
                {
                    _selectedDeviceId = _ownedDevices[0].Id;
                }
                _syncStatus = revokedOnServer
                    ? "已退出登录并经服务器吊销令牌（本机去中心化模式）"
                    : "已清除本地 DPAPI 凭证（服务器暂不可达，远端吊销未确认）";
                RebuildSidebar();
                RenderStage();
                if (!revokedOnServer)
                {
                    await ShowInfoDialogAsync("本地已登出（远端吊销未确认）", "已清除本机加密凭证和账号设备列表，但服务器暂不可达，无法确认远端刷新令牌是否已吊销。");
                }
            };
            signedRow.Children.Add(syncMeBtn);
            signedRow.Children.Add(logoutBtn);
            authPanel.Children.Add(signedRow);
        }
        else
        {
            var userBox = new TextBox { Header = "用户名", Text = _loginUsername, PlaceholderText = "例如 kenken" };
            userBox.TextChanged += (_, _) => _loginUsername = userBox.Text;
            var passBox = new PasswordBox { Header = "密码（Argon2id 认证，注册至少 8 位）", Password = _loginPassword };
            passBox.PasswordChanged += (_, _) => _loginPassword = passBox.Password;
            var inviteBox = new TextBox { Header = "邀请码（仅注册时按服务器策略填写）", Text = _loginInviteCode, PlaceholderText = "可选" };
            inviteBox.TextChanged += (_, _) => _loginInviteCode = inviteBox.Text;

            authPanel.Children.Add(userBox);
            authPanel.Children.Add(passBox);
            authPanel.Children.Add(inviteBox);

            var authBtnRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10 };
            var loginBtn = new Button
            {
                Content = _isAuthBusy ? "认证中…" : "登录账号",
                IsEnabled = !_isAuthBusy,
                Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
                Foreground = new SolidColorBrush(Colors.White),
                CornerRadius = new CornerRadius(8),
                Padding = new Thickness(16, 7, 16, 7),
            };
            loginBtn.Click += async (_, _) => await PerformAccountAuthAsync(isRegister: false);

            var registerBtn = new Button
            {
                Content = "注册新账号",
                IsEnabled = !_isAuthBusy,
                CornerRadius = new CornerRadius(8),
                Padding = new Thickness(14, 7, 14, 7),
            };
            registerBtn.Click += async (_, _) => await PerformAccountAuthAsync(isRegister: true);
            authBtnRow.Children.Add(loginBtn);
            authBtnRow.Children.Add(registerBtn);
            authPanel.Children.Add(authBtnRow);
        }
        stack.Children.Add(authCard);

        // Card 2: Legacy Operator Admin Sync (for dev / admin direct queries)
        var card = CreateSectionCard("管理员直连同步（可选 · /api/v1/devices）");
        var panel = (StackPanel)card.Child;

        var uidBox = new TextBox { Header = "用户 ID", Text = _serverUserId, PlaceholderText = "例如 user-alice" };
        uidBox.TextChanged += (_, _) => _serverUserId = uidBox.Text;
        panel.Children.Add(uidBox);

        var tokenBox = new PasswordBox { Header = "Operator Admin Token（可选）", Password = _serverAdminToken, PlaceholderText = "Bearer Token" };
        tokenBox.PasswordChanged += (_, _) => _serverAdminToken = tokenBox.Password;
        panel.Children.Add(tokenBox);

        var syncRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        var syncBtn = new Button
        {
            Content = _isSyncing ? "同步中…" : "管理员同步设备",
            IsEnabled = !_isSyncing,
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
        stack.Children.Add(card);
        return stack;
    }

    private UIElement BuildSettingsDiagnosticsTab()
    {
        var stack = new StackPanel { Spacing = 14 };

        // Opt-in toggles card (OFF by default -> zero disk I/O & zero DirectFlip interference)
        var toggleCard = CreateSectionCard("诊断日志开关（默认关闭 · 零性能开销）");
        var tPanel = (StackPanel)toggleCard.Child;
        tPanel.Children.Add(new TextBlock
        {
            Text = "默认不写盘、不采样，保证正常串流零额外延迟；遇到异常或未覆盖显卡时可手动开启并一键导出脱敏诊断包（自动剥离 Token / 口令 / 密码 / Argon2id 哈希）。",
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            TextWrapping = TextWrapping.Wrap,
        });

        var verboseToggle = new ToggleSwitch
        {
            Header = "开启详细诊断日志（滚动 JSONL：4 MiB × 3）",
            OnContent = "已开启",
            OffContent = "已关闭（默认）",
            IsOn = _diagnostics.VerboseLoggingEnabled,
        };
        verboseToggle.Toggled += (_, _) => _diagnostics.VerboseLoggingEnabled = verboseToggle.IsOn;
        tPanel.Children.Add(verboseToggle);

        var perfToggle = new ToggleSwitch
        {
            Header = "开启串流性能指标记录（2Hz 低频采样）",
            OnContent = "已开启",
            OffContent = "已关闭（默认）",
            IsOn = _diagnostics.PerfRecordingEnabled,
        };
        perfToggle.Toggled += (_, _) => _diagnostics.PerfRecordingEnabled = perfToggle.IsOn;
        tPanel.Children.Add(perfToggle);

        var actionRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10 };
        var exportBtn = new Button
        {
            Content = "导出脱敏诊断包 (.json)",
            Background = new SolidColorBrush(Color.FromArgb(255, 10, 132, 255)),
            Foreground = new SolidColorBrush(Colors.White),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(14, 7, 14, 7),
        };
        exportBtn.Click += async (_, _) =>
        {
            try
            {
                _gpuReport = IntelGpuDiagnostics.Run();
                string path = _diagnostics.ExportDiagnosticBundle(_gpuReport, _rustCore);
                await ShowInfoDialogAsync("脱敏诊断包已导出", $"已生成符合 schemaVersion: 1 规范的脱敏报告：\n{path}");
                RenderStage();
            }
            catch (Exception ex)
            {
                await ShowInfoDialogAsync("导出失败", ex.Message);
            }
        };
        actionRow.Children.Add(exportBtn);

        var openDirBtn = new Button { Content = "打开日志目录", CornerRadius = new CornerRadius(8), Padding = new Thickness(12, 7, 12, 7) };
        openDirBtn.Click += (_, _) =>
        {
            Directory.CreateDirectory(_diagnostics.LogDirectory);
            Process.Start(new ProcessStartInfo("explorer.exe", _diagnostics.LogDirectory) { UseShellExecute = true });
        };
        actionRow.Children.Add(openDirBtn);

        var clearBtn = new Button { Content = "清空内存缓冲", CornerRadius = new CornerRadius(8), Padding = new Thickness(12, 7, 12, 7) };
        clearBtn.Click += (_, _) => { _diagnostics.ClearInMemoryBuffers(); RenderStage(); };
        actionRow.Children.Add(clearBtn);
        tPanel.Children.Add(actionRow);

        if (_diagnostics.LastExportedPath is not null)
        {
            tPanel.Children.Add(new TextBlock
            {
                Text = $"最近导出：{_diagnostics.LastExportedPath}",
                FontSize = 11.5,
                FontFamily = new FontFamily("Cascadia Mono, Consolas"),
                Foreground = new SolidColorBrush(Color.FromArgb(255, 134, 239, 172)),
                TextWrapping = TextWrapping.Wrap,
                IsTextSelectionEnabled = true,
            });
        }
        stack.Children.Add(toggleCard);

        // Hardware & Rust Policy Snapshot card
        var hwCard = CreateSectionCard("实时硬件与策略快照");
        var hwPanel = (StackPanel)hwCard.Child;
        var snap = _diagnostics.RefreshHardwareProfile(_gpuReport, _rustCore);
        hwPanel.Children.Add(CreateKeyValueRow("GPU / LUID", $"{snap.GpuName} ({snap.GpuAdapterLuid})"));
        hwPanel.Children.Add(CreateKeyValueRow("显存 / 进程内存", $"{snap.GpuDedicatedVramGiB:F2} GiB VRAM · 进程 {snap.ProcessWorkingSetMiB:F1} MiB"));
        hwPanel.Children.Add(CreateKeyValueRow("DirectFlip / D3D11VA", $"AllowTearing={snap.DirectFlipAllowTearing} · {snap.D3D11VideoDecoderProfileCount} Profiles"));
        hwPanel.Children.Add(CreateKeyValueRow("Rust Client 策略", $"{snap.RustClientPolicyRule ?? "DefaultProfile"} (max {snap.RustClientMaxFps} FPS)"));
        hwPanel.Children.Add(CreateKeyValueRow("Rust Host 策略", $"{snap.RustHostPolicyRule ?? "DefaultProfile"} (max {snap.RustHostMaxFps} FPS)"));
        stack.Children.Add(hwCard);

        // Recent Logs preview card
        var logs = _diagnostics.GetRecentLogs();
        var logCard = CreateSectionCard($"最近脱敏日志（内存环 {logs.Count} 条 / 性能采样 {_diagnostics.GetRecentPerfSamples().Count} 条）");
        var logPanel = (StackPanel)logCard.Child;
        if (logs.Count == 0)
        {
            logPanel.Children.Add(new TextBlock
            {
                Text = "暂无日志（默认关闭；开启详细日志或出现 WARN/ERROR 后将显示于此）。",
                FontSize = 12,
                Foreground = new SolidColorBrush(Color.FromArgb(255, 161, 161, 170)),
            });
        }
        else
        {
            string preview = string.Join("\n", logs.TakeLast(15).Select(l => $"[{l.Level}] [{l.Category}] {l.Message}"));
            logPanel.Children.Add(new TextBlock
            {
                Text = preview,
                FontSize = 11.5,
                FontFamily = new FontFamily("Cascadia Mono, Consolas"),
                Foreground = new SolidColorBrush(Color.FromArgb(255, 212, 212, 216)),
                TextWrapping = TextWrapping.Wrap,
                IsTextSelectionEnabled = true,
            });
        }
        stack.Children.Add(logCard);

        return stack;
    }

    // MARK: - Intel Arc / GPU Hardware Diagnostics Stage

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
            string gpuName = _gpuReport.PrimaryGpu?.Description ?? "";
            _rustClientPolicyVerdict = _rustCore.EvaluateGpuPolicy("client", "windows", gpuName);
            _rustHostPolicyVerdict = _rustCore.EvaluateGpuPolicy("host", "windows", gpuName);
            _diagnostics.RefreshHardwareProfile(_gpuReport, _rustCore);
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
        d3dPanel.Children.Add(CreateKeyValueRow("Adapter LUID", _gpuReport.PrimaryGpu?.AdapterLuidHex ?? "N/A"));
        d3dPanel.Children.Add(CreateKeyValueRow("当前显示模式", _gpuReport.PrimaryDisplay.DisplayLabel));
        d3dPanel.Children.Add(CreateKeyValueRow("厂商 / 设备 ID", _gpuReport.PrimaryGpu is { } g ? $"{g.VendorName} (0x{g.VendorId:X4} / 0x{g.DeviceId:X4})" : "N/A"));
        d3dPanel.Children.Add(CreateKeyValueRow("独立显存 (VRAM)", _gpuReport.PrimaryGpu is { } g2 ? $"{g2.DedicatedVramGb:F2} GB" : "N/A"));
        d3dPanel.Children.Add(CreateKeyValueRow("D3D11 硬件设备", _gpuReport.D3D11HardwareDeviceOk ? $"通过 ({_gpuReport.D3D11FeatureLevel})" : $"失败 ({_gpuReport.ErrorMessage})"));
        d3dPanel.Children.Add(CreateKeyValueRow("DXGI Allow Tearing (DirectFlip)", _gpuReport.AllowTearingDirectFlipReady ? "支持（可启用零拷贝 Independent Flip）" : "未支持"));
        d3dPanel.Children.Add(CreateKeyValueRow("D3D11VA 解码配置总数", $"{_gpuReport.D3D11VideoDecoderProfileCount} 个硬件解码 Profile"));
        d3dPanel.Children.Add(CreateKeyValueRow("共享 Rust 核心 (kfr_core.dll)", $"ABI v{_rustCore.CoreAbiVersion} · StreamAPI={(_rustCore.StreamApiReady ? "已就绪" : "未就绪")} · MTU L1={_rustCore.LanPacketSizeBytes}B / L2={_rustCore.RelayPacketSizeBytes}B"));
        d3dPanel.Children.Add(CreateKeyValueRow("Rust 策略引擎匹配规则", $"{_rustClientPolicyVerdict.MatchedRuleId ?? "DefaultProfile"} (Max {_rustClientPolicyVerdict.MaxFps} FPS) — {_rustClientPolicyVerdict.Note}"));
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

    // MARK: - All Devices Stage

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
            bool canPlay = CanLaunchDevice(device);
            var connectBtn = new Button
            {
                Content = canPlay ? "进入远控" : "待认证",
                Background = new SolidColorBrush(canPlay && device.IsOnline
                    ? Color.FromArgb(255, 10, 132, 255)
                    : Color.FromArgb(255, 82, 82, 91)),
                Foreground = new SolidColorBrush(Colors.White),
                CornerRadius = new CornerRadius(7),
                IsEnabled = device.IsOnline && canPlay,
            };
            connectBtn.Click += async (_, _) => await LaunchSessionAsync(device, viewOnly: false);

            var openBtn = new Button { Content = "详情", CornerRadius = new CornerRadius(7) };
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

    // MARK: - Session Lifecycle (Real Zero-Copy D3D11 Window + Session-Scoped Rust C ABI)

    private static bool IsLocalLoopbackDevice(DeviceItem device) =>
        string.Equals(device.Id, "local-this-windows", StringComparison.Ordinal);

    private static bool CanLaunchDevice(DeviceItem device) =>
        IsLocalLoopbackDevice(device)
        || (!string.IsNullOrWhiteSpace(device.ObservedAddress)
            && !string.IsNullOrWhiteSpace(device.LanDirectSpkiPin));

    private async Task LaunchSessionAsync(DeviceItem device, bool viewOnly)
    {
        if (!device.IsOnline) return;
        if (!CanLaunchDevice(device))
        {
            await ShowInfoDialogAsync(
                AppStrings.IsEnglish ? "Device Not Verified" : "尚未完成设备验证",
                AppStrings.IsEnglish
                    ? $"Please verify \"{device.DisplayName}\" in Assist & LAN Direct first."
                    : $"请先在「远程协助与局域网直连」中通过 6 位验证码连接「{device.DisplayName}」。");
            return;
        }

        // For saved LAN devices restored after restart (whose 60s single-use session_id expired),
        // prompt seamlessly for the remote 6-digit code and re-verify against the pinned fingerprint!
        if (!IsLocalLoopbackDevice(device) && string.IsNullOrWhiteSpace(device.LanDirectSessionId))
        {
            string hostIp = LanDirectClient.ExtractHostPart(device.ObservedAddress ?? "");
            var refreshed = await PromptReauthLanDeviceAsync(device, hostIp);
            if (refreshed is null) return;
            device = refreshed;
        }

        if (!_activeSessions.TryGetValue(device.Id, out var session))
        {
            foreach (var oldId in _activeSessions.Keys.ToList())
            {
                DisconnectDevice(oldId);
            }

            string sid = device.LanDirectSessionId ?? $"sess-{Guid.NewGuid():N}";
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
            _diagnostics.Log("INFO", "session", $"启动会话 {sid} -> {device.DisplayName} ({_settings.CodecDisplayName} {_settings.TargetFps} FPS)", _rustCore);
        }

        _selectedDeviceId = device.Id;
        _stageMode = StageMode.DeviceDetail;
        RebuildSidebar();
        RenderStage();

        OpenOrActivateStreamWindow(session);
    }

    private async Task<DeviceItem?> PromptReauthLanDeviceAsync(DeviceItem device, string hostIp)
    {
        var codeBox = new TextBox
        {
            PlaceholderText = AppStrings.T("assist.code_placeholder"),
            MaxLength = 6,
        };
        var body = new StackPanel { Spacing = 10 };
        body.Children.Add(new TextBlock
        {
            Text = AppStrings.T("stream.reauth_desc"),
            FontSize = 12.5,
            TextWrapping = TextWrapping.Wrap,
        });
        body.Children.Add(codeBox);

        var dialog = new ContentDialog
        {
            Title = AppStrings.F("stream.reauth_title", device.DisplayName),
            Content = body,
            PrimaryButtonText = AppStrings.T("stream.reauth_btn"),
            CloseButtonText = AppStrings.T("action.cancel"),
            DefaultButton = ContentDialogButton.Primary,
            RequestedTheme = ElementTheme.Dark,
            XamlRoot = Content.XamlRoot,
        };
        if (await dialog.ShowAsync() != ContentDialogResult.Primary) return null;

        string code = codeBox.Text.Trim();
        var res = await _lanDirect.ConnectAsync($"{hostIp}:52888", code);
        if (!res.Ok || res.Response is not { Accepted: true } resp)
        {
            string msg = res.Response?.Reason switch
            {
                "incoming_disabled" => "对方暂未开启「允许协助」。",
                "incorrect_passcode" => "6 位验证码错误，请核对对方屏幕上的验证码。",
                "rate_limited" => "连续错误过多，请 30 秒后再试。",
                _ => res.ErrorMessage ?? "连接验证失败。",
            };
            await ShowInfoDialogAsync(AppStrings.IsEnglish ? "Verification Failed" : "连接验证失败", msg);
            return null;
        }

        var updated = new DeviceItem
        {
            Id = device.Id,
            DisplayName = string.IsNullOrWhiteSpace(resp.HostDisplayName) ? device.DisplayName : resp.HostDisplayName,
            Platform = device.Platform,
            IsOnline = true,
            Route = ConnectionRoute.L1DirectUdp,
            ObservedAddress = $"{hostIp}:52889",
            LanDirectSpkiPin = resp.SpkiSha256Hex,
            LanDirectSessionId = resp.SessionId,
            ResolutionHint = AppStrings.T("stage.lan_ready_hint"),
        };
        _ownedDevices.RemoveAll(d => d.Id == updated.Id);
        _ownedDevices.Add(updated);
        _prefs.UpsertLanDevice(updated, hostIp, resp.SpkiSha256Hex);
        return updated;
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
            _gpuReport.PrimaryDisplay.RefreshHz,
            _rustCore,
            _rustClientPolicyVerdict,
            _diagnostics,
            closedSessionId =>
            {
                DispatcherQueue.TryEnqueue(() =>
                {
                    _openStreamWindows.Remove(session.Device.Id);
                    _activeSessions.Remove(session.Device.Id);
                    _rustCore.Disconnect(closedSessionId);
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
        string? sessionId = _activeSessions.TryGetValue(deviceId, out var s) ? s.Id : null;
        if (_openStreamWindows.TryGetValue(deviceId, out var win))
        {
            _openStreamWindows.Remove(deviceId);
            win.Close();
        }
        _activeSessions.Remove(deviceId);
        _rustCore.Disconnect(sessionId);
        _rustSessionSnapshot = _rustCore.GetSnapshot();
        RebuildSidebar();
        RenderStage();
    }

    private string ApplyStreamSettingsToCore()
    {
        // Persist stream settings cleanly across app restarts
        _prefs.Data.CodecIndex = (int)_settings.Codec;
        _prefs.Data.TargetFps = _settings.TargetFps;
        _prefs.Data.BitrateKbps = _settings.BitrateKbps;
        _prefs.Data.ServerUrl = _settings.ServerUrl;
        _prefs.Save();

        // Propagate target FPS immediately to any live SwapChainPanel / DirectFlip capture loop
        foreach (var win in _openStreamWindows.Values)
        {
            win.UpdateTargetFps(_settings.TargetFps);
        }

        string? activeSid = SelectedDevice is { } dev && _activeSessions.TryGetValue(dev.Id, out var s)
            ? s.Id
            : _activeSessions.Values.FirstOrDefault()?.Id;
        if (string.IsNullOrEmpty(activeSid))
        {
            return "已保存为本地默认偏好（当前无运行中会话，下次建连时自动生效）";
        }

        int rc = _rustCore.UpdateCaptureSettings(_settings, _gpuReport.PrimaryDisplay.Width, _gpuReport.PrimaryDisplay.Height, activeSid);
        if (rc == 0)
        {
            _rustSessionSnapshot = _rustCore.GetSnapshot();
            return $"已热更新至运行中共享 Rust 会话与采集循环 ({activeSid})";
        }
        if (rc == -4)
        {
            return "已保存为本地偏好，但所选会话已非当前活跃 Rust 会话（-4）";
        }

        _diagnostics.Log("WARN", "stream", $"Rust 核心拒绝参数更新：{_rustCore.LastError}", _rustCore);
        return $"本地偏好已记录，但共享 Rust 核心拒绝应用：{_rustCore.LastError ?? $"错误码 {rc}"}";
    }

    private async Task SyncFromServerAsync()
    {
        string uid = _serverUserId.Trim();
        if (string.IsNullOrEmpty(uid))
        {
            await ShowInfoDialogAsync("提示", "请先在「设置 → 网络」中填写用户 ID 后再同步服务端设备。");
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
                // Preserve local host and locally verified LAN Direct devices across signaling syncs
                var preservedLocal = _ownedDevices
                    .Where(d => IsLocalLoopbackDevice(d) || d.Id.StartsWith("lan-", StringComparison.Ordinal))
                    .ToList();
                var serverIds = owned.Select(d => d.Id).ToHashSet(StringComparer.Ordinal);
                _ownedDevices.Clear();
                foreach (var local in preservedLocal)
                {
                    if (!serverIds.Contains(local.Id)) _ownedDevices.Add(local);
                }
                _ownedDevices.AddRange(owned);
            }
            _sharedDevices.Clear();
            _sharedDevices.AddRange(shared);
            _syncStatus = $"已同步 {_ownedDevices.Count} 台自有 / {_sharedDevices.Count} 台共享设备";
            if (SelectedDevice is null && _ownedDevices.Count > 0)
            {
                _selectedDeviceId = _ownedDevices[0].Id;
            }
            _diagnostics.Log("INFO", "sync", _syncStatus, _rustCore);
        }
        catch (Exception ex)
        {
            _syncStatus = "同步失败";
            _diagnostics.Log("ERROR", "sync", ex.Message, _rustCore);
            await ShowInfoDialogAsync("同步失败", ex.Message);
        }
        finally
        {
            _isSyncing = false;
            RebuildSidebar();
            RenderStage();
        }
    }

    // MARK: - Dialogs & Helpers

    private async Task ShowCustomCodeDialogAsync()
    {
        var input = new TextBox
        {
            PlaceholderText = "请输入 6 位纯数字自定义验证码",
            Text = _customAssistCode,
            MaxLength = 6,
        };
        var dialog = new ContentDialog
        {
            Title = "设置自定义 6 位验证码",
            Content = input,
            PrimaryButtonText = "保存",
            CloseButtonText = "取消",
            RequestedTheme = ElementTheme.Dark,
            XamlRoot = Content.XamlRoot,
        };
        var res = await dialog.ShowAsync();
        if (res == ContentDialogResult.Primary)
        {
            string digits = new([.. input.Text.Where(char.IsAsciiDigit)]);
            if (LanDirectClient.IsValidSixDigitCode(digits))
            {
                _customAssistCode = digits;
                _lanDirect.SaveCustomCode(_localAssistId, _customAssistCode);
                await SyncActivePasscodeToDaemonAsync();
                RenderStage();
            }
            else
            {
                await ShowInfoDialogAsync("格式错误", "自定义验证码必须为 6 位纯数字。");
            }
        }
    }

    private string? GetActiveEffectivePasscode() => _passcodePolicy switch
    {
        AssistPasscodePolicy.CustomOnly => LanDirectClient.IsValidSixDigitCode(_customAssistCode) ? _customAssistCode : null,
        _ => _temporaryAssistCode,
    };

    private async Task EnsureHostDaemonListeningAsync()
    {
        if (_isDaemonStarting) return;
        _isDaemonStarting = true;
        _daemonStartupError = null;
        if (_stageMode is StageMode.RemoteAssist or StageMode.Settings) RenderStage();

        try
        {
            string bootCode = GetActiveEffectivePasscode() ?? _temporaryAssistCode;
            bool wantIncomingOn = _prefs.Data.IncomingAssistEnabled;
            var (status, err) = await _daemonIpc.EnsureListeningAsync(bootCode, "0.0.0.0:52888", startIncomingDisabled: !wantIncomingOn);
            _daemonStatus = status;
            _daemonStartupError = err;
            if (status is { Running: true })
            {
                if (_daemonIpc.OwnsDaemonProcess)
                {
                    _daemonSyncedPasscode = bootCode;
                }
                else if (wantIncomingOn && !status.IncomingEnabled)
                {
                    var en = await _daemonIpc.SetIncomingEnabledAsync(true);
                    if (en.Ok && en.Status is not null) _daemonStatus = en.Status;
                }

                // Always start UDP :52889 media publisher whenever incoming assist is active!
                if (_daemonStatus is { IncomingEnabled: true })
                {
                    await SyncActivePasscodeToDaemonAsync();
                    StartMediaHostIfReady();
                }

                _diagnostics.Log("INFO", "daemon_ipc", $"本机服务就绪 (PID={_daemonStatus!.Pid}, incoming={_daemonStatus.IncomingEnabled}, mediaHost={_mediaHost.IsRunning})", _rustCore);
            }
            else if (!string.IsNullOrEmpty(err))
            {
                _diagnostics.Log("WARN", "daemon_ipc", $"本机服务启动失败：{err}", _rustCore);
            }
        }
        finally
        {
            _isDaemonStarting = false;
            if (_stageMode is StageMode.RemoteAssist or StageMode.Settings) RenderStage();
        }
    }

    private static string? ComputeCertSpkiHex(string certPemPath)
    {
        try
        {
            using var cert = X509Certificate2.CreateFromPemFile(certPemPath);
            byte[] spki = cert.PublicKey.ExportSubjectPublicKeyInfo();
            return Convert.ToHexStringLower(SHA256.HashData(spki));
        }
        catch
        {
            return null;
        }
    }

    private (string CertPath, string KeyPath, string? MismatchError) ResolveHostIdentityPaths()
    {
        string expectedSpki = _daemonStatus?.SpkiSha256Hex?.Trim().ToLowerInvariant() ?? "";

        var candidates = new List<(string Cert, string Key)>();
        if (!string.IsNullOrWhiteSpace(_daemonStatus?.CertPath) && !string.IsNullOrWhiteSpace(_daemonStatus?.KeyPath))
        {
            candidates.Add((_daemonStatus.CertPath, _daemonStatus.KeyPath));
        }
        string userIdDir = System.IO.Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "KenFutRemote",
            "identity");
        candidates.Add((System.IO.Path.Combine(userIdDir, "lan-direct-cert.pem"), System.IO.Path.Combine(userIdDir, "lan-direct-key.pem")));

        string sysIdDir = System.IO.Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData),
            "KenFutRemote",
            "identity");
        candidates.Add((System.IO.Path.Combine(sysIdDir, "lan-direct-cert.pem"), System.IO.Path.Combine(sysIdDir, "lan-direct-key.pem")));

        foreach (var (cert, key) in candidates)
        {
            if (!File.Exists(cert) || !File.Exists(key)) continue;
            string? actualSpki = ComputeCertSpkiHex(cert);
            if (string.IsNullOrEmpty(expectedSpki) ||
                string.Equals(actualSpki, expectedSpki, StringComparison.OrdinalIgnoreCase))
            {
                return (cert, key, null);
            }
        }

        return ("", "",
            "本机系统服务（:52888）与桌面客户端使用了不同的安全证书（或系统服务证书目录拒绝普通用户读取），已阻止启动不匹配的画面端口 :52889，避免对端连接报错。请点击「一键同步证书与服务」完成统一。");
    }

    private void StartMediaHostIfReady()
    {
        var (certPath, keyPath, mismatchErr) = ResolveHostIdentityPaths();
        _mediaHostCertMismatchError = mismatchErr;
        if (!string.IsNullOrEmpty(mismatchErr))
        {
            _mediaHost.Stop();
            _diagnostics.Log("ERROR", "media_host", mismatchErr, _rustCore);
            return;
        }
        bool ok = _mediaHost.Start(
            certPath,
            keyPath,
            (uint)_gpuReport.PrimaryDisplay.Width,
            (uint)_gpuReport.PrimaryDisplay.Height,
            (ushort)Math.Clamp(_gpuReport.PrimaryDisplay.RefreshHz, 60, 165));
        if (!ok)
        {
            _mediaHostCertMismatchError = "无法绑定 UDP :52889 画面推流端口，请检查是否被其他进程占用。";
            _diagnostics.Log("ERROR", "media_host", $"启动 UDP :52889 媒体推流失败 (cert={certPath})", _rustCore);
        }
    }

    private UIElement BuildCertMismatchBanner()
    {
        var banner = new Border
        {
            CornerRadius = new CornerRadius(11),
            Background = new SolidColorBrush(Color.FromArgb(30, 239, 68, 68)),
            BorderBrush = new SolidColorBrush(Color.FromArgb(90, 239, 68, 68)),
            BorderThickness = new Thickness(1),
            Padding = new Thickness(16, 11, 16, 11),
        };
        var grid = new Grid { ColumnSpacing = 12 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var col = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
        col.Children.Add(new TextBlock
        {
            Text = AppStrings.IsEnglish ? "Host Certificate Out of Sync with Background Service" : "检测到后台系统服务与桌面端证书不一致（会导致对端无法连接画面）",
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 252, 165, 165)),
        });
        col.Children.Add(new TextBlock
        {
            Text = _mediaHostCertMismatchError ?? "",
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 228, 228, 231)),
            TextWrapping = TextWrapping.Wrap,
        });
        grid.Children.Add(col);

        var fixBtn = new Button
        {
            Content = AppStrings.IsEnglish ? "Sync Service & Fix" : "一键同步证书与服务",
            Background = new SolidColorBrush(Color.FromArgb(255, 220, 38, 38)),
            Foreground = new SolidColorBrush(Colors.White),
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            CornerRadius = new CornerRadius(7),
            Padding = new Thickness(14, 6, 14, 6),
            VerticalAlignment = VerticalAlignment.Center,
        };
        fixBtn.Click += async (_, _) => await LaunchElevatedServiceInstallerAsync(uninstall: false);
        Grid.SetColumn(fixBtn, 1);
        grid.Children.Add(fixBtn);

        banner.Child = grid;
        return banner;
    }

    private async Task<bool> SyncActivePasscodeToDaemonAsync()
    {
        string? code = GetActiveEffectivePasscode();
        if (!LanDirectClient.IsValidSixDigitCode(code))
        {
            _daemonSyncedPasscode = null;
            if (_daemonStatus is { IncomingEnabled: true })
            {
                var off = await _daemonIpc.SetIncomingEnabledAsync(false);
                if (off.Ok && off.Status is not null) _daemonStatus = off.Status;
            }
            return false;
        }
        var res = await _daemonIpc.SetPasscodeAsync(code!);
        if (res.Ok && res.Status is not null)
        {
            _daemonStatus = res.Status;
            _daemonSyncedPasscode = code;
            _diagnostics.Log("INFO", "daemon_ipc", "已通过 Named Pipe IPC 确认同步 6 位协助口令至 kfrd", _rustCore);
            return true;
        }
        _daemonSyncedPasscode = null;
        _diagnostics.Log("WARN", "daemon_ipc", $"IPC 同步口令失败：{res.Error}", _rustCore);
        return false;
    }

    private async Task PerformAccountAuthAsync(bool isRegister)
    {
        if (_isAuthBusy) return;
        if (string.IsNullOrWhiteSpace(_loginUsername) || string.IsNullOrEmpty(_loginPassword))
        {
            await ShowInfoDialogAsync("提示", "请填写用户名和密码。");
            return;
        }
        _isAuthBusy = true;
        RenderStage();
        try
        {
            var dto = isRegister
                ? await _accountAuth.RegisterAsync(_settings.ServerUrl, _loginUsername, _loginPassword, _loginInviteCode)
                : await _accountAuth.LoginAsync(_settings.ServerUrl, _loginUsername, _loginPassword);
            _loginPassword = "";
            _syncStatus = $"已登录：{dto.User.Username}";
            _diagnostics.Log("INFO", "auth", $"账号登录成功：{dto.User.Username} ({dto.User.Id})", _rustCore);
            await SyncMyAccountDevicesAsync();
        }
        catch (Exception ex)
        {
            _diagnostics.Log("WARN", "auth", ex.Message, _rustCore);
            await ShowInfoDialogAsync(isRegister ? "注册失败" : "登录失败", ex.Message);
        }
        finally
        {
            _isAuthBusy = false;
            RenderStage();
        }
    }

    private async Task SyncMyAccountDevicesAsync()
    {
        _isSyncing = true;
        RenderStage();
        try
        {
            var (owned, shared) = await _accountAuth.ListMyDevicesAsync();
            var preservedLocal = _ownedDevices
                .Where(d => IsLocalLoopbackDevice(d) || d.Id.StartsWith("lan-", StringComparison.Ordinal))
                .ToList();
            var serverIds = owned.Select(d => d.Id).ToHashSet(StringComparer.Ordinal);
            _ownedDevices.Clear();
            foreach (var local in preservedLocal)
            {
                if (!serverIds.Contains(local.Id)) _ownedDevices.Add(local);
            }
            _ownedDevices.AddRange(owned);
            _sharedDevices.Clear();
            _sharedDevices.AddRange(shared);
            _syncStatus = $"已同步账号设备（{owned.Count} 自有 / {shared.Count} 共享）";
        }
        catch (Exception ex)
        {
            _syncStatus = "账号同步失败";
            await ShowInfoDialogAsync("同步失败", ex.Message);
        }
        finally
        {
            _isSyncing = false;
            RebuildSidebar();
            RenderStage();
        }
    }

    private async Task LaunchElevatedServiceInstallerAsync(bool uninstall)
    {
        // Prefer script bundled alongside executable (`Scripts\install-windows-service.ps1`), then repo fallback
        string? scriptPath = System.IO.Path.Combine(AppContext.BaseDirectory, "Scripts", "install-windows-service.ps1");
        if (!File.Exists(scriptPath))
        {
            scriptPath = null;
            var dir = new DirectoryInfo(AppContext.BaseDirectory);
            for (int i = 0; i < 8 && dir is not null; i++)
            {
                string candidate = System.IO.Path.Combine(dir.FullName, "scripts", "install-windows-service.ps1");
                if (File.Exists(candidate)) { scriptPath = candidate; break; }
                dir = dir.Parent;
            }
        }
        if (scriptPath is null)
        {
            await ShowInfoDialogAsync("未找到安装脚本", "未找到 Scripts\\install-windows-service.ps1。");
            return;
        }
        try
        {
            // Release app-managed listener before elevated installer binds UDP :52888 & Named Pipe
            if (_daemonIpc.OwnsDaemonProcess)
            {
                await _daemonIpc.ShutdownAsync();
                _daemonStatus = null;
                _daemonSyncedPasscode = null;
            }

            string userIdentityDir = System.IO.Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "KenFutRemote",
                "identity");
            string args = uninstall
                ? $"-ExecutionPolicy Bypass -File \"{scriptPath}\" -Uninstall"
                : $"-ExecutionPolicy Bypass -File \"{scriptPath}\" -SourceIdentityDir \"{userIdentityDir}\"";
            using var proc = Process.Start(new ProcessStartInfo("powershell.exe", args)
            {
                UseShellExecute = true,
                Verb = "runas",
            });
            if (proc is not null)
            {
                await proc.WaitForExitAsync();
            }
            _mediaHostCertMismatchError = null;
            _permissions.RefreshNoPrompt();
            await EnsureHostDaemonListeningAsync();
            RenderStage();
        }
        catch (Exception ex)
        {
            await ShowInfoDialogAsync("提权启动失败", $"已取消或无法启动 UAC 提权安装：{ex.Message}");
        }
    }

    private async Task ShowPortForwardCheckDialogAsync()
    {
        var portBox = new TextBox
        {
            Header = "测试远端目标端口（经 kfr_core.dll 策略校验，禁止转发 :47990）",
            PlaceholderText = "例如 8080 或 47990",
            Text = "8080",
        };
        var dialog = new ContentDialog
        {
            Title = "QUIC 端口映射（kfr-portfwd-v1）",
            Content = portBox,
            PrimaryButtonText = "校验端口",
            CloseButtonText = "关闭",
            RequestedTheme = ElementTheme.Dark,
            XamlRoot = Content.XamlRoot,
        };
        var res = await dialog.ShowAsync();
        if (res == ContentDialogResult.Primary)
        {
            if (ushort.TryParse(portBox.Text.Trim(), out ushort port))
            {
                var (valid, reason) = _rustCore.ValidatePortForward(port);
                await ShowInfoDialogAsync(
                    valid ? $"端口 :{port} 允许转发" : $"端口 :{port} 被拦截",
                    valid
                        ? $"共享 Rust 核心校验通过（kfr_core_port_forward_validate = 0），可通过 kfr-portfwd-v1 隧道映射。"
                        : $"共享 Rust 安全策略拦截：{reason}");
            }
            else
            {
                await ShowInfoDialogAsync("无效端口", "请输入 1 ~ 65535 之间的端口号。");
            }
        }
    }

    private static string FormatAssistId(string rawId)
    {
        string digits = new([.. rawId.Where(char.IsAsciiDigit)]);
        return digits.Length == 9 ? $"{digits[..3]} {digits[3..6]} {digits[6..9]}" : rawId;
    }

    private string GetDisplayedAssistCode()
    {
        string raw = _passcodePolicy switch
        {
            AssistPasscodePolicy.CustomOnly => LanDirectClient.IsValidSixDigitCode(_customAssistCode) ? _customAssistCode : "未设置",
            _ => _temporaryAssistCode,
        };
        return _showCodePlaintext ? raw : "••••••";
    }

    private static void CopyTextToClipboard(string text)
    {
        var pkg = new DataPackage();
        pkg.SetText(text);
        Clipboard.SetContent(pkg);
    }

    private static Button CreateSegmentButton(string title, bool isSelected, Action onClick)
    {
        var btn = new Button
        {
            Content = title,
            FontSize = 12.5,
            FontWeight = isSelected ? FontWeights.SemiBold : FontWeights.Normal,
            Foreground = new SolidColorBrush(isSelected ? Colors.White : Color.FromArgb(255, 161, 161, 170)),
            Background = new SolidColorBrush(isSelected ? Color.FromArgb(255, 10, 132, 255) : Color.FromArgb(255, 39, 39, 42)),
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(14, 6, 14, 6),
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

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

    private UIElement BuildPermissionMissingBanner()
    {
        var snap = _permissions.Snapshot;
        var missingPorts = new List<string>();
        if (!snap.FirewallUdp52888Allowed) missingPorts.Add("UDP 52888 (验证)");
        if (!snap.FirewallUdp52889Allowed) missingPorts.Add("UDP 52889 (媒体流)");

        var banner = new Border
        {
            CornerRadius = new CornerRadius(11),
            Background = new SolidColorBrush(Color.FromArgb(28, 251, 146, 60)),
            BorderBrush = new SolidColorBrush(Color.FromArgb(85, 251, 146, 60)),
            BorderThickness = new Thickness(1),
            Padding = new Thickness(16, 11, 16, 11),
        };
        var grid = new Grid { ColumnSpacing = 12 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var textCol = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
        textCol.Children.Add(new TextBlock
        {
            Text = $"尚有 {snap.MissingRequiredCount} 项 Windows 局域网防火墙权限未放行",
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 253, 186, 116)),
        });
        textCol.Children.Add(new TextBlock
        {
            Text = $"缺少 {string.Join("、", missingPorts)}，其他设备（如 Mac）将无法直连本机。仅放行专用/家庭网络，不开放公共 Wi-Fi。",
            FontSize = 12,
            Foreground = new SolidColorBrush(Color.FromArgb(255, 212, 212, 216)),
            TextWrapping = TextWrapping.Wrap,
        });
        Grid.SetColumn(textCol, 0);
        grid.Children.Add(textCol);

        var fixBtn = new Button
        {
            Content = "一键授权放行",
            Background = new SolidColorBrush(Color.FromArgb(255, 234, 88, 12)),
            Foreground = new SolidColorBrush(Colors.White),
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            CornerRadius = new CornerRadius(7),
            Padding = new Thickness(14, 6, 14, 6),
            VerticalAlignment = VerticalAlignment.Center,
        };
        fixBtn.Click += async (_, _) => await RunFirewallAuthorizationAsync();
        Grid.SetColumn(fixBtn, 1);
        grid.Children.Add(fixBtn);

        banner.Child = grid;
        return banner;
    }

    private async Task MaybePromptFirstRunPermissionsAsync()
    {
        var snap = _permissions.RefreshNoPrompt();
        if (snap.AllLanFirewallRulesReady || _permissions.FirstRunPromptCompleted)
        {
            return;
        }
        _permissions.MarkFirstRunPromptCompleted();
        await PromptFirewallAuthorizationAsync("首次使用：一键配置 Windows 局域网通信权限");
    }

    private async Task PromptFirewallAuthorizationAsync(string title)
    {
        var dialog = new ContentDialog
        {
            Title = title,
            Content =
                "为了让局域网内的其他设备（例如 Mac）能顺利发现并连接本机，KenFutRemote 需要在 Windows 防火墙中仅针对「专用 / 家庭网络」放行以下端口：\n\n" +
                "• UDP 52888 — TLS 1.3 指纹认证与 6 位验证码校验\n" +
                "• UDP 52889 — 端到端加密（E2EE）实时视频与键鼠流\n\n" +
                "点击「立即授权」将弹出一次 Windows UAC 确认框，全程自动配置（绝不开放公共 Wi-Fi）。",
            PrimaryButtonText = "立即一键授权",
            CloseButtonText = "稍后在设置中配置",
            DefaultButton = ContentDialogButton.Primary,
            RequestedTheme = ElementTheme.Dark,
            XamlRoot = Content.XamlRoot,
        };
        var res = await dialog.ShowAsync();
        if (res == ContentDialogResult.Primary)
        {
            await RunFirewallAuthorizationAsync();
        }
    }

    private async Task RunFirewallAuthorizationAsync()
    {
        var (ok, msg) = await _permissions.RequestLanFirewallAuthorizationAsync();
        _diagnostics.Log(ok ? "INFO" : "WARN", "permissions", msg, _rustCore);
        RenderStage();
        await ShowInfoDialogAsync(ok ? "防火墙权限已就绪" : "防火墙配置未完成", msg);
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
        string gpuName = _gpuReport.PrimaryGpu?.Description ?? "";
        _rustClientPolicyVerdict = _rustCore.EvaluateGpuPolicy("client", "windows", gpuName);
        _rustHostPolicyVerdict = _rustCore.EvaluateGpuPolicy("host", "windows", gpuName);
        _stageMode = StageMode.GpuDiagnostics;
        RebuildSidebar();
        RenderStage();
    }
    private void OnSettingsClick(object sender, RoutedEventArgs e) { _stageMode = StageMode.Settings; RebuildSidebar(); RenderStage(); }
}
