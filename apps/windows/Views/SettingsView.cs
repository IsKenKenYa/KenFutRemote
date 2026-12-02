// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin 5-tab Preferences & Hardware Diagnostics view backed by shared Rust `kfr-state.json`.

using System.Diagnostics;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.SystemSetup;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class SettingsView
{
    public static UIElement Build(
        int activeTab,
        KfrAppStateDto state,
        StoreInfoDto storeInfo,
        WindowsSystemSnapshot sysSnap,
        bool hostRunning,
        string? hostError,
        GpuDiagnosticReport gpuReport,
        RustPolicyVerdictDto? clientPolicy,
        RustPolicyVerdictDto? hostPolicy,
        AccountAuthClient accountAuth,
        WindowsDiagnosticsManager diagnostics,
        Action<int> onTabSelect,
        Action<KfrPreferencesDto> onSavePrefs,
        Func<bool, Task<ElevatedActionResult>> onRunSystemFix,
        Action onRefreshSystem,
        Func<string, string, string, string?, bool, Task<(bool Ok, string Msg)>> onAccountAuth,
        Func<Task> onAccountLogout,
        Func<Task<string>> onExportDiagnostics)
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
                root.Children.Add(BuildPermissionsTab(sysSnap, hostRunning, hostError, onRunSystemFix, onRefreshSystem));
                break;
            case 2:
                root.Children.Add(BuildStreamTab(state, onSavePrefs));
                break;
            case 3:
                root.Children.Add(BuildAccountTab(state, accountAuth, onSavePrefs, onAccountAuth, onAccountLogout));
                break;
            default:
                root.Children.Add(BuildDiagnosticsTab(state, gpuReport, clientPolicy, hostPolicy, diagnostics, onSavePrefs, onExportDiagnostics));
                break;
        }

        return root;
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
        bool hostRunning,
        string? hostError,
        Func<bool, Task<ElevatedActionResult>> onRunFix,
        Action onRefresh)
    {
        var body = new StackPanel { Spacing = 12 };
        body.Children.Add(UiFactory.Title(AppStrings.IsEnglish ? "Windows Firewall & Host Service" : "Windows 通信权限与本机服务检查", 15));

        body.Children.Add(UiFactory.KeyValueRow(
            AppStrings.IsEnglish ? "Auth Port (UDP 52888)" : "验证端口 (UDP 52888)",
            snap.Firewall52888Allowed ? "✓ 已放行（专用/域网络）" : "✕ 未放行",
            snap.Firewall52888Allowed ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71)));

        body.Children.Add(UiFactory.KeyValueRow(
            AppStrings.IsEnglish ? "Media Port (UDP 52889)" : "媒体流端口 (UDP 52889)",
            snap.Firewall52889Allowed ? "✓ 已放行（专用/域网络）" : "✕ 未放行",
            snap.Firewall52889Allowed ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71)));

        body.Children.Add(UiFactory.KeyValueRow(
            AppStrings.IsEnglish ? "Unified In-Process Host" : "统一单证书主机服务",
            hostRunning ? "✓ 运行中（:52888 与 :52889 共享同一证书）" : $"✕ 未运行（{hostError ?? "端口被占用"}）",
            hostRunning ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71)));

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
        return UiFactory.Card(body);
    }

    private static UIElement BuildStreamTab(KfrAppStateDto state, Action<KfrPreferencesDto> onSave)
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
            fpsRow.Children.Add(selected
                ? UiFactory.PrimaryButton($"{fps} FPS", (_, _) => { state.Preferences.TargetFps = fps; onSave(state.Preferences); })
                : UiFactory.SecondaryButton($"{fps} FPS", (_, _) => { state.Preferences.TargetFps = fps; onSave(state.Preferences); }));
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

        return UiFactory.Card(body);
    }

    private static UIElement BuildAccountTab(
        KfrAppStateDto state,
        AccountAuthClient auth,
        Action<KfrPreferencesDto> onSave,
        Func<string, string, string, string?, bool, Task<(bool Ok, string Msg)>> onAuth,
        Func<Task> onLogout)
    {
        var body = new StackPanel { Spacing = 12 };
        body.Children.Add(UiFactory.Title(AppStrings.IsEnglish ? "Optional Self-Hosted Server" : "可选自建信令服务器（无登录墙）", 15));
        body.Children.Add(UiFactory.Caption(AppStrings.IsEnglish
            ? "LAN and mesh direct devices work completely offline without any account. Sign in only if you run your own kfr-server."
            : "局域网与组网直连完全免账号运行。仅在自建 kfr-server 需要跨网同步设备时登录。"));

        if (auth.IsSignedIn && auth.CurrentSession is { } sess)
        {
            body.Children.Add(UiFactory.KeyValueRow("服务器", sess.ServerUrl));
            body.Children.Add(UiFactory.KeyValueRow("账号", $"{sess.User.Username} ({sess.User.Role})"));
            body.Children.Add(UiFactory.SecondaryButton("退出登录", async (_, _) => await onLogout()));
        }
        else
        {
            var urlBox = new TextBox { PlaceholderText = "https://your-kfr-server.example.com", Text = state.Preferences.ServerUrl };
            var userBox = new TextBox { PlaceholderText = AppStrings.IsEnglish ? "Username" : "用户名" };
            var passBox = new PasswordBox { PlaceholderText = AppStrings.IsEnglish ? "Password" : "密码" };
            var inviteBox = new TextBox { PlaceholderText = AppStrings.IsEnglish ? "Invite code (for registration)" : "邀请码（仅注册时填写）" };
            var status = UiFactory.Caption("");
            status.Visibility = Visibility.Collapsed;

            var btnRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            btnRow.Children.Add(UiFactory.PrimaryButton(AppStrings.IsEnglish ? "Sign In" : "登录", async (_, _) =>
            {
                state.Preferences.ServerUrl = urlBox.Text.Trim();
                onSave(state.Preferences);
                var (ok, msg) = await onAuth(urlBox.Text.Trim(), userBox.Text.Trim(), passBox.Password, null, false);
                status.Text = msg; status.Foreground = ok ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71); status.Visibility = Visibility.Visible;
            }));
            btnRow.Children.Add(UiFactory.SecondaryButton(AppStrings.IsEnglish ? "Register" : "注册账号", async (_, _) =>
            {
                state.Preferences.ServerUrl = urlBox.Text.Trim();
                onSave(state.Preferences);
                var (ok, msg) = await onAuth(urlBox.Text.Trim(), userBox.Text.Trim(), passBox.Password, inviteBox.Text.Trim(), true);
                status.Text = msg; status.Foreground = ok ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71); status.Visibility = Visibility.Visible;
            }));

            body.Children.Add(urlBox);
            body.Children.Add(userBox);
            body.Children.Add(passBox);
            body.Children.Add(inviteBox);
            body.Children.Add(btnRow);
            body.Children.Add(status);
        }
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
