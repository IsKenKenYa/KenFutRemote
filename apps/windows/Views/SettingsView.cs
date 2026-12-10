using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class SettingsView
{
    internal static UIElement Build(int selectedTab, AppShellController shell, Action<int> selectTab)
    {
        var root = new Grid { ColumnSpacing = 16 };
        root.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(132) });
        root.ColumnDefinitions.Add(new ColumnDefinition());
        var tabs = new StackPanel { Spacing = 4 };
        string[] labels = ["安全", "键盘", "服务器", "诊断"];
        string[] glyphs = ["\uE72E", "\uE765", "\uE774", "\uE950"];
        for (int index = 0; index < labels.Length; index++)
        {
            int tab = index;
            tabs.Children.Add(SidebarRenderer.NavButton(labels[index], glyphs[index], index == selectedTab, null,
                () => { if (tab != selectedTab) selectTab(tab); }));
        }
        var navigation = UiFactory.Card(tabs, new Thickness(8));
        navigation.VerticalAlignment = VerticalAlignment.Top;
        root.Children.Add(navigation);
        var content = selectedTab switch
        {
            1 => UiFactory.Card(new Button
            {
                Content = "键盘映射",
                Flyout = BuildKeyboardMenu(() => shell.KeyboardMapping, shell.SetKeyboardMapping, isTabStop: true),
            }),
            2 => BuildServerTab(shell.RustDesk),
            3 => BuildDiagnosticsTab(shell),
            _ => BuildUnattendedPassword(shell.RustDesk),
        };
        Grid.SetColumn(content, 1);
        root.Children.Add(content);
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

    private static FrameworkElement BuildUnattendedPassword(KfrRdBridgeClient bridge)
    {
        string[] methods = ["use-temporary-password", "use-permanent-password", "use-both-passwords"];
        var body = new StackPanel { Spacing = 10 };
        body.Children.Add(UiFactory.Title("无人值守密码", 16));
        var status = UiFactory.Caption("正在读取状态…");
        var feedback = UiFactory.Caption("");
        var password = new PasswordBox { Header = "新固定密码", IsEnabled = false };
        var method = new ComboBox
        {
            Header = "密码验证方式", IsEnabled = false,
            ItemsSource = new[] { "仅一次性密码", "仅固定密码", "一次性密码或固定密码" },
        };
        var save = UiFactory.PrimaryButton("保存固定密码", null!);
        save.IsEnabled = false;
        Button refresh = UiFactory.SecondaryButton("刷新状态");
        bool busy = false;
        bool loaded = false;

        void UpdateEnabled()
        {
            password.IsEnabled = method.IsEnabled = loaded && !busy;
            refresh.IsEnabled = !busy;
            save.IsEnabled = loaded && !busy && password.Password.Length > 0 && method.SelectedIndex >= 0;
        }

        async Task UpdateAsync(bool write)
        {
            if (busy) return;
            string secret = password.Password;
            int selected = method.SelectedIndex;
            if (write && (!loaded || secret.Length == 0 || selected < 0)) return;
            busy = true;
            feedback.Text = write ? "正在保存…" : "";
            UpdateEnabled();
            try
            {
                if (write)
                {
                    await Task.Run(() => bridge.SetPermanentPassword(secret, methods[selected]));
                    password.Password = "";
                    feedback.Text = "已保存固定密码与验证方式。";
                }
                var result = await Task.Run(bridge.GetPermanentPasswordStatus);
                status.Text = result.HasPassword ? "已设置固定密码" : "尚未设置固定密码";
                int index = Array.IndexOf(methods, result.VerificationMethod);
                method.SelectedIndex = result.VerificationMethod.Length == 0 ? 2 : index;
                if (method.SelectedIndex < 0)
                    feedback.Text = "当前验证方式无法识别，请选择上方验证方式。";
                loaded = true;
            }
            catch (KfrRdBridgeException error)
            {
                loaded = false;
                status.Text = "固定密码状态不可用";
                feedback.Text = error.Message;
            }
            finally
            {
                busy = false;
                UpdateEnabled();
            }
        }

        refresh.Click += async (_, _) => await UpdateAsync(false);
        save.Click += async (_, _) => await UpdateAsync(true);
        password.PasswordChanged += (_, _) => UpdateEnabled();
        method.SelectionChanged += (_, _) => UpdateEnabled();
        body.Loaded += async (_, _) => await UpdateAsync(false);
        body.Children.Add(status);
        body.Children.Add(password);
        body.Children.Add(method);
        body.Children.Add(new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { save, refresh } });
        body.Children.Add(feedback);
        return UiFactory.Card(body);
    }


    private static FrameworkElement BuildServerTab(KfrRdBridgeClient bridge)
    {
        var body = new StackPanel { Spacing = 12 };
        body.Children.Add(UiFactory.Title("RustDesk 服务器", 15));
        var idServer = new TextBox { Header = "ID 服务器" };
        var relayServer = new TextBox { Header = "中继服务器" };
        var apiServer = new TextBox { Header = "API 服务器" };
        var key = new TextBox { Header = "公钥 Key" };
        var status = UiFactory.Caption("");
        bool busy = false;
        void ShowStatus(string message, bool success = false)
        {
            status.Text = message;
            status.Foreground = success ? UiFactory.SuccessText : UiFactory.SubtleText;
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

    private static FrameworkElement BuildDiagnosticsTab(AppShellController shell)
    {
        var gpu = shell.GpuReport;
        var diag = shell.Diagnostics;
        var gpuBody = new StackPanel { Spacing = 8 };
        gpuBody.Children.Add(UiFactory.Title("显卡与显示器", 15));
        gpuBody.Children.Add(UiFactory.KeyValueRow("GPU", gpu.PrimaryGpu?.Description ?? "未检测到"));
        gpuBody.Children.Add(UiFactory.KeyValueRow("显存 / D3D11", $"{gpu.PrimaryGpu?.DedicatedVramGb:F2} GiB · {gpu.D3D11FeatureLevel}"));
        gpuBody.Children.Add(UiFactory.KeyValueRow("显示器", gpu.PrimaryDisplay.DisplayLabel));

        var logBody = new StackPanel { Spacing = 10 };
        var optToggle = new ToggleSwitch { Header = "记录诊断日志与性能采样", IsOn = diag.PerfRecordingEnabled };
        optToggle.Toggled += async (_, _) =>
        {
            bool enabled = optToggle.IsOn;
            optToggle.IsEnabled = false;
            try
            {
                await Task.Run(() =>
                {
                    diag.VerboseLoggingEnabled = enabled;
                    diag.PerfRecordingEnabled = enabled;
                });
            }
            finally { optToggle.IsEnabled = true; }
        };
        logBody.Children.Add(optToggle);
        var status = UiFactory.Caption("");
        logBody.Children.Add(UiFactory.PrimaryButton("导出脱敏诊断包", async (sender, _) =>
        {
            var button = (Button)sender;
            button.IsEnabled = false;
            status.Text = "正在导出…";
            try { status.Text = $"已导出：{await Task.Run(() => diag.ExportDiagnosticBundle(gpu))}"; }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            { status.Text = "无法导出诊断包，请检查文件夹权限后重试。"; }
            finally { button.IsEnabled = true; }
        }));
        logBody.Children.Add(status);
        return new StackPanel { Spacing = 14, Children = { UiFactory.Card(gpuBody), UiFactory.Card(logBody) } };
    }
}
