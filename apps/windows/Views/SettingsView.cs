// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin 5-tab Preferences & Hardware Diagnostics view backed by shared Rust `kfr-state.json`.

using System.Diagnostics;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.SystemSetup;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

/// <summary>
/// 主机侧实时状态：权限位图、静态帧率与最近一次声音采集错误全部取自正在运行的 kfr_core 主机，
/// 界面只做回显与下发，不自己维护第二份状态。
/// </summary>
internal sealed record HostLiveState(
    bool Running,
    string? Error,
    ushort GrantedPermissions,
    ushort StaticFps,
    string? AudioError,
    Func<ushort, Task> SetPermissions,
    Action<ushort> SetStaticFps);

internal static class SettingsView
{
    public static UIElement Build(
        int activeTab,
        KfrAppStateDto state,
        StoreInfoDto storeInfo,
        WindowsSystemSnapshot sysSnap,
        HostLiveState host,
        GpuDiagnosticReport gpuReport,
        RustPolicyVerdictDto? clientPolicy,
        RustPolicyVerdictDto? hostPolicy,
        KfrRdBridgeClient rustDesk,
        WindowsDiagnosticsManager diagnostics,
        Action<int> onTabSelect,
        Action<KfrPreferencesDto> onSavePrefs,
        Func<bool, Task<ElevatedActionResult>> onRunSystemFix,
        Action onRefreshSystem,
        Func<Task<string>> onExportDiagnostics,
        Func<KeyboardMapping> readMapping,
        Action<KeyboardMapping> onMappingChanged)
    {
        var root = new StackPanel { Spacing = 16 };

        // Tab Bar
        string[] tabs =
        [
            AppStrings.T("settings.tab_general"),
            AppStrings.T("settings.tab_hardware"),
            AppStrings.T("settings.tab_stream"),
            AppStrings.T("settings.tab_network"),
            AppStrings.T("settings.tab_diagnostics"),
        ];
        var tabRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        for (int i = 0; i < tabs.Length; i++)
        {
            int idx = i;
            var btn = idx == activeTab
                ? UiFactory.PrimaryButton(tabs[i], (_, _) => onTabSelect(idx))
                : UiFactory.SecondaryButton(tabs[i], (_, _) => onTabSelect(idx));
            tabRow.Children.Add(btn);
        }
        root.Children.Add(tabRow);

        switch (activeTab)
        {
            case 0:
                root.Children.Add(BuildGeneralTab(state, storeInfo, onSavePrefs));
                break;
            case 1:
                root.Children.Add(BuildPermissionsTab(sysSnap, host, onRunSystemFix, onRefreshSystem));
                break;
            case 2:
                root.Children.Add(BuildStreamTab(state, host, onSavePrefs));
                var keyboard = UiFactory.SecondaryButton("键盘映射");
                keyboard.Flyout = BuildKeyboardMenu(readMapping, onMappingChanged, isTabStop: true);
                root.Children.Add(keyboard);
                break;
            case 3:
                root.Children.Add(BuildServerTab(rustDesk));
                break;
            default:
                root.Children.Add(BuildDiagnosticsTab(state, gpuReport, clientPolicy, hostPolicy, diagnostics, onSavePrefs, onExportDiagnostics));
                break;
        }

        return root;
    }

