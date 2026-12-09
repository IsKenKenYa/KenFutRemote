// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Pure ephemeral Remote Assist page (temporary 6-digit codes, never persists unattended trust).

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace KenFutRemote.WinUI.Views;

internal static class RemoteAssistView
{
    private static readonly List<string> RecentAssistEndpoints = [];

    internal static UIElement BuildRustDesk(KfrRdBridgeClient bridge, Action<string, string, DevicePlatform, bool> connect)
    {
        var body = new StackPanel { Spacing = 12 };
        body.Children.Add(UiFactory.Title("RustDesk 远程协助", 15));
        var identity = UiFactory.Caption("");
        var password = UiFactory.Caption("");
        identity.IsTextSelectionEnabled = password.IsTextSelectionEnabled = true;
        var status = UiFactory.Caption("");
        bool loading = false;
        async Task LoadIdentity(bool rotate)
        {
            if (loading) return;
            loading = true;
            try
            {
                if (rotate)
                {
                    string refreshed = await Task.Run(bridge.RefreshOneTimePassword);
                    password.Text = $"一次性密码　{refreshed}";
                }
                else
                {
                    var local = await Task.Run(bridge.GetLocalIdentity);
                    identity.Text = $"本机 ID　{local.DeviceId}";
                    password.Text = $"一次性密码　{local.OneTimePassword}";
                }
                status.Text = "";
            }
            catch (Exception error) { status.Text = error.Message; }
            finally { loading = false; }
        }
        body.Children.Add(identity);
        var passwordRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10 };
        passwordRow.Children.Add(password);
        passwordRow.Children.Add(UiFactory.SecondaryButton("刷新一次性密码", async (_, _) => await LoadIdentity(true)));
        body.Children.Add(passwordRow);
        body.Children.Add(status);

