// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 标题栏账户弹出层（已登录状态概览与未登录表单）。

using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class AccountFlyoutView
{
    internal static FrameworkElement Build(
        AppShellController shell,
        Action onManageDevices,
        Action onOpenServerSettings,
        Func<Task> onAuthChanged,
        Action closeFlyout)
    {
        var container = new Grid { Width = 304 };

        void Rebuild()
        {
            container.Children.Clear();
            container.Children.Add(string.IsNullOrWhiteSpace(shell.RustDesk.AccountName)
                ? BuildSignedOut(shell, onOpenServerSettings, onAuthChanged, closeFlyout, Rebuild)
                : BuildSignedIn(shell, onManageDevices, onAuthChanged, closeFlyout, Rebuild));
        }

        Rebuild();
        return container;
    }

    private static FrameworkElement BuildSignedIn(
        AppShellController shell,
        Action onManageDevices,
        Func<Task> onAuthChanged,
        Action closeFlyout,
        Action rebuild)
    {
        var root = new StackPanel { Spacing = 12 };

        var avatar = new Border
        {
            Width = 44,
            Height = 44,
            CornerRadius = new CornerRadius(22),
            Background = UiFactory.SelectedBg,
            Child = UiFactory.Icon("\uE77B", 20, UiFactory.AccentText),
        };
        var nameText = new TextBlock
        {
            Text = shell.RustDesk.AccountName ?? "",
            FontSize = 15,
            FontWeight = FontWeights.SemiBold,
            Foreground = UiFactory.SubtleText,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        var hostCaption = UiFactory.Caption("已登录");
        var headerText = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Spacing = 2 };
        headerText.Children.Add(nameText);
        headerText.Children.Add(hostCaption);

        var header = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        header.Children.Add(avatar);
        header.Children.Add(headerText);
        root.Children.Add(header);

        int total = shell.RustDeskPeers.Count;
        int online = shell.RustDeskPeers.Count(item => item.IsOnline);
        var serverValue = UiFactory.Caption("正在检查…", UiFactory.MutedText, wrap: false);

        var kvStack = new StackPanel();
        kvStack.Children.Add(BuildKvRow("\uE7F4", "本账号设备", UiFactory.Caption($"{total} 台 · {online} 台在线", UiFactory.MutedText, wrap: false)));
        kvStack.Children.Add(new Border { Height = 1, Background = UiFactory.CardBorder });
        kvStack.Children.Add(BuildKvRow("\uE968", "服务器", serverValue));

        root.Children.Add(new Border
        {
            CornerRadius = UiFactory.ControlRadius,
            Background = UiFactory.SubtleBg,
            BorderBrush = UiFactory.CardBorder,
            BorderThickness = new Thickness(1),
            Child = kvStack,
        });

        var status = UiFactory.Caption("");
        status.Visibility = Visibility.Collapsed;

        var manageButton = UiFactory.SecondaryButton("管理设备", (_, _) =>
        {
            closeFlyout();
            onManageDevices();
        });
        manageButton.HorizontalAlignment = HorizontalAlignment.Stretch;

        var logoutButton = UiFactory.SecondaryButton("退出登录");
        logoutButton.HorizontalAlignment = HorizontalAlignment.Stretch;
        logoutButton.Click += async (_, _) =>
        {
            logoutButton.IsEnabled = manageButton.IsEnabled = false;
            status.Text = "";
            status.Visibility = Visibility.Collapsed;
            try
            {
                await Task.Run(shell.RustDesk.Logout);
                await onAuthChanged();
                rebuild();
            }
            catch (Exception error)
            {
                status.Text = error.Message;
                status.Visibility = Visibility.Visible;
                logoutButton.IsEnabled = manageButton.IsEnabled = true;
            }
        };

        var actions = new Grid { ColumnSpacing = 8 };
        actions.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        actions.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        actions.Children.Add(manageButton);
        Grid.SetColumn(logoutButton, 1);
        actions.Children.Add(logoutButton);
        root.Children.Add(actions);
        root.Children.Add(status);

        root.Loaded += async (_, _) =>
        {
            try
            {
                var config = await Task.Run(shell.RustDesk.GetServerConfig);
                string host = ExtractHost(config.ApiServer);
                hostCaption.Text = string.IsNullOrEmpty(host) ? "已登录" : $"已登录 · {host}";
                bool configured = !string.IsNullOrWhiteSpace(config.IdServer) || !string.IsNullOrWhiteSpace(config.ApiServer);
                serverValue.Text = configured ? "已配置" : "默认";
                serverValue.Foreground = configured ? UiFactory.SuccessText : UiFactory.MutedText;
            }
            catch (Exception)
            {
                serverValue.Text = "未连接";
            }
        };

        return root;
    }

    private static FrameworkElement BuildSignedOut(
        AppShellController shell,
        Action onOpenServerSettings,
        Func<Task> onAuthChanged,
        Action closeFlyout,
        Action rebuild)
    {
        var root = new StackPanel { Spacing = 10 };
        root.Children.Add(UiFactory.Title("登录账号", 15));
        root.Children.Add(UiFactory.Caption("登录后可同步本账号设备并支持同账号免密直连"));

        var username = new TextBox { Header = "用户名", PlaceholderText = "输入账号名称" };
        var password = new PasswordBox { Header = "密码", PlaceholderText = "输入登录密码" };
        var totp = new TextBox { Header = "动态验证码（可选）", PlaceholderText = "6 位验证码" };
        var status = UiFactory.Caption("");
        status.Visibility = Visibility.Collapsed;

        var loginButton = UiFactory.PrimaryButton("登录");
        loginButton.HorizontalAlignment = HorizontalAlignment.Stretch;
        async Task LoginAsync()
        {
            if (!loginButton.IsEnabled) return;
            string user = username.Text.Trim();
            string secret = password.Password;
            string code = totp.Text.Trim();
            if (user.Length == 0 || secret.Length == 0)
            {
                status.Text = "请输入用户名和密码。";
                status.Visibility = Visibility.Visible;
                return;
            }
            loginButton.IsEnabled = username.IsEnabled = password.IsEnabled = totp.IsEnabled = false;
            status.Text = "正在登录…";
            status.Visibility = Visibility.Visible;
            try
            {
                await Task.Run(() => shell.RustDesk.Login(user, secret, code));
                password.Password = totp.Text = "";
                await onAuthChanged();
                rebuild();
            }
            catch (Exception error)
            {
                status.Text = error.Message;
                status.Visibility = Visibility.Visible;
                loginButton.IsEnabled = username.IsEnabled = password.IsEnabled = totp.IsEnabled = true;
            }
        }
        loginButton.Click += async (_, _) => await LoginAsync();
        UiFactory.SubmitOnEnter(username, LoginAsync);
        UiFactory.SubmitOnEnter(password, LoginAsync);
        UiFactory.SubmitOnEnter(totp, LoginAsync);

        var serverButton = UiFactory.SecondaryButton("服务器设置", (_, _) =>
        {
            closeFlyout();
            onOpenServerSettings();
        });
        serverButton.HorizontalAlignment = HorizontalAlignment.Stretch;

        root.Children.Add(username);
        root.Children.Add(password);
        root.Children.Add(totp);
        root.Children.Add(loginButton);
        root.Children.Add(serverButton);
        root.Children.Add(status);
        return root;
    }

    private static Grid BuildKvRow(string glyph, string label, FrameworkElement value)
    {
        var row = new Grid { ColumnSpacing = 8, Padding = new Thickness(12, 9, 12, 9) };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var icon = UiFactory.Icon(glyph, 14, UiFactory.MutedText);
        icon.VerticalAlignment = VerticalAlignment.Center;
        row.Children.Add(icon);

        var title = new TextBlock
        {
            Text = label,
            FontSize = 13,
            Foreground = UiFactory.SubtleText,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(title, 1);
        row.Children.Add(title);

        value.VerticalAlignment = VerticalAlignment.Center;
        Grid.SetColumn(value, 2);
        row.Children.Add(value);
        return row;
    }

    private static string ExtractHost(string apiServer)
    {
        string trimmed = apiServer.Trim();
        if (trimmed.Length == 0) return "";
        if (Uri.TryCreate(trimmed, UriKind.Absolute, out var uri) && !string.IsNullOrWhiteSpace(uri.Host))
            return uri.Host;
        return trimmed;
    }
}