    internal static MenuFlyout BuildKeyboardMenu(
        Func<KeyboardMapping> read, Action<KeyboardMapping> change, bool isTabStop)
    {
        var menu = new MenuFlyout();
        var smart = new ToggleMenuFlyoutItem { Text = "智能匹配目标系统", IsTabStop = isTabStop };
        var shortcuts = new ToggleMenuFlyoutItem { Text = "系统快捷键透传", IsTabStop = isTabStop };
        smart.Click += (_, _) => change(read() with { SmartMatch = smart.IsChecked });
        shortcuts.Click += (_, _) => change(read() with { PassSystemShortcuts = shortcuts.IsChecked });
        menu.Items.Add(smart);
        menu.Items.Add(shortcuts);
        menu.Items.Add(new MenuFlyoutSeparator());

        string[] labels = ["Ctrl", "Cmd / Win", "Alt / Opt"];
        var choices = new RadioMenuFlyoutItem[labels.Length, labels.Length];
        for (int source = 0; source < labels.Length; source++)
        {
            int input = source;
            var submenu = new MenuFlyoutSubItem { Text = labels[input], IsTabStop = isTabStop };
            for (int target = 0; target < labels.Length; target++)
            {
                var modifier = (StreamModifier)target;
                var item = new RadioMenuFlyoutItem
                {
                    Text = labels[target], GroupName = $"modifier-{input}", IsTabStop = isTabStop,
                };
                item.Click += (_, _) => change(input switch
                {
                    0 => read() with { SmartMatch = false, Ctrl = modifier },
                    1 => read() with { SmartMatch = false, Cmd = modifier },
                    _ => read() with { SmartMatch = false, Alt = modifier },
                });
                choices[input, target] = item;
                submenu.Items.Add(item);
            }
            menu.Items.Add(submenu);
        }

        menu.Opening += (_, _) =>
        {
            var mapping = read();
            smart.IsChecked = mapping.SmartMatch;
            shortcuts.IsChecked = mapping.PassSystemShortcuts;
            choices[0, (int)mapping.Ctrl].IsChecked = true;
            choices[1, (int)mapping.Cmd].IsChecked = true;
            choices[2, (int)mapping.Alt].IsChecked = true;
        };
        return menu;
    }

    private static UIElement BuildGeneralTab(KfrAppStateDto state, StoreInfoDto info, Action<KfrPreferencesDto> onSave)
    {
        var body = new StackPanel { Spacing = 14 };
        body.Children.Add(UiFactory.Title(AppStrings.T("settings.language"), 14.5));

        var langRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var zhBtn = state.Preferences.Language != AppStrings.EnUs
            ? UiFactory.PrimaryButton("简体中文 (zh-CN)", (_, _) => { state.Preferences.Language = AppStrings.ZhCn; onSave(state.Preferences); })
            : UiFactory.SecondaryButton("简体中文 (zh-CN)", (_, _) => { state.Preferences.Language = AppStrings.ZhCn; onSave(state.Preferences); });
        var enBtn = state.Preferences.Language == AppStrings.EnUs
            ? UiFactory.PrimaryButton("English (US)", (_, _) => { state.Preferences.Language = AppStrings.EnUs; onSave(state.Preferences); })
            : UiFactory.SecondaryButton("English (US)", (_, _) => { state.Preferences.Language = AppStrings.EnUs; onSave(state.Preferences); });
        langRow.Children.Add(zhBtn);
        langRow.Children.Add(enBtn);
        body.Children.Add(langRow);

        body.Children.Add(UiFactory.Title(AppStrings.IsEnglish ? "Unified Data Directory" : "唯一统一数据目录", 14));
        body.Children.Add(UiFactory.KeyValueRow(AppStrings.IsEnglish ? "State File" : "状态文件", info.StatePath));
        body.Children.Add(UiFactory.KeyValueRow(AppStrings.IsEnglish ? "Identity Dir" : "安全证书目录", info.IdentityDir));
        string fp = info.SpkiSha256Hex.Length >= 24 ? info.SpkiSha256Hex[..16] + "…" + info.SpkiSha256Hex[^8..] : info.SpkiSha256Hex;
        body.Children.Add(UiFactory.KeyValueRow(AppStrings.IsEnglish ? "TLS Fingerprint" : "本机证书指纹", fp));

        var openDirBtn = UiFactory.SecondaryButton(AppStrings.IsEnglish ? "Open Data Folder" : "打开数据目录", (_, _) =>
        {
            if (Directory.Exists(info.DataDir))
                Process.Start(new ProcessStartInfo("explorer.exe", $"\"{info.DataDir}\"") { UseShellExecute = true });
        });
        body.Children.Add(openDirBtn);
        return UiFactory.Card(body);
    }

