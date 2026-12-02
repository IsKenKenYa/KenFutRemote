// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin WinUI 3 shell container: ZERO business logic or persistence — delegates ALL state, identity,
// Ed25519 unattended pairing, and single-cert host hosting (:52888 + :52889) to shared Rust `kfr_core.dll`.

using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Media;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.SystemSetup;
using KenFutRemote.WinUI.Views;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics;
using WinRT.Interop;

namespace KenFutRemote.WinUI;

public sealed partial class MainWindow : Window
{
    private const string LocalSelfId = "local-this-windows";
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE = 20;

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private enum RouteKind { DeviceDetail, DirectDevices, AllDevices, RemoteAssist, Settings }

    // Shared Rust core + thin native system helpers
    private readonly KfrUnifiedStoreClient _store;
    private readonly RustCoreControllerClient _rustCore;
    private readonly WindowsUnifiedHost _unifiedHost;
    private readonly WindowsSystemSetupManager _systemSetup;
    private readonly WindowsDiagnosticsManager _diagnostics;
    private readonly AccountAuthClient _accountAuth;
    private readonly GpuDiagnosticReport _gpuReport;
    private readonly RustPolicyVerdictDto? _clientPolicy;
    private readonly RustPolicyVerdictDto? _hostPolicy;

    // UI State
    private KfrAppStateDto _state;
    private readonly List<DeviceItem> _serverOwned = [];
    private readonly List<DeviceItem> _sharedDevices = [];
    private RouteKind _route = RouteKind.DeviceDetail;
    private string _selectedDeviceId = LocalSelfId;
    private int _settingsTab;
    private bool _ownedExpanded = true;
    private bool _sharedExpanded = true;
    private bool _assistExpanded = true;
    private string _tempAssistCode;
    private bool _showAssistCode = true;

    private ActiveStreamSession? _activeSession;
    private StreamSessionWindow? _streamWindow;

    public MainWindow()
    {
        InitializeComponent();

        // 1. Open SINGLE Rust state store (<LOCALAPPDATA>\KenFutRemote\kfr-state.json + identity\)
        _store = new KfrUnifiedStoreClient();
        _state = _store.GetState();
        AppStrings.CurrentLanguage = _state.Preferences.Language;

        _rustCore = new RustCoreControllerClient();
        _systemSetup = new WindowsSystemSetupManager();
        _diagnostics = new WindowsDiagnosticsManager(_store.Info.DataDir, _state.Preferences.DiagnosticsOptIn);
        _accountAuth = new AccountAuthClient(_store.Info.DataDir);
        _gpuReport = IntelGpuDiagnostics.Run();

        string gpuName = _gpuReport.PrimaryGpu?.Description ?? "Unknown GPU";
        if (_rustCore.IsLoaded)
        {
            _clientPolicy = _rustCore.EvaluateGpuPolicy("client", "windows", gpuName);
            _hostPolicy = _rustCore.EvaluateGpuPolicy("host", "windows", gpuName);
        }

        _tempAssistCode = GenerateSixDigitCode();
        _unifiedHost = new WindowsUnifiedHost(msg => _diagnostics.Log("INFO", "host", msg, _rustCore));

        ConfigureWindowChrome();
        StartUnifiedHostInProcess();
        ApplySidebarLocalization();
        RebuildSidebar();
        RenderStage();

        Closed += (_, _) => ShutdownCleanly();
    }

    private void ConfigureWindowChrome()
    {
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(HeaderDragSpacer);
        AppWindow.Resize(new SizeInt32(1140, 720));

        string icoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (File.Exists(icoPath)) AppWindow.SetIcon(icoPath);
        string logoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "logo.svg");
        if (File.Exists(logoPath)) BrandLogoImage.Source = new SvgImageSource(new Uri(logoPath));

