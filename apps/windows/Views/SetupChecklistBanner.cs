// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 首次启动可跳过配置引导横幅（防火墙 UDP/TCP · 后台服务 kfr-service · 开机自启）。

using System.ComponentModel;
using System.Diagnostics;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class SetupChecklistBanner
{
    private const int ErrorCancelled = 1223;

    internal static Border Build(AppShellController shell, Action onDismissed)
    {
        var title = UiFactory.Title("快速完成推荐配置", 14);
        var skipBtn = new Button
        {
            Content = "稍后跳过",
            Background = UiFactory.Transparent,
            BorderThickness = new Thickness(0),
            Foreground = UiFactory.MutedText,
            Padding = new Thickness(8, 4, 8, 4),
            CornerRadius = UiFactory.ControlRadius,
        };
        UiFactory.SetButtonHover(skipBtn, UiFactory.HoverBg, UiFactory.SubtleText);
        skipBtn.Click += (_, _) =>
        {
            shell.DismissSetupChecklist();
            onDismissed();
        };

        var header = new Grid();
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        header.Children.Add(title);
        Grid.SetColumn(skipBtn, 1);
        header.Children.Add(skipBtn);

        var feedback = UiFactory.Caption("");
        feedback.Visibility = Visibility.Collapsed;

        // 1. 防火墙规则
        var fwStatus = UiFactory.Caption("检查中…", wrap: false);
        var fwBtn = UiFactory.SecondaryButton("允许直连");
        fwBtn.IsEnabled = false;
        var fwRow = BuildItemRow("\uE83D", "Windows 防火墙（UDP/TCP 直连）", fwStatus, fwBtn);

        // 2. 后台服务
        var svcStatus = UiFactory.Caption("检查中…", wrap: false);
        var svcBtn = UiFactory.SecondaryButton("安装服务");
        svcBtn.IsEnabled = false;
        var svcRow = BuildItemRow("\uE713", "后台服务（kfr-service，支持锁屏与 UAC）", svcStatus, svcBtn);

        // 3. 开机自启
        var startStatus = UiFactory.Caption(shell.AutoStartEnabled ? "已开启" : "未开启",
            shell.AutoStartEnabled ? UiFactory.SuccessText : UiFactory.MutedText, wrap: false);
        var startBtn = UiFactory.SecondaryButton(shell.AutoStartEnabled ? "已配置" : "开启自启");
        startBtn.IsEnabled = !shell.AutoStartEnabled;
        var startRow = BuildItemRow("\uE7E8", "开机自动启动", startStatus, startBtn);

        void ShowFeedback(string? message, bool isError = false)
        {
            feedback.Text = message ?? "";
            feedback.Foreground = isError ? UiFactory.DangerRed : UiFactory.SuccessText;
            feedback.Visibility = string.IsNullOrWhiteSpace(message) ? Visibility.Collapsed : Visibility.Visible;
        }

        async Task RefreshProbesAsync()
        {
            var (fwOk, service, binaryPresent) = await Task.Run(() =>
                (QueryFirewallRulePresent(), WindowsSystemTray.QueryScmServiceStatus(), WindowsSystemTray.IsServiceBinaryPresent()));

            fwStatus.Text = fwOk ? "已放行" : "未配置";
            fwStatus.Foreground = fwOk ? UiFactory.SuccessText : UiFactory.MutedText;
            fwBtn.Content = fwOk ? "已配置" : "允许直连";
            fwBtn.IsEnabled = !fwOk;

            svcStatus.Text = service.State switch
            {
                "running" => "运行中",
                "stopped" => "已停止",
                "not_installed" => binaryPresent ? "未安装" : "当前环境未随附",
                _ => "状态未知",
            };
            svcStatus.Foreground = service.Running ? UiFactory.SuccessText : UiFactory.MutedText;
            if (service.Running)
            {
                svcBtn.Content = "已运行";
                svcBtn.IsEnabled = false;
            }
            else if (service.State == "stopped")
            {
                svcBtn.Content = "启动服务";
                svcBtn.IsEnabled = true;
            }
            else if (service.State == "not_installed" && binaryPresent)
            {
                svcBtn.Content = "安装服务";
                svcBtn.IsEnabled = true;
            }
            else
            {
                svcBtn.Content = "不可用";
                svcBtn.IsEnabled = false;
            }

            if (fwOk && service.Running && shell.AutoStartEnabled)
                skipBtn.Content = "完成并收起";
        }

        fwBtn.Click += async (_, _) =>
        {
            fwBtn.IsEnabled = false;
            ShowFeedback(null);
            try
            {
                await ConfigureFirewallRulesAsync();
                ShowFeedback("已添加 Windows 防火墙直连规则。");
            }
            catch (Exception ex)
            {
                ShowFeedback(ex.Message, isError: true);
            }
            await RefreshProbesAsync();
        };

        svcBtn.Click += async (_, _) =>
        {
            svcBtn.IsEnabled = false;
            ShowFeedback(null);
            string action = string.Equals(svcBtn.Content as string, "启动服务", StringComparison.Ordinal) ? "start" : "install";
            try
            {
                await WindowsSystemTray.RunServiceActionAsync(action);
                ShowFeedback(action == "install" ? "后台服务已安装并启动。" : "后台服务已启动。");
            }
            catch (Exception ex)
            {
                ShowFeedback(ex.Message, isError: true);
            }
            await RefreshProbesAsync();
        };

        startBtn.Click += async (_, _) =>
        {
            startBtn.IsEnabled = false;
            ShowFeedback(null);
            try
            {
                await shell.SetAutoStartEnabledAsync(true);
                startStatus.Text = "已开启";
                startStatus.Foreground = UiFactory.SuccessText;
                startBtn.Content = "已配置";
                ShowFeedback("已开启开机自动启动。");
            }
            catch (Exception)
            {
                ShowFeedback("无法写入开机启动项，请检查权限后重试。", isError: true);
                startBtn.IsEnabled = true;
            }
        };

        var body = new StackPanel
        {
            Spacing = 8,
            Children = { header, fwRow, svcRow, startRow, feedback },
        };
        var card = UiFactory.Card(body, new Thickness(16, 12, 16, 12));
        card.Margin = new Thickness(24, 12, 24, 0);
        card.Loaded += async (_, _) => await RefreshProbesAsync();
        return card;
    }

    private static Grid BuildItemRow(string glyph, string label, TextBlock status, Button action)
    {
        var row = new Grid { ColumnSpacing = 10 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var icon = UiFactory.Icon(glyph, 14, UiFactory.MutedText);
        icon.VerticalAlignment = VerticalAlignment.Center;
        row.Children.Add(icon);

        var text = new TextBlock
        {
            Text = label,
            FontSize = 13,
            FontWeight = FontWeights.Normal,
            Foreground = UiFactory.SubtleText,
            VerticalAlignment = VerticalAlignment.Center,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        Grid.SetColumn(text, 1);
        row.Children.Add(text);

        status.VerticalAlignment = VerticalAlignment.Center;
        Grid.SetColumn(status, 2);
        row.Children.Add(status);

        action.Padding = new Thickness(10, 4, 10, 4);
        action.VerticalAlignment = VerticalAlignment.Center;
        Grid.SetColumn(action, 3);
        row.Children.Add(action);
        return row;
    }

    private static bool QueryFirewallRulePresent()
    {
        try
        {
            using var proc = Process.Start(new ProcessStartInfo
            {
                FileName = Path.Combine(Environment.SystemDirectory, "netsh.exe"),
                Arguments = "advfirewall firewall show rule name=\"KenFutRemote Client\"",
                CreateNoWindow = true,
                UseShellExecute = false,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
            });
            if (proc is null) return false;
            proc.WaitForExit(3000);
            return proc.ExitCode == 0;
        }
        catch (Exception)
        {
            return false;
        }
    }

    private static Task ConfigureFirewallRulesAsync() => Task.Run(async () =>
    {
        string clientExe = Environment.ProcessPath ?? Path.Combine(AppContext.BaseDirectory, "KenFutRemote.WinUI.exe");
        string serviceExe = Path.Combine(AppContext.BaseDirectory, "kfr-service.exe");
        string cmd = $"advfirewall firewall delete rule name=\"KenFutRemote Client\" >NUL 2>&1 & " +
                     $"netsh advfirewall firewall add rule name=\"KenFutRemote Client\" dir=in action=allow program=\"{clientExe}\" enable=yes";
        if (File.Exists(serviceExe))
        {
            cmd += $" & netsh advfirewall firewall delete rule name=\"KenFutRemote Service\" >NUL 2>&1" +
                   $" & netsh advfirewall firewall add rule name=\"KenFutRemote Service\" dir=in action=allow program=\"{serviceExe}\" enable=yes";
        }
        try
        {
            using var proc = Process.Start(new ProcessStartInfo
            {
                FileName = Path.Combine(Environment.SystemDirectory, "cmd.exe"),
                Arguments = $"/C netsh {cmd}",
                UseShellExecute = true,
                Verb = "runas",
                WindowStyle = ProcessWindowStyle.Hidden,
            }) ?? throw new InvalidOperationException("无法启动防火墙配置。");
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(15));
            await proc.WaitForExitAsync(timeout.Token).ConfigureAwait(false);
            if (proc.ExitCode != 0)
                throw new InvalidOperationException($"防火墙配置未完成（退出码 {proc.ExitCode}）。");
        }
        catch (Win32Exception ex) when (ex.NativeErrorCode == ErrorCancelled)
        {
            throw new InvalidOperationException("已取消管理员授权。", ex);
        }
    });
}