    private static UIElement BuildPermissionsTab(
        WindowsSystemSnapshot snap,
        HostLiveState host,
        Func<bool, Task<ElevatedActionResult>> onRunFix,
        Action onRefresh)
    {
        var body = new StackPanel { Spacing = 12 };
        body.Children.Add(UiFactory.Title(AppStrings.IsEnglish ? "Windows Firewall & Host Service" : "Windows 通信权限与本机服务检查", 15));

        body.Children.Add(UiFactory.KeyValueRow(
            AppStrings.IsEnglish ? "Unified QUIC Port (UDP 52888)" : "统一直连与媒体端口 (UDP 52888)",
            snap.Firewall52888Allowed ? "✓ 已放行（专用/域网络）" : "✕ 未放行",
            snap.Firewall52888Allowed ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71)));

        body.Children.Add(UiFactory.KeyValueRow(
            AppStrings.IsEnglish ? "Unified Single-Port Host" : "单端口单证书主机服务",
            host.Running ? "✓ 运行中（认证与媒体共用 UDP :52888 同一证书）" : $"✕ 未运行（{host.Error ?? "端口被占用"}）",
            host.Running ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71)));

        body.Children.Add(UiFactory.KeyValueRow(
            AppStrings.IsEnglish ? "Legacy Daemon / Dir" : "旧版残留后台 / 目录",
            snap.HasLegacyConflict
                ? $"⚠ 检测到残留（旧 kfrd={snap.StaleKfrdRunning}, ProgramData={snap.StaleProgramDataExists}）"
                : "✓ 无残留冲突",
            snap.HasLegacyConflict ? UiFactory.Brush(0xFB, 0xBF, 0x24) : UiFactory.SuccessGreen));

        var logBox = UiFactory.Caption("", UiFactory.MutedText);
        logBox.Visibility = Visibility.Collapsed;

        var btnRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10, Margin = new Thickness(0, 6, 0, 0) };
        var fixBtn = UiFactory.PrimaryButton(
            snap.HasLegacyConflict
                ? (AppStrings.IsEnglish ? "Clean Legacy & Fix Firewall (UAC)" : "一键清理旧后台并放行防火墙")
                : (AppStrings.IsEnglish ? "Allow Firewall Rules (UAC)" : "一键授权放行防火墙"),
            null!);
        fixBtn.Click += async (_, _) =>
        {
            fixBtn.IsEnabled = false;
            logBox.Text = AppStrings.IsEnglish ? "Running elevated setup…" : "正在执行 UAC 提权配置…";
            logBox.Foreground = UiFactory.MutedText;
            logBox.Visibility = Visibility.Visible;

            var res = await onRunFix(snap.HasLegacyConflict);
            fixBtn.IsEnabled = true;
            logBox.Text = string.IsNullOrWhiteSpace(res.Details)
                ? $"{res.Summary} (ExitCode={res.ExitCode})"
                : $"{res.Summary} (ExitCode={res.ExitCode})\n{res.Details}";
            logBox.Foreground = res.Ok ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71);
        };
        btnRow.Children.Add(fixBtn);
        btnRow.Children.Add(UiFactory.SecondaryButton(AppStrings.IsEnglish ? "Refresh Status" : "立即刷新状态", (_, _) => onRefresh()));
        body.Children.Add(btnRow);
        body.Children.Add(logBox);

        var cards = new StackPanel { Spacing = 14 };
        cards.Children.Add(UiFactory.Card(body));

        // 主机未运行时权限开关无法生效，此时不渲染任何假开关，只保留上面的服务状态说明。
        if (host.Running) cards.Children.Add(UiFactory.Card(BuildHostPermissionBody(host)));
        return cards;
    }

    /// <summary>
    /// 六个真实生效的权限开关：读取主机当前授予的位图，切换后立刻调用 kfr_core_host_set_permissions。
    /// </summary>
    private static StackPanel BuildHostPermissionBody(HostLiveState host)
    {
        var body = new StackPanel { Spacing = 10 };
        body.Children.Add(UiFactory.Title(AppStrings.T("perm.title"), 14.5));
        body.Children.Add(UiFactory.Caption(AppStrings.T("perm.hint")));

        ushort current = host.GrantedPermissions;
        (ushort Bit, string Key)[] entries =
        [
            (KfrStreamNative.PermInput, "perm.input"),
            (KfrStreamNative.PermAudio, "perm.audio"),
            (KfrStreamNative.PermClipboard, "perm.clipboard"),
            (KfrStreamNative.PermFileTransfer, "perm.file_transfer"),
            (KfrStreamNative.PermPortForward, "perm.port_forward"),
            (KfrStreamNative.PermPrivacyMode, "perm.privacy_mode"),
        ];

        foreach ((ushort bit, string key) in entries)
        {
            bool granted = (current & bit) != 0;
            body.Children.Add(ToggleRow(AppStrings.T(key), granted, async isOn =>
            {
                ushort updated = isOn ? (ushort)(current | bit) : (ushort)(current & ~bit);
                current = updated;
                await host.SetPermissions(updated);
            }));
        }

        if (!string.IsNullOrWhiteSpace(host.AudioError))
            body.Children.Add(UiFactory.Caption(AppStrings.F("host.audio_error", host.AudioError), UiFactory.Brush(0xFB, 0xBF, 0x24)));
        return body;
    }

    private static Grid ToggleRow(string label, bool isOn, Action<bool> onChanged)
    {
        var row = new Grid { Margin = new Thickness(0, 2, 0, 2) };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.Children.Add(new TextBlock
        {
            Text = label,
            FontSize = 12.5,
            Foreground = UiFactory.SubtleText,
            VerticalAlignment = VerticalAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
        });
        var toggle = new ToggleSwitch { IsOn = isOn, OnContent = "", OffContent = "", MinWidth = 0, VerticalAlignment = VerticalAlignment.Center };
        toggle.Toggled += (_, _) => onChanged(toggle.IsOn);
        Grid.SetColumn(toggle, 1);
        row.Children.Add(toggle);
        return row;
    }

    private static UIElement BuildStreamTab(KfrAppStateDto state, HostLiveState host, Action<KfrPreferencesDto> onSave)
    {
        var body = new StackPanel { Spacing = 14 };
        body.Children.Add(UiFactory.Title(AppStrings.IsEnglish ? "Video Codec, FPS & Bitrate" : "画质与串流参数", 15));

        var codecRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (string c in new[] { "auto", "hevc", "av1", "h264" })
        {
            string label = c switch { "auto" => "Auto (HEVC→AV1→H.264)", "hevc" => "HEVC", "av1" => "AV1", _ => "H.264" };
            bool selected = string.Equals(state.Preferences.PreferredCodec, c, StringComparison.OrdinalIgnoreCase);
            codecRow.Children.Add(selected
                ? UiFactory.PrimaryButton(label, (_, _) => { state.Preferences.PreferredCodec = c; onSave(state.Preferences); })
                : UiFactory.SecondaryButton(label, (_, _) => { state.Preferences.PreferredCodec = c; onSave(state.Preferences); }));
        }
        body.Children.Add(codecRow);

        var fpsRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (ushort fps in new ushort[] { 60, 120, 144, 165, 240 })
        {
            bool selected = state.Preferences.TargetFps == fps;
            RoutedEventHandler apply = (_, _) => { state.Preferences.TargetFps = fps; onSave(state.Preferences); };
            var button = selected ? UiFactory.PrimaryButton("", apply) : UiFactory.SecondaryButton("", apply);
            UiFactory.SetMetricLabel(button, $"{fps} FPS");
            fpsRow.Children.Add(button);
        }
        body.Children.Add(fpsRow);

        var brLabel = UiFactory.Caption($"{(AppStrings.IsEnglish ? "Target Bitrate" : "目标码率")}: {state.Preferences.BitrateMbps} Mbps", UiFactory.SubtleText);
        var slider = new Slider { Minimum = 4, Maximum = 500, StepFrequency = 2, Value = Math.Clamp(state.Preferences.BitrateMbps, (ushort)4, (ushort)500) };
        slider.ValueChanged += (_, e) => brLabel.Text = $"{(AppStrings.IsEnglish ? "Target Bitrate" : "目标码率")}: {(int)e.NewValue} Mbps";
        var saveBr = UiFactory.SecondaryButton(AppStrings.T("action.save"), (_, _) =>
        {
            state.Preferences.BitrateMbps = (ushort)Math.Clamp((int)slider.Value, 4, 500);
            onSave(state.Preferences);
        });
        body.Children.Add(brLabel);
        body.Children.Add(slider);
        body.Children.Add(saveBr);

        body.Children.Add(BuildStaticFpsBlock(host));
        return UiFactory.Card(body);
    }

    /// <summary>静态画面帧率：直接读写正在运行的主机，主机未运行时不渲染滑块。</summary>
    private static StackPanel BuildStaticFpsBlock(HostLiveState host)
    {
        var block = new StackPanel { Spacing = 8, Margin = new Thickness(0, 8, 0, 0) };
        block.Children.Add(UiFactory.Title(AppStrings.T("settings.static_fps"), 14));
        block.Children.Add(UiFactory.Caption(AppStrings.T("settings.static_fps_hint")));

        if (!host.Running)
        {
            block.Children.Add(UiFactory.Caption(AppStrings.T("settings.static_fps_offline"), UiFactory.Brush(0xFB, 0xBF, 0x24)));
            return block;
        }

        int currentFps = Math.Clamp((int)host.StaticFps, 1, 15);
        var label = UiFactory.Caption(AppStrings.F("settings.static_fps_value", currentFps), UiFactory.SubtleText);
        var slider = new Slider { Minimum = 1, Maximum = 15, StepFrequency = 1, Value = currentFps };
        slider.ValueChanged += (_, e) => label.Text = AppStrings.F("settings.static_fps_value", (int)e.NewValue);
        var save = UiFactory.SecondaryButton(AppStrings.T("action.save"), (_, _) =>
            host.SetStaticFps((ushort)Math.Clamp((int)slider.Value, 1, 15)));

        block.Children.Add(label);
        block.Children.Add(slider);
        block.Children.Add(save);
        return block;
    }

    private static UIElement BuildServerTab(KfrRdBridgeClient bridge)
    {
        var body = new StackPanel { Spacing = 12 };
        body.Children.Add(UiFactory.Title("RustDesk 兼容四件套服务器配置", 15));
        var idServer = new TextBox { Header = "ID 服务器" };
        var relayServer = new TextBox { Header = "中继服务器" };
        var apiServer = new TextBox { Header = "API 服务器" };
        var key = new TextBox { Header = "公钥 Key" };
        var status = UiFactory.Caption("");
        bool busy = false;
        void ShowStatus(string message, bool success = false)
        {
            status.Text = message;
            status.Foreground = success ? UiFactory.SuccessGreen : UiFactory.SubtleText;
            status.Visibility = Visibility.Visible;
        }

        void Apply(RustDeskServerConfig config)
        {
            idServer.Text = config.IdServer;
            relayServer.Text = config.RelayServer;
            apiServer.Text = config.ApiServer;
            key.Text = config.Key;
        }

        async Task UpdateAsync(bool save)
        {
            if (busy) return;
            busy = true;
            idServer.IsEnabled = relayServer.IsEnabled = apiServer.IsEnabled = key.IsEnabled = false;
            try
            {
                var draft = new RustDeskServerConfig(idServer.Text.Trim(), relayServer.Text.Trim(),
                    apiServer.Text.Trim(), key.Text.Trim());
                var result = await Task.Run(() => save ? bridge.SetServerConfig(draft) : bridge.GetServerConfig());
                Apply(result);
                ShowStatus(save ? "已保存服务器配置。" : "已读取服务器配置。", success: true);
            }
            catch (Exception error) { ShowStatus(error.Message); }
            finally
            {
                idServer.IsEnabled = relayServer.IsEnabled = apiServer.IsEnabled = key.IsEnabled = true;
                busy = false;
            }
        }

        body.Children.Add(UiFactory.SecondaryButton("一键粘贴配置", async (_, _) =>
        {
            if (busy) return;
            try
            {
                var clipboard = Windows.ApplicationModel.DataTransfer.Clipboard.GetContent();
                string? data = clipboard.Contains(Windows.ApplicationModel.DataTransfer.StandardDataFormats.Text)
                    ? await clipboard.GetTextAsync() : null;
                if (busy) return;
                if (!RustDeskServerConfig.TryParse(data, out var parsed))
                    throw new KfrRdBridgeException("配置格式不正确，请检查四项服务器配置。");
                Apply(parsed);
                ShowStatus("已填入服务器配置，请检查后保存。", success: true);
            }
            catch (Exception error) { ShowStatus(error.Message); }
        }));
        body.Children.Add(idServer);
        body.Children.Add(relayServer);
        body.Children.Add(apiServer);
        body.Children.Add(key);
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        actions.Children.Add(UiFactory.SecondaryButton("读取配置", async (_, _) => await UpdateAsync(false)));
        actions.Children.Add(UiFactory.PrimaryButton("保存", async (_, _) => await UpdateAsync(true)));
        body.Children.Add(actions);
        body.Children.Add(status);
        body.Loaded += async (_, _) => await UpdateAsync(false);
        return new StackPanel { Spacing = 14, Children = { UiFactory.Card(body), BuildRustDeskAccountCard(bridge) } };
    }

    private static UIElement BuildRustDeskAccountCard(KfrRdBridgeClient bridge)
    {
        var body = new StackPanel { Spacing = 10 };
        body.Children.Add(UiFactory.Title("RustDesk 账号", 15));
        var username = new TextBox { Header = "用户名" };
        var password = new PasswordBox { Header = "密码" };
        var totp = new TextBox { Header = "动态验证码（可选）" };
        var status = UiFactory.Caption("");
        var login = UiFactory.PrimaryButton("登录", null!);
        var logout = UiFactory.SecondaryButton("退出登录");
        void DisplayAccount()
        {
            bool signedIn = bridge.AccountName is not null;
            username.Visibility = password.Visibility = totp.Visibility = login.Visibility =
                signedIn ? Visibility.Collapsed : Visibility.Visible;
            logout.Visibility = signedIn ? Visibility.Visible : Visibility.Collapsed;
            status.Text = bridge.AccountName is { } account ? $"已登录　{account}" : "";
        }

        async Task UpdateAccountAsync(bool signOut)
        {
            string user = username.Text.Trim();
            string secret = password.Password;
            string code = totp.Text.Trim();
            if (!signOut && (user.Length == 0 || secret.Length == 0))
            {
                status.Text = "请输入用户名和密码。";
                return;
            }
            login.IsEnabled = logout.IsEnabled = false;
            try
            {
                await Task.Run(() =>
                {
                    if (signOut) bridge.Logout();
                    else bridge.Login(user, secret, code);
                });
                password.Password = totp.Text = "";
                DisplayAccount();
            }
            catch (Exception error) { status.Text = error.Message; }
            finally { login.IsEnabled = logout.IsEnabled = true; }
        }
        login.Click += async (_, _) => await UpdateAccountAsync(false);
        logout.Click += async (_, _) => await UpdateAccountAsync(true);
        body.Children.Add(username);
        body.Children.Add(password);
        body.Children.Add(totp);
        body.Children.Add(login);
        body.Children.Add(logout);
        body.Children.Add(status);
        DisplayAccount();
        return UiFactory.Card(body);
    }

    private static UIElement BuildDiagnosticsTab(
        KfrAppStateDto state,
        GpuDiagnosticReport gpu,
        RustPolicyVerdictDto? clientPolicy,
        RustPolicyVerdictDto? hostPolicy,
        WindowsDiagnosticsManager diag,
        Action<KfrPreferencesDto> onSave,
        Func<Task<string>> onExport)
    {
        var stack = new StackPanel { Spacing = 14 };

        var gpuBody = new StackPanel { Spacing = 8 };
        gpuBody.Children.Add(UiFactory.Title(AppStrings.T("nav.gpu_diag"), 15));
        gpuBody.Children.Add(UiFactory.KeyValueRow("GPU", gpu.PrimaryGpu?.Description ?? "Unknown"));
        gpuBody.Children.Add(UiFactory.KeyValueRow("VRAM / D3D11", $"{gpu.PrimaryGpu?.DedicatedVramGb:F2} GiB · {gpu.D3D11FeatureLevel} · {gpu.D3D11VideoDecoderProfileCount} D3D11VA Profiles"));
        gpuBody.Children.Add(UiFactory.KeyValueRow("显示器", $"{gpu.PrimaryDisplay.DisplayLabel} · Tearing={gpu.AllowTearingDirectFlipReady}"));
        if (clientPolicy is not null)
            gpuBody.Children.Add(UiFactory.KeyValueRow("Client 策略", $"{clientPolicy.MatchedRuleId ?? "Default"} (Max {clientPolicy.MaxFps} FPS)"));
        if (hostPolicy is not null)
            gpuBody.Children.Add(UiFactory.KeyValueRow("Host 策略", $"{hostPolicy.MatchedRuleId ?? "Default"} (Max {hostPolicy.MaxFps} FPS)"));
        stack.Children.Add(UiFactory.Card(gpuBody));

        var logBody = new StackPanel { Spacing = 10 };
        logBody.Children.Add(UiFactory.Title(AppStrings.IsEnglish ? "Opt-In Diagnostics & Export" : "诊断日志与一键脱敏导出", 14.5));
        var optToggle = new ToggleSwitch
        {
            IsOn = state.Preferences.DiagnosticsOptIn,
            Header = AppStrings.IsEnglish ? "Record verbose logs & 2Hz stream telemetry" : "手动开启详细诊断日志与 2Hz 性能采样（默认关闭）",
        };
        optToggle.Toggled += (_, _) =>
        {
            state.Preferences.DiagnosticsOptIn = optToggle.IsOn;
            diag.VerboseLoggingEnabled = optToggle.IsOn;
            diag.PerfRecordingEnabled = optToggle.IsOn;
            onSave(state.Preferences);
        };
        logBody.Children.Add(optToggle);

        var exportStatus = UiFactory.Caption("");
        exportStatus.Visibility = Visibility.Collapsed;
        logBody.Children.Add(UiFactory.PrimaryButton(AppStrings.IsEnglish ? "Export Redacted Bundle" : "导出脱敏诊断包 (.json)", async (_, _) =>
        {
            string path = await onExport();
            exportStatus.Text = $"已导出：{path}";
            exportStatus.Foreground = UiFactory.SuccessGreen;
            exportStatus.Visibility = Visibility.Visible;
        }));
        logBody.Children.Add(exportStatus);
        stack.Children.Add(UiFactory.Card(logBody));

        return stack;
    }
}