        int dark = 1;
        DwmSetWindowAttribute(WindowNative.GetWindowHandle(this), DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));
        if (AppWindow.TitleBar is { } tb)
        {
            tb.ButtonBackgroundColor = Windows.UI.Color.FromArgb(0, 0, 0, 0);
            tb.ButtonInactiveBackgroundColor = Windows.UI.Color.FromArgb(0, 0, 0, 0);
            tb.ButtonForegroundColor = Windows.UI.Color.FromArgb(255, 220, 220, 225);
        }
    }

    private void StartUnifiedHostInProcess()
    {
        if (!_store.IsOpen) return;
        uint w = (uint)Math.Max(1280, _gpuReport.PrimaryDisplay.Width);
        uint h = (uint)Math.Max(720, _gpuReport.PrimaryDisplay.Height);
        ushort maxFps = (ushort)Math.Clamp(_gpuReport.PrimaryDisplay.RefreshHz, 60, 240);
        _unifiedHost.Start(_store, Environment.MachineName, _tempAssistCode, w, h, maxFps);
        _systemSetup.RefreshFast();
    }

    private void ShutdownCleanly()
    {
        _streamWindow?.Close();
        _streamWindow = null;
        _unifiedHost.Dispose();
        _rustCore.Dispose();
        _store.Dispose();
    }

    // MARK: - Device Projection (Pure Projection from Rust `kfr-state.json`)

    private DeviceItem LocalDeviceItem => new()
    {
        Id = LocalSelfId,
        DisplayName = Environment.MachineName,
        Platform = DevicePlatform.Windows,
        IsOnline = true,
        Route = ConnectionRoute.L1DirectUdp,
        ResolutionHint = _gpuReport.PrimaryDisplay.DisplayLabel,
        GpuHint = _gpuReport.PrimaryGpu?.Description,
    };

    private List<DeviceItem> BuildOwnedDevices()
    {
        var list = new List<DeviceItem> { LocalDeviceItem };
        foreach (var h in _state.SavedHosts)
        {
            list.Add(new DeviceItem
            {
                Id = h.Id,
                DisplayName = h.DisplayName,
                Platform = ParsePlatform(h.Platform),
                IsOnline = true,
                Route = ConnectionRoute.L1DirectUdp,
                ObservedAddress = h.Endpoint,
                LanDirectSpkiPin = h.SpkiSha256Hex,
                ResolutionHint = h.Paired ? "已配对 · 免码直连" : "局域网直连",
            });
        }
        foreach (var s in _serverOwned)
        {
            if (list.All(x => !string.Equals(x.Id, s.Id, StringComparison.OrdinalIgnoreCase))) list.Add(s);
        }
        return list;
    }

    private StreamSettings CurrentStreamSettings() => new()
    {
        Codec = _state.Preferences.PreferredCodec.ToLowerInvariant() switch
        {
            "h264" => VideoCodec.H264,
            "av1" => VideoCodec.Av1,
            _ => VideoCodec.Hevc,
        },
        TargetFps = _state.Preferences.TargetFps,
        BitrateKbps = _state.Preferences.BitrateMbps * 1000,
        ServerUrl = _state.Preferences.ServerUrl,
    };

    // MARK: - Sidebar & Header Rendering

    private void ApplySidebarLocalization()
    {
        OwnedSectionTitle.Text = AppStrings.T("nav.my_devices");
        SharedSectionTitle.Text = AppStrings.T("nav.shared_devices");
        AssistSectionTitle.Text = AppStrings.T("nav.remote_assist");
    }

    private void RebuildSidebar()
    {
        OwnedDevicesPanel.Children.Clear();
        if (_ownedExpanded)
        {
            foreach (var d in BuildOwnedDevices())
            {
                bool active = _route == RouteKind.DeviceDetail && _selectedDeviceId == d.Id;
                OwnedDevicesPanel.Children.Add(SidebarButton(d.DisplayName, "\uE7F4", active, true, () =>
                {
                    _route = RouteKind.DeviceDetail;
                    _selectedDeviceId = d.Id;
                    RebuildSidebar();
                    RenderStage();
                }));
            }
            OwnedDevicesPanel.Children.Add(SidebarButton(AppStrings.T("nav.add_direct"), "\uE710", _route == RouteKind.DirectDevices, false, () =>
            {
                _route = RouteKind.DirectDevices; RebuildSidebar(); RenderStage();
            }));
            OwnedDevicesPanel.Children.Add(SidebarButton(AppStrings.T("nav.all_devices"), "\uF0E2", _route == RouteKind.AllDevices, false, () =>
            {
                _route = RouteKind.AllDevices; RebuildSidebar(); RenderStage();
            }));
        }

        SharedDevicesPanel.Children.Clear();
        if (_sharedExpanded)
        {
            if (_sharedDevices.Count == 0)
                SharedDevicesPanel.Children.Add(new TextBlock { Text = AppStrings.T("nav.no_shared"), FontSize = 12, Foreground = UiFactory.MutedText, Margin = new Thickness(12, 4, 0, 4) });
            else
            {
                foreach (var d in _sharedDevices)
                {
                    bool active = _route == RouteKind.DeviceDetail && _selectedDeviceId == d.Id;
                    SharedDevicesPanel.Children.Add(SidebarButton(d.DisplayName, "\uE7F4", active, d.IsOnline, () =>
                    {
                        _route = RouteKind.DeviceDetail; _selectedDeviceId = d.Id; RebuildSidebar(); RenderStage();
                    }));
                }
            }
        }

        AssistPanel.Children.Clear();
        if (_assistExpanded)
        {
            AssistPanel.Children.Add(SidebarButton(AppStrings.T("nav.start_assist"), "\uE710", _route == RouteKind.RemoteAssist, false, () =>
            {
                _route = RouteKind.RemoteAssist; RebuildSidebar(); RenderStage();
            }));
            AssistPanel.Children.Add(SidebarButton(AppStrings.T("nav.settings"), "\uE713", _route == RouteKind.Settings, false, () =>
            {
                _route = RouteKind.Settings; RebuildSidebar(); RenderStage();
            }));
        }
    }

    private static Button SidebarButton(string label, string glyph, bool active, bool showOnlineDot, Action onClick)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        if (showOnlineDot)
            row.Children.Add(new Border { Width = 6, Height = 6, CornerRadius = new CornerRadius(3), Background = UiFactory.SuccessGreen, VerticalAlignment = VerticalAlignment.Center });
        row.Children.Add(new FontIcon { Glyph = glyph, FontSize = 13, Foreground = active ? UiFactory.PrimaryBlue : UiFactory.MutedText });
        row.Children.Add(new TextBlock { Text = label, FontSize = 13, Foreground = active ? UiFactory.WhiteText : UiFactory.SubtleText, TextTrimming = TextTrimming.CharacterEllipsis });

        var btn = new Button
        {
            Content = row,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Background = active ? UiFactory.Brush(0x2F, 0x31, 0x36) : UiFactory.Brush(0, 0, 0, 0),
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(10, 7, 10, 7),
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private UIElement? BuildSystemHealthBannerIfNeeded()
    {
        var snap = _systemSetup.Snapshot;
        if (!snap.NeedsAttention && _unifiedHost.IsRunning) return null;

        bool hasConflict = snap.HasLegacyConflict || !_unifiedHost.IsRunning;
        var row = new Grid { ColumnSpacing = 12 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var left = new StackPanel { Spacing = 3 };
        left.Children.Add(UiFactory.Title(
            hasConflict
                ? (AppStrings.IsEnglish ? "Legacy background process or port conflict detected" : "检测到旧版后台进程占用端口，点击一键清理即可恢复")
                : AppStrings.T("fw.banner_title"),
            13.5));
        left.Children.Add(UiFactory.Caption(
            hasConflict
                ? (_unifiedHost.LastError ?? "检测到旧版 kfrd.exe 或 ProgramData 目录残留，清理后本应用将在单进程内统一监听 :52888 与 :52889。")
                : AppStrings.T("fw.banner_desc"),
            UiFactory.Brush(0xFE, 0xCA, 0xCA)));
        row.Children.Add(left);

        var fixBtn = UiFactory.PrimaryButton(
            hasConflict ? (AppStrings.IsEnglish ? "Clean & Fix (UAC)" : "一键清理并修复") : AppStrings.T("fw.banner_btn"),
            null!);
        fixBtn.Background = hasConflict ? UiFactory.DangerRed : UiFactory.PrimaryBlue;
        fixBtn.Click += async (_, _) =>
        {
            fixBtn.IsEnabled = false;
            var res = await RunSystemFixAsync(hasConflict);
            fixBtn.IsEnabled = true;
            if (!res.Ok)
            {
                await UiFactory.ShowMessageAsync(Content.XamlRoot, res.Summary,
                    string.IsNullOrWhiteSpace(res.Details) ? $"退出码：{res.ExitCode}" : res.Details, AppStrings.T("action.ok"));
            }
        };
        Grid.SetColumn(fixBtn, 1);
        row.Children.Add(fixBtn);

        return UiFactory.Card(row, new Thickness(16, 12, 16, 12),
            hasConflict ? UiFactory.Brush(0x3B, 0x16, 0x19) : UiFactory.Brush(0x16, 0x26, 0x3D),
            hasConflict ? UiFactory.Brush(0x99, 0x1B, 0x1B) : UiFactory.Brush(0x1D, 0x4E, 0xD8));
    }

    private void RenderStage()
    {
        _state = _store.GetState();
        HeaderLeftHost.Children.Clear();
        MainStageHost.Children.Clear();
        var banner = BuildSystemHealthBannerIfNeeded();
        var allOwned = BuildOwnedDevices();

        switch (_route)
        {
            case RouteKind.DeviceDetail:
            {
                var device = allOwned.Concat(_sharedDevices).FirstOrDefault(d => d.Id == _selectedDeviceId) ?? LocalDeviceItem;
                HeaderLeftHost.Children.Add(UiFactory.Pill(AppStrings.T("status.online"), UiFactory.Brush(0x14, 0x53, 0x2D), UiFactory.Brush(0x86, 0xEF, 0xAC)));
                HeaderLeftHost.Children.Add(UiFactory.Title(device.DisplayName, 16));

                bool paired = device.ObservedAddress is not null &&
                              _state.SavedHosts.Any(h => h.Endpoint == device.ObservedAddress && h.Paired);
                var session = _activeSession?.Device.Id == device.Id ? _activeSession : null;
                MainStageHost.Children.Add(DeviceStageView.BuildDetail(
                    device, session, CurrentStreamSettings(), paired, device.Id == LocalSelfId, banner,
                    (dev, perm) => _ = ConnectToDeviceAsync(dev, perm),
                    () => _streamWindow?.Activate(),
                    DisconnectActiveSession,
                    dev =>
                    {
                        if (dev.ObservedAddress is not null) _store.RemoveHost(dev.ObservedAddress);
                        _selectedDeviceId = LocalSelfId;
                        _state = _store.GetState();
                        RebuildSidebar();
                        RenderStage();
                    }));
                break;
            }
            case RouteKind.DirectDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("direct.title"), 16));
                MainStageHost.Children.Add(DirectDevicesView.Build(
                    _state, banner,
                    PairAndSaveHostAsync,
                    host =>
                    {
                        _route = RouteKind.DeviceDetail;
                        _selectedDeviceId = host.Id;
                        RebuildSidebar();
                        RenderStage();
                        var item = BuildOwnedDevices().FirstOrDefault(d => d.Id == host.Id);
                        if (item is not null) _ = ConnectToDeviceAsync(item, SharePermission.Control);
                    },
                    ep => { _store.RemoveHost(ep); _state = _store.GetState(); RebuildSidebar(); RenderStage(); },
                    pub =>
                    {
                        if (!_store.RevokePairedClient(pub))
                        {
                            _ = UiFactory.ShowMessageAsync(Content.XamlRoot, "撤销失败", "无法持久化撤销结果，请稍后重试。", AppStrings.T("action.ok"));
                        }
                        _state = _store.GetState();
                        RenderStage();
                    }));
                break;

            case RouteKind.AllDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.all_devices"), 16));
                var pairedSet = _state.SavedHosts.Where(h => h.Paired).Select(h => h.Endpoint).ToHashSet(StringComparer.OrdinalIgnoreCase);
                MainStageHost.Children.Add(DeviceStageView.BuildAllDevices(
                    allOwned, pairedSet,
                    d => { _route = RouteKind.DeviceDetail; _selectedDeviceId = d.Id; RebuildSidebar(); RenderStage(); },
                    (d, p) => _ = ConnectToDeviceAsync(d, p)));
                break;

            case RouteKind.RemoteAssist:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.remote_assist"), 16));
                MainStageHost.Children.Add(RemoteAssistView.Build(
                    _state, $"{DetectLocalLanIp()}:52888", _unifiedHost.IsRunning, _unifiedHost.LastError,
                    _tempAssistCode, _showAssistCode, banner,
                    on => { _state.Preferences.AllowRemoteAssist = on; SaveAndPushAssistPrefs(); RenderStage(); },
                    on => { _state.Preferences.AllowUnattendedPaired = on; SaveAndPushAssistPrefs(); RenderStage(); },
                    () => { _showAssistCode = !_showAssistCode; RenderStage(); },
                    () => { _tempAssistCode = GenerateSixDigitCode(); PushAssistConfigToHost(); RenderStage(); },
                    pol => { _state.Preferences.AssistCodePolicy = pol; SaveAndPushAssistPrefs(); RenderStage(); },
                    () => _ = EditCustomAssistCodeAsync(),
                    TemporaryAssistConnectAsync));
                break;

            case RouteKind.Settings:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.preferences"), 16));
                MainStageHost.Children.Add(SettingsView.Build(
                    _settingsTab, _state, _store.Info, _systemSetup.Snapshot,
                    _unifiedHost.IsRunning, _unifiedHost.LastError,
                    _gpuReport, _clientPolicy, _hostPolicy, _accountAuth, _diagnostics,
                    tab => { _settingsTab = tab; RenderStage(); },
                    prefs =>
                    {
                        _store.UpdatePreferences(prefs);
                        _state = _store.GetState();
                        AppStrings.CurrentLanguage = _state.Preferences.Language;
                        PushAssistConfigToHost();
                        ApplySidebarLocalization();
                        RebuildSidebar();
                        RenderStage();
                    },
                    RunSystemFixAsync,
                    () => { _systemSetup.RefreshFast(); if (!_unifiedHost.IsRunning) StartUnifiedHostInProcess(); RenderStage(); },
                    AccountAuthAsync,
                    async () => { await _accountAuth.LogoutAsync(); _serverOwned.Clear(); _sharedDevices.Clear(); RebuildSidebar(); RenderStage(); },
                    () => Task.FromResult(_diagnostics.ExportDiagnosticBundle(_gpuReport, _rustCore))));
                break;
        }
    }

    // MARK: - Core Actions (Zero-Code Unattended Connect, Pairing, Assist, System Setup)

    private async Task ConnectToDeviceAsync(DeviceItem device, SharePermission permission)
    {
        if (device.Id == LocalSelfId)
        {
            OpenStreamWindow(device, permission);
            return;
        }

        string endpoint = device.ObservedAddress ?? "";
        if (string.IsNullOrWhiteSpace(endpoint))
        {
            await UiFactory.ShowMessageAsync(Content.XamlRoot, "无法连接", "该设备缺少直连地址。", AppStrings.T("action.ok"));
            return;
        }

        // 1. If this saved host is already permanently paired, try ZERO-CODE Ed25519 unattended connect first!
        //    If not yet paired (e.g. legacy host or unpaired entry), prompt 6-digit code directly so we
        //    never waste a legacy daemon's 5-attempt passcode lockout budget on an empty probe.
        bool isKnownPaired = _state.SavedHosts.Any(h =>
            string.Equals(h.Endpoint, endpoint, StringComparison.OrdinalIgnoreCase) && h.Paired);

        DirectConnectResultDto res;
        if (isKnownPaired)
        {
            res = await _store.DirectConnectAsync(endpoint, passcodeOrNull: null, pairPermanently: false, Environment.MachineName);
            if (res.Ok && !res.Accepted && res.NeedsPasscode)
            {
                string? code = await PromptPairingCodeAsync(device.DisplayName);
                if (code is null) return;
                res = await _store.DirectConnectAsync(endpoint, code, pairPermanently: true, Environment.MachineName);
            }
        }
        else
        {
            string? code = await PromptPairingCodeAsync(device.DisplayName);
            if (code is null) return;
            res = await _store.DirectConnectAsync(endpoint, code, pairPermanently: true, Environment.MachineName);
        }

        if (!res.Ok || !res.Accepted || string.IsNullOrEmpty(res.SessionId))
        {
            string msg = FormatConnectError(res);
            await UiFactory.ShowMessageAsync(Content.XamlRoot, "连接失败", msg, AppStrings.T("action.ok"));
            return;
        }

        _state = _store.GetState();
        RebuildSidebar();
        RenderStage();

        var streamTarget = new DeviceItem
        {
            Id = device.Id,
            DisplayName = string.IsNullOrWhiteSpace(device.DisplayName) ? res.HostDisplayName : device.DisplayName,
            Platform = ParsePlatform(res.HostPlatform),
            IsOnline = true,
            Route = ConnectionRoute.L1DirectUdp,
            ObservedAddress = res.MediaEndpoint,
            LanDirectSpkiPin = res.SpkiSha256Hex,
            LanDirectSessionId = res.SessionId,
        };
        OpenStreamWindow(streamTarget, permission);
    }

    private async Task<(bool Ok, string Message, SavedDirectHostDto? Host)> PairAndSaveHostAsync(string endpoint, string code, string customAlias)
    {
        var res = await _store.DirectConnectAsync(endpoint, code, pairPermanently: true, Environment.MachineName);
        if (!res.Ok || !res.Accepted) return (false, FormatConnectError(res), null);

        if (!string.IsNullOrWhiteSpace(customAlias))
        {
            _store.UpsertHost(new SavedDirectHostDto
            {
                Id = res.Endpoint,
                Endpoint = res.Endpoint,
                DisplayName = customAlias,
                Platform = res.HostPlatform,
                SpkiSha256Hex = res.SpkiSha256Hex,
                Paired = res.Paired,
            });
        }
        _state = _store.GetState();
        var saved = _state.SavedHosts.FirstOrDefault(h => h.Endpoint == res.Endpoint);
        RebuildSidebar();
        RenderStage();
        string msg = res.Paired
            ? $"✓ 已永久配对「{saved?.DisplayName ?? res.HostDisplayName}」，以后点击进入远控免码秒连！"
            : $"✓ 已验证并保存「{saved?.DisplayName ?? res.HostDisplayName}」（对端尚未升级免码协议，升级后自动支持免码）。";
        return (true, msg, saved);
    }

    private async Task<(bool Ok, string Message)> TemporaryAssistConnectAsync(string endpoint, string code)
    {
        if (code.Length != 6 || !code.All(char.IsAsciiDigit))
            return (false, "请输入 6 位数字验证码。");
        var res = await _store.DirectConnectAsync(endpoint, code, pairPermanently: false, Environment.MachineName);
        if (!res.Ok || !res.Accepted || string.IsNullOrEmpty(res.SessionId))
            return (false, FormatConnectError(res));

        var tempDevice = new DeviceItem
        {
            Id = "assist-" + res.Endpoint,
            DisplayName = string.IsNullOrWhiteSpace(res.HostDisplayName) ? res.Endpoint : res.HostDisplayName,
            Platform = ParsePlatform(res.HostPlatform),
            IsOnline = true,
            Route = ConnectionRoute.L1DirectUdp,
            ObservedAddress = res.MediaEndpoint,
            LanDirectSpkiPin = res.SpkiSha256Hex,
            LanDirectSessionId = res.SessionId,
        };
        OpenStreamWindow(tempDevice, SharePermission.Control);
        return (true, $"已进入一次性协助：{tempDevice.DisplayName}");
    }

    private void OpenStreamWindow(DeviceItem device, SharePermission permission)
    {
        DisconnectActiveSession();
        var settings = CurrentStreamSettings();
        string sid = device.LanDirectSessionId ?? Guid.NewGuid().ToString("N");
        _activeSession = new ActiveStreamSession
        {
            Id = sid,
            Device = device,
            Settings = settings,
            EffectivePermission = permission,
            NegotiatedRoute = ConnectionRoute.L1DirectUdp,
        };
        _rustCore.BeginLocalSession(device.Id, sid, ConnectionRoute.L1DirectUdp, settings,
            Math.Max(1280, _gpuReport.PrimaryDisplay.Width), Math.Max(720, _gpuReport.PrimaryDisplay.Height));

        _streamWindow = new StreamSessionWindow(
            _activeSession, _gpuReport.AllowTearingDirectFlipReady, _gpuReport.PrimaryDisplay.RefreshHz,
            _rustCore, _clientPolicy, _diagnostics,
            _ => DispatcherQueue.TryEnqueue(DisconnectActiveSession));
        _streamWindow.Activate();
        RenderStage();
    }

    private void DisconnectActiveSession()
    {
        if (_activeSession is { } s)
        {
            _rustCore.Disconnect(s.Id);
            _activeSession = null;
        }
        if (_streamWindow is { } w)
        {
            _streamWindow = null;
            try { w.Close(); } catch { }
        }
        RenderStage();
    }

    private async Task<ElevatedActionResult> RunSystemFixAsync(bool includeLegacyCleanup)
    {
        var res = includeLegacyCleanup
            ? await _systemSetup.RunCleanupAndFirewallAsync()
            : await _systemSetup.RunSetupFirewallAsync();
        if (res.Ok && !_unifiedHost.IsRunning)
        {
            StartUnifiedHostInProcess();
        }
        RenderStage();
        return res;
    }

    private async Task<string?> PromptPairingCodeAsync(string displayName)
    {
        string? code = await UiFactory.PromptPasscodeAsync(
            Content.XamlRoot,
            AppStrings.F("stream.reauth_title", displayName),
            AppStrings.IsEnglish
                ? "Enter the 6-digit code shown on the remote device once to pair permanently for zero-code access."
                : "首次配对或对端已撤销授权，请输入对方屏幕上的 6 位验证码（完成后将自动记住，以后免码秒连）。",
            AppStrings.T("stream.reauth_btn"),
            AppStrings.T("action.cancel"));
        if (code is null) return null;
        if (code.Length != 6 || !code.All(char.IsAsciiDigit))
        {
            await UiFactory.ShowMessageAsync(Content.XamlRoot, "验证码格式错误", "请输入恰好 6 位数字验证码。", AppStrings.T("action.ok"));
            return null;
        }
        return code;
    }

    private async Task EditCustomAssistCodeAsync()
    {
        string? code = await UiFactory.PromptPasscodeAsync(
            Content.XamlRoot, "设置自定义 6 位验证码",
            "自定义验证码将持久化保存在本机 kfr-state.json 中。", AppStrings.T("action.save"), AppStrings.T("action.cancel"));
        if (code is null) return;
        if (code.Length != 6 || !code.All(char.IsAsciiDigit))
        {
            await UiFactory.ShowMessageAsync(Content.XamlRoot, "格式错误", "请输入恰好 6 位数字。", AppStrings.T("action.ok"));
            return;
        }
        _state.Preferences.CustomAssistCode = code;
        SaveAndPushAssistPrefs();
        RenderStage();
    }

    private void SaveAndPushAssistPrefs()
    {
        _store.UpdatePreferences(_state.Preferences);
        PushAssistConfigToHost();
    }

    private void PushAssistConfigToHost()
    {
        byte pol = _state.Preferences.AssistCodePolicy switch { "custom_only" => 1, "both" => 2, _ => 0 };
        _unifiedHost.UpdateAssistConfig(
            _state.Preferences.AllowRemoteAssist,
            _state.Preferences.AllowUnattendedPaired,
            pol,
            _tempAssistCode,
            _state.Preferences.CustomAssistCode);
    }

    private async Task<(bool Ok, string Msg)> AccountAuthAsync(string url, string user, string pass, string? invite, bool register)
    {
        try
        {
            if (register) await _accountAuth.RegisterAsync(url, user, pass, invite);
            else await _accountAuth.LoginAsync(url, user, pass);
            var (owned, shared) = await _accountAuth.ListMyDevicesAsync();
            _serverOwned.Clear(); _serverOwned.AddRange(owned);
            _sharedDevices.Clear(); _sharedDevices.AddRange(shared);
            RebuildSidebar(); RenderStage();
            return (true, "登录并同步设备成功");
        }
        catch (Exception ex) { return (false, ex.Message); }
    }

    // MARK: - XAML Event Handlers

    private void OnToggleOwnedSection(object sender, RoutedEventArgs e) { _ownedExpanded = !_ownedExpanded; OwnedChevron.Glyph = _ownedExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnToggleSharedSection(object sender, RoutedEventArgs e) { _sharedExpanded = !_sharedExpanded; SharedChevron.Glyph = _sharedExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnToggleAssistSection(object sender, RoutedEventArgs e) { _assistExpanded = !_assistExpanded; AssistChevron.Glyph = _assistExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnAllDevicesClick(object sender, RoutedEventArgs e) { _route = RouteKind.AllDevices; RebuildSidebar(); RenderStage(); }
    private void OnGpuDiagnosticsClick(object sender, RoutedEventArgs e) { _route = RouteKind.Settings; _settingsTab = 4; RebuildSidebar(); RenderStage(); }
    private void OnSettingsClick(object sender, RoutedEventArgs e) { _route = RouteKind.Settings; RebuildSidebar(); RenderStage(); }
    private async void OnSyncClick(object sender, RoutedEventArgs e)
    {
        if (_accountAuth.IsSignedIn)
        {
            try
            {
                var (owned, shared) = await _accountAuth.ListMyDevicesAsync();
                _serverOwned.Clear(); _serverOwned.AddRange(owned);
                _sharedDevices.Clear(); _sharedDevices.AddRange(shared);
            }
            catch { }
        }
        _systemSetup.RefreshFast();
        if (!_unifiedHost.IsRunning) StartUnifiedHostInProcess();
        RebuildSidebar();
        RenderStage();
    }

    private static string FormatConnectError(DirectConnectResultDto res) => res.Reason switch
    {
        "incorrect_passcode" => "6 位验证码不正确，请核对对方屏幕上的最新验证码。",
        "incoming_disabled" => "对方尚未开启「允许协助」，请先在对端打开开关。",
        "rate_limited" => "验证码连续错误次数过多，请等待 30 秒后重试。",
        "unpaired_client" => "本机尚未与对方完成配对（或授权已被撤销），请输入 6 位验证码重新配对。",
        "unattended_disabled" => "对方已关闭「免码无人值守直连」开关。",
        _ => res.Error ?? res.Reason ?? "连接超时或被拒绝。",
    };

    private static DevicePlatform ParsePlatform(string? p) => (p ?? "").ToLowerInvariant() switch
    {
        "macos" => DevicePlatform.Macos,
        "linux" => DevicePlatform.Linux,
        "ios" => DevicePlatform.Ios,
        "android" => DevicePlatform.Android,
        _ => DevicePlatform.Windows,
    };

    private static string GenerateSixDigitCode() => RandomNumberGenerator.GetInt32(0, 1_000_000).ToString("D6");

    private static string DetectLocalLanIp()
    {
        try
        {
            foreach (var ni in NetworkInterface.GetAllNetworkInterfaces())
            {
                if (ni.OperationalStatus != OperationalStatus.Up || ni.NetworkInterfaceType == NetworkInterfaceType.Loopback) continue;
                foreach (var ua in ni.GetIPProperties().UnicastAddresses)
                {
                    if (ua.Address.AddressFamily == AddressFamily.InterNetwork && !IPAddress.IsLoopback(ua.Address))
                        return ua.Address.ToString();
                }
            }
        }
        catch { }
        return "127.0.0.1";
    }
}