        var peer = new TextBox { Header = "对方设备 ID" };
        var secret = new PasswordBox { Header = "对方设备密码" };
        var platform = new ComboBox { Header = "对方系统", ItemsSource = Enum.GetValues<DevicePlatform>(), SelectedIndex = 0 };
        var viewOnly = new CheckBox { Content = "仅查看" };
        var submit = UiFactory.PrimaryButton("连接", (_, _) =>
        {
            if (platform.SelectedItem is not DevicePlatform targetPlatform) return;
            connect(peer.Text.Trim(), secret.Password, targetPlatform, viewOnly.IsChecked == true);
            secret.Password = "";
        });
        submit.IsEnabled = false;
        peer.TextChanged += (_, _) => submit.IsEnabled = !string.IsNullOrWhiteSpace(peer.Text);
        body.Children.Add(peer);
        body.Children.Add(secret);
        body.Children.Add(platform);
        body.Children.Add(viewOnly);
        body.Children.Add(submit);
        body.Loaded += async (_, _) => await LoadIdentity(false);
        return UiFactory.Card(body);
    }

    private static void RecordRecentEndpoint(string endpoint)
    {
        string clean = endpoint.Trim();
        if (string.IsNullOrEmpty(clean)) return;
        RecentAssistEndpoints.RemoveAll(e => string.Equals(e, clean, StringComparison.OrdinalIgnoreCase));
        RecentAssistEndpoints.Insert(0, clean);
        if (RecentAssistEndpoints.Count > 6) RecentAssistEndpoints.RemoveRange(6, RecentAssistEndpoints.Count - 6);
    }

    public static UIElement Build(
        KfrAppStateDto state,
        string lanAddress,
        bool hostRunning,
        string? hostError,
        string tempCode,
        bool showCode,
        UIElement? topBanner,
        Action<bool> onToggleAllowAssist,
        Action<bool> onToggleAllowUnattended,
        Action onToggleShowCode,
        Action onRefreshTempCode,
        Action<string> onPolicyChanged,
        Action onEditCustomCode,
        Func<string, string, Task<(bool Ok, string Message)>> onTemporaryConnect)
    {
        var root = new StackPanel { Spacing = 16 };
        if (topBanner is not null) root.Children.Add(topBanner);

        // Card 1: This Device Assist Info
        var localBody = new StackPanel { Spacing = 14 };
        var headRow = new Grid();
        headRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        headRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var headLeft = new StackPanel { Spacing = 4 };
        headLeft.Children.Add(UiFactory.Title(AppStrings.T("assist.local_card"), 15));
        string statusLine = !hostRunning
            ? AppStrings.F("assist.status_error", hostError ?? "未启动")
            : state.Preferences.AllowRemoteAssist
                ? AppStrings.F("assist.status_ready_on", lanAddress)
                : AppStrings.F("assist.status_ready_off", lanAddress);
        headLeft.Children.Add(UiFactory.Status(statusLine, hostRunning ? "\uE839" : "\uE7BA",
            hostRunning && state.Preferences.AllowRemoteAssist));
        headRow.Children.Add(headLeft);

        var assistToggle = new ToggleSwitch
        {
            IsOn = state.Preferences.AllowRemoteAssist,
            OnContent = AppStrings.T("assist.allow_on"),
            OffContent = AppStrings.T("assist.allow_off"),
            VerticalAlignment = VerticalAlignment.Center,
        };
        assistToggle.Toggled += (_, _) => onToggleAllowAssist(assistToggle.IsOn);
        Grid.SetColumn(assistToggle, 1);
        headRow.Children.Add(assistToggle);
        localBody.Children.Add(headRow);

        // Device ID + 6-digit Verification Code aligned on same baseline
        var codeGrid = new Grid { ColumnSpacing = 24 };
        codeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        codeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        codeGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        string rawId = state.LocalDeviceId.PadRight(9, '0');
        string formattedId = $"{rawId[..3]} {rawId[3..6]} {rawId[6..9]}";

        var idCol = new StackPanel { Spacing = 6 };
        idCol.Children.Add(UiFactory.Caption(AppStrings.T("assist.device_id")));
        var idText = new TextBlock
        {
            Text = formattedId,
            FontSize = 26,
            FontWeight = FontWeights.Bold,
            Foreground = UiFactory.SubtleText,
            IsTextSelectionEnabled = true,
        };
        UiFactory.Tabular(idText);
        idCol.Children.Add(idText);
        idCol.Children.Add(UiFactory.Caption($"直连地址：{lanAddress}"));
        codeGrid.Children.Add(idCol);

        var codeCol = new StackPanel { Spacing = 6 };
        var policyRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        policyRow.Children.Add(new TextBlock { Text = AppStrings.T("assist.verify_mode"), FontSize = 12, Foreground = UiFactory.MutedText, VerticalAlignment = VerticalAlignment.Center });
        var policyCombo = new ComboBox { FontSize = 12, MinWidth = 150 };
        policyCombo.Items.Add(AppStrings.T("assist.policy_temp"));
        policyCombo.Items.Add(AppStrings.T("assist.policy_custom"));
        policyCombo.Items.Add(AppStrings.T("assist.policy_both"));
        policyCombo.SelectedIndex = state.Preferences.AssistCodePolicy switch
        {
            "custom_only" => 1,
            "both" => 2,
            _ => 0,
        };
        policyCombo.SelectionChanged += (_, _) =>
        {
            string p = policyCombo.SelectedIndex switch { 1 => "custom_only", 2 => "both", _ => "temp_only" };
            onPolicyChanged(p);
        };
        policyRow.Children.Add(policyCombo);
        policyRow.Children.Add(UiFactory.SecondaryButton(AppStrings.T("assist.custom_code_btn"), (_, _) => onEditCustomCode()));
        codeCol.Children.Add(policyRow);

        var digitsRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10 };
        bool hasValidCustom = state.Preferences.CustomAssistCode.Length == 6 && state.Preferences.CustomAssistCode.All(char.IsAsciiDigit);
        bool isCustomOnly = state.Preferences.AssistCodePolicy == "custom_only";
        bool hasUsableCode = !isCustomOnly || hasValidCustom;
        string displayCode = isCustomOnly
            ? (hasValidCustom ? state.Preferences.CustomAssistCode : (AppStrings.IsEnglish ? "Not Set" : "未设置"))
            : tempCode;
        var codeText = new TextBlock
        {
            Text = !hasUsableCode ? displayCode : (showCode ? displayCode : "••••••"),
            FontSize = 26,
            FontWeight = FontWeights.Bold,
            Foreground = hasUsableCode ? UiFactory.SubtleText : UiFactory.MutedText,
            IsTextSelectionEnabled = hasUsableCode,
            VerticalAlignment = VerticalAlignment.Center,
        };
        UiFactory.Tabular(codeText);
        digitsRow.Children.Add(codeText);
        digitsRow.Children.Add(UiFactory.SecondaryButton(showCode ? "隐藏" : "显示", (_, _) => onToggleShowCode()));
        digitsRow.Children.Add(UiFactory.SecondaryButton("刷新", (_, _) => onRefreshTempCode()));
        codeCol.Children.Add(digitsRow);
        Grid.SetColumn(codeCol, 1);
        codeGrid.Children.Add(codeCol);

        var copyBtn = UiFactory.PrimaryButton(AppStrings.IsEnglish ? "Copy Passcode Pack" : "一键复制连接口令包", null!);
        copyBtn.VerticalAlignment = VerticalAlignment.Bottom;
        copyBtn.IsEnabled = hasUsableCode;
        copyBtn.Click += (_, _) =>
        {
            if (!hasUsableCode) return;
            var dp = new DataPackage();
            dp.SetText(ConnectionPasscodePack.Format(lanAddress, displayCode));
            Clipboard.SetContent(dp);
            copyBtn.Content = AppStrings.T("assist.copied");
        };
        Grid.SetColumn(copyBtn, 2);
        codeGrid.Children.Add(copyBtn);
        localBody.Children.Add(codeGrid);

        // Unattended toggle clearly shown as separate switch
        var unattendedRow = new Grid { Margin = new Thickness(0, 6, 0, 0) };
        unattendedRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        unattendedRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        unattendedRow.Children.Add(UiFactory.Caption(AppStrings.IsEnglish
            ? $"Allow already-paired owned devices ({state.PairedClients.Count}) to reconnect without a 6-digit code"
            : $"允许已配对的自有设备（当前 {state.PairedClients.Count} 台）免码无人值守直连本机"));
        var unToggle = new ToggleSwitch { IsOn = state.Preferences.AllowUnattendedPaired, OnContent = "", OffContent = "" };
        unToggle.Toggled += (_, _) => onToggleAllowUnattended(unToggle.IsOn);
        Grid.SetColumn(unToggle, 1);
        unattendedRow.Children.Add(unToggle);
        localBody.Children.Add(unattendedRow);

        var localCard = UiFactory.Card(localBody);
        UiFactory.Elevate(localCard);
        root.Children.Add(localCard);

        // Card 2: Temporary One-Time Assist Connect (does NOT persist paired key)
        var partnerBody = new StackPanel { Spacing = 12 };
        partnerBody.Children.Add(UiFactory.Title(AppStrings.T("assist.partner_card"), 15));
        partnerBody.Children.Add(UiFactory.Caption(AppStrings.IsEnglish
            ? "Temporary one-time assist: connects once using the partner's IP and 6-digit code without saving permanent unattended trust."
            : "临时一次性协助：输入对方 IP 和 6 位验证码立即协助一次，不会保存免码权限（长期设备请使用「添加直连设备」）。"));

        var addrBox = new TextBox
        {
            PlaceholderText = AppStrings.IsEnglish
                ? "Paste passcode pack or host IP (e.g. 192.168.5.10:52888)"
                : "粘贴口令包或输入对方 IP（如 192.168.5.10:52888）",
        };
        var codeBox = new TextBox { PlaceholderText = AppStrings.T("assist.code_placeholder"), Width = 140 };
        var status = UiFactory.Caption("");
        status.Visibility = Visibility.Collapsed;

        bool applyingSmartPaste = false;
        void TryApplySmartPaste(string raw)
        {
            if (applyingSmartPaste) return;
            var parsed = ConnectionPasscodePack.ParseSmartPaste(raw);
            if (!parsed.HasBoth || parsed.Endpoint is null || parsed.Passcode is null) return;
            applyingSmartPaste = true;
            try
            {
                addrBox.Text = parsed.Endpoint;
                codeBox.Text = parsed.Passcode;
                status.Text = AppStrings.IsEnglish
                    ? "Auto-parsed host address and 6-digit code."
                    : "已自动识别口令包中的连接地址与 6 位验证码";
                status.Foreground = UiFactory.SuccessGreen;
                status.Visibility = Visibility.Visible;
            }
            finally
            {
                applyingSmartPaste = false;
            }
        }
        addrBox.TextChanged += (_, _) => TryApplySmartPaste(addrBox.Text);
        codeBox.TextChanged += (_, _) => TryApplySmartPaste(codeBox.Text);

        var goBtn = UiFactory.PrimaryButton(AppStrings.IsEnglish ? "Start Assist" : "开始临时协助", null!);
        async Task SubmitAssistAsync()
        {
            if (!goBtn.IsEnabled) return;
            string ep = addrBox.Text.Trim();
            string code = codeBox.Text.Trim();
            goBtn.IsEnabled = false;
            status.Text = AppStrings.T("assist.connecting");
            status.Foreground = UiFactory.MutedText;
            status.Visibility = Visibility.Visible;
            var (ok, msg) = await onTemporaryConnect(ep, code);
            if (ok) RecordRecentEndpoint(ep);
            goBtn.IsEnabled = true;
            status.Text = msg;
            status.Foreground = ok ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71);
        }
        goBtn.Click += async (_, _) => await SubmitAssistAsync();
        addrBox.KeyDown += async (_, e) => { if (e.Key == VirtualKey.Enter) await SubmitAssistAsync(); };
        codeBox.KeyDown += async (_, e) => { if (e.Key == VirtualKey.Enter) await SubmitAssistAsync(); };

        var row = new Grid { ColumnSpacing = 10 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.Children.Add(addrBox);
        Grid.SetColumn(codeBox, 1);
        row.Children.Add(codeBox);
        Grid.SetColumn(goBtn, 2);
        row.Children.Add(goBtn);

        partnerBody.Children.Add(row);
        if (RecentAssistEndpoints.Count > 0)
        {
            var recentRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
            recentRow.Children.Add(UiFactory.Caption(AppStrings.IsEnglish ? "Recent:" : "最近连接："));
            foreach (string recent in RecentAssistEndpoints)
            {
                string captured = recent;
                recentRow.Children.Add(UiFactory.SecondaryButton(captured, (_, _) => addrBox.Text = captured));
            }
            partnerBody.Children.Add(recentRow);
        }
        partnerBody.Children.Add(status);
        root.Children.Add(UiFactory.Card(partnerBody));

        return root;
    }
}
