// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// WinUI 3 七页签设置页（SelectorBar 风格页签 + SettingsCard 卡片行）。

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class SettingsView
{
    private static readonly string[] TabLabels = ["常规", "安全", "串流", "键盘", "网络", "诊断", "关于"];
    private static readonly string[] ResolutionOptions = ["原始分辨率", "1080p", "720p"];
    private static readonly int[] FpsValues = [30, 60, 120, 165];
    private static readonly string[] FpsLabels = ["30", "60", "120", "165"];
    private static readonly string[] ThemeLabels = ["跟随系统", "浅色", "深色"];
    private static readonly string[] ModifierLabels = ["Ctrl", "Cmd / Win", "Alt / Opt"];

    internal static UIElement Build(int selectedTab, AppShellController shell, Action<int> selectTab)
    {
        int activeTab = Math.Clamp(selectedTab, 0, TabLabels.Length - 1);
        var root = new StackPanel { Spacing = 14, MaxWidth = 840, HorizontalAlignment = HorizontalAlignment.Stretch };

        var tabBar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 24 };
        for (int index = 0; index < TabLabels.Length; index++)
        {
            int tab = index;
            bool isActive = tab == activeTab;
            var label = new TextBlock
            {
                Text = TabLabels[tab],
                FontSize = 14,
                FontWeight = isActive ? FontWeights.SemiBold : FontWeights.Normal,
                Foreground = isActive ? UiFactory.SubtleText : UiFactory.MutedText,
            };
            var indicator = new Border
            {
                Width = 18,
                Height = 3,
                CornerRadius = new CornerRadius(1.5),
                HorizontalAlignment = HorizontalAlignment.Center,
                Background = isActive ? UiFactory.PrimaryBlue : UiFactory.Transparent,
            };
            var tabContent = new StackPanel { Spacing = 6, HorizontalAlignment = HorizontalAlignment.Center };
            tabContent.Children.Add(label);
            tabContent.Children.Add(indicator);

            var button = new Button
            {
                Content = tabContent,
                Background = UiFactory.Transparent,
                BorderThickness = new Thickness(0),
                Padding = new Thickness(2, 4, 2, 0),
                CornerRadius = new CornerRadius(4),
            };
            UiFactory.SetButtonHover(button, UiFactory.Transparent, UiFactory.SubtleText);
            button.Click += (_, _) =>
            {
                if (tab != activeTab) selectTab(tab);
            };
            tabBar.Children.Add(button);
        }

        root.Children.Add(tabBar);
        root.Children.Add(activeTab switch
        {
            0 => BuildGeneralTab(shell),
            1 => BuildSecurityTab(shell.RustDesk),
            2 => BuildStreamTab(shell),
            3 => BuildKeyboardTab(shell),
            4 => BuildNetworkTab(shell.RustDesk),
            5 => BuildDiagnosticsTab(shell),
            _ => BuildAboutTab(),
        });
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

        var choices = new RadioMenuFlyoutItem[ModifierLabels.Length, ModifierLabels.Length];
        for (int source = 0; source < ModifierLabels.Length; source++)
        {
            int input = source;
            var submenu = new MenuFlyoutSubItem { Text = ModifierLabels[input], IsTabStop = isTabStop };
            for (int target = 0; target < ModifierLabels.Length; target++)
            {
                var modifier = (StreamModifier)target;
                var item = new RadioMenuFlyoutItem
                {
                    Text = ModifierLabels[target], GroupName = $"modifier-{input}", IsTabStop = isTabStop,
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

    private static FrameworkElement BuildGeneralTab(AppShellController shell)
    {
        var panel = new StackPanel { Spacing = 4 };

        panel.Children.Add(UiFactory.SettingsGroupTitle("启动", isFirst: true));
        var autoStart = UiFactory.SettingsToggle(shell.AutoStartEnabled);
        autoStart.Toggled += (_, _) => shell.AutoStartEnabled = autoStart.IsOn;
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE7E8", "开机自动启动", "登录系统后在后台启动，可随时被已配对设备连接", autoStart));

        panel.Children.Add(UiFactory.SettingsGroupTitle("外观"));
        int themeIndex = shell.AppTheme switch
        {
            ElementTheme.Light => 1,
            ElementTheme.Dark => 2,
            _ => 0,
        };
        var themeSelector = UiFactory.SegmentedControl(ThemeLabels, themeIndex, index =>
        {
            shell.SetAppTheme(index switch
            {
                1 => ElementTheme.Light,
                2 => ElementTheme.Dark,
                _ => ElementTheme.Default,
            });
        });
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE793", "外观", "切换浅色、深色或跟随系统主题", themeSelector));

        panel.Children.Add(UiFactory.SettingsGroupTitle("被控"));
        var privacyToggle = UiFactory.SettingsToggle(shell.BlockLocalScreenOnControl);
        privacyToggle.Toggled += (_, _) => shell.BlockLocalScreenOnControl = privacyToggle.IsOn;
        panel.Children.Add(UiFactory.SettingsCard(
            "\uED1A", "被控时遮挡本机屏幕并静音",
            "物理显示器显示黑屏、扬声器静音；断开或锁屏后自动恢复", privacyToggle));

        return panel;
    }

    private static FrameworkElement BuildSecurityTab(KfrRdBridgeClient bridge)
    {
        string[] methods = ["use-temporary-password", "use-permanent-password", "use-both-passwords"];
        var panel = new StackPanel { Spacing = 4 };
        var feedback = UiFactory.Caption("");
        bool busy = false;
        bool loaded = false;
        bool syncing = false;

        panel.Children.Add(UiFactory.SettingsGroupTitle("访问权限", isFirst: true));
        var sameAccountToggle = UiFactory.SettingsToggle(true);
        sameAccountToggle.IsEnabled = false;
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE716", "允许同账号设备控制本机", "已登录同一账号的设备可以直接连接", sameAccountToggle));

        panel.Children.Add(UiFactory.SettingsGroupTitle("密码"));
        var methodCombo = new ComboBox
        {
            Width = 220,
            IsEnabled = false,
            ItemsSource = new[] { "仅一次性密码", "仅固定密码", "一次性密码或固定密码" },
        };
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE8D7", "密码验证方式", "控制远端连接本机时允许使用的密码类型", methodCombo));

        var passwordBox = new PasswordBox { Width = 180, PlaceholderText = "输入新固定密码", IsEnabled = false };
        var saveButton = UiFactory.PrimaryButton("保存");
        saveButton.IsEnabled = false;
        var refreshButton = UiFactory.SecondaryButton("刷新");
        var passwordControls = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        passwordControls.Children.Add(passwordBox);
        passwordControls.Children.Add(saveButton);
        passwordControls.Children.Add(refreshButton);

        var passwordCard = UiFactory.SettingsCard(
            "\uE192", "固定密码", "正在读取状态…", passwordControls);
        panel.Children.Add(passwordCard);
        panel.Children.Add(feedback);

        void SetPasswordDescription(string text)
        {
            if (passwordCard.Child is Grid grid &&
                grid.Children.Count > 1 &&
                grid.Children[1] is StackPanel textStack &&
                textStack.Children.Count > 1 &&
                textStack.Children[1] is TextBlock desc)
            {
                desc.Text = text;
            }
        }

        void UpdateEnabled()
        {
            sameAccountToggle.IsEnabled = loaded && !busy;
            passwordBox.IsEnabled = methodCombo.IsEnabled = loaded && !busy;
            refreshButton.IsEnabled = !busy;
            saveButton.IsEnabled = loaded && !busy && passwordBox.Password.Length > 0 && methodCombo.SelectedIndex >= 0;
        }

        async Task SyncStatusAsync(bool writePassword)
        {
            if (busy) return;
            string secret = passwordBox.Password;
            int selected = methodCombo.SelectedIndex;
            if (writePassword && (!loaded || secret.Length == 0 || selected < 0)) return;
            busy = true;
            feedback.Text = writePassword ? "正在保存…" : "";
            UpdateEnabled();
            try
            {
                if (writePassword)
                {
                    await Task.Run(() => bridge.SetPermanentPassword(secret, methods[selected]));
                    passwordBox.Password = "";
                    feedback.Text = "已保存固定密码与验证方式。";
                    feedback.Foreground = UiFactory.SuccessText;
                }
                var result = await Task.Run(bridge.GetPermanentPasswordStatus);
                SetPasswordDescription(result.HasPassword ? "已设置 · 用于无人值守连接" : "尚未设置 · 用于无人值守连接");
                int index = Array.IndexOf(methods, result.VerificationMethod);
                syncing = true;
                try
                {
                    sameAccountToggle.IsOn = result.AllowSameAccount;
                    methodCombo.SelectedIndex = result.VerificationMethod.Length == 0 ? 2 : index;
                }
                finally { syncing = false; }

                if (methodCombo.SelectedIndex < 0)
                {
                    feedback.Text = "当前验证方式无法识别，请选择上方验证方式。";
                    feedback.Foreground = UiFactory.MutedText;
                }
                loaded = true;
            }
            catch (KfrRdBridgeException error)
            {
                loaded = false;
                SetPasswordDescription("固定密码状态不可用");
                feedback.Text = error.Message;
                feedback.Foreground = UiFactory.DangerRed;
            }
            finally
            {
                busy = false;
                UpdateEnabled();
            }
        }

        sameAccountToggle.Toggled += async (_, _) =>
        {
            if (syncing || !loaded || busy) return;
            bool next = sameAccountToggle.IsOn;
            busy = true;
            UpdateEnabled();
            try
            {
                await Task.Run(() => bridge.SetAllowSameAccount(next));
                feedback.Text = next ? "已开启同账号设备免密控制。" : "已关闭同账号设备免密控制。";
                feedback.Foreground = UiFactory.SuccessText;
            }
            catch (KfrRdBridgeException error)
            {
                syncing = true;
                try { sameAccountToggle.IsOn = !next; }
                finally { syncing = false; }
                feedback.Text = error.Message;
                feedback.Foreground = UiFactory.DangerRed;
            }
            finally
            {
                busy = false;
                UpdateEnabled();
            }
        };

        refreshButton.Click += async (_, _) => await SyncStatusAsync(false);
        saveButton.Click += async (_, _) => await SyncStatusAsync(true);
        passwordBox.PasswordChanged += (_, _) => UpdateEnabled();
        methodCombo.SelectionChanged += (_, _) => UpdateEnabled();
        panel.Loaded += async (_, _) => await SyncStatusAsync(false);
        return panel;
    }

    private static FrameworkElement BuildStreamTab(AppShellController shell)
    {
        var panel = new StackPanel { Spacing = 4 };

        panel.Children.Add(UiFactory.SettingsGroupTitle("画面", isFirst: true));
        var resolutionCombo = new ComboBox
        {
            Width = 180,
            ItemsSource = ResolutionOptions,
            SelectedIndex = Math.Max(0, Array.IndexOf(ResolutionOptions, shell.CaptureResolution)),
        };
        resolutionCombo.SelectionChanged += (_, _) =>
        {
            if (resolutionCombo.SelectedIndex is >= 0 and int idx && idx < ResolutionOptions.Length)
                shell.CaptureResolution = ResolutionOptions[idx];
        };
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE740", "采集分辨率", "降低分辨率可减少带宽占用", resolutionCombo));

        int fpsIndex = Array.IndexOf(FpsValues, shell.TargetFps);
        var fpsSegment = UiFactory.SegmentedControl(FpsLabels, fpsIndex >= 0 ? fpsIndex : 1, index =>
        {
            shell.TargetFps = FpsValues[index];
        });
        panel.Children.Add(UiFactory.SettingsCard(
            "\uEC4A", "目标帧率", "默认串流帧率上限（FPS）", fpsSegment));

        panel.Children.Add(UiFactory.SettingsGroupTitle("硬件"));
        var gpu = shell.GpuReport;
        var supportedCodecs = gpu.Codecs
            .Where(codec => codec.HardwareEncode || codec.HardwareDecode)
            .Select(codec => codec.CodecName)
            .ToArray();
        string codecSummary = supportedCodecs.Length > 0
            ? $"{string.Join(" · ", supportedCodecs)} 可用"
            : "未检测到硬件视频编解码器";

        var statusBadge = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, VerticalAlignment = VerticalAlignment.Center };
        statusBadge.Children.Add(UiFactory.Icon(
            gpu.D3D11HardwareDeviceOk ? "\uE73E" : "\uE7BA",
            14,
            gpu.D3D11HardwareDeviceOk ? UiFactory.SuccessText : UiFactory.MutedText));
        string gpuLabel = gpu.PrimaryGpu is { } primary
            ? $"D3D11 · {primary.Description}"
            : "D3D11 未就绪";
        statusBadge.Children.Add(UiFactory.Caption(
            gpuLabel,
            gpu.D3D11HardwareDeviceOk ? UiFactory.SuccessText : UiFactory.MutedText,
            wrap: false));

        panel.Children.Add(UiFactory.SettingsCard("\uE950", "硬件编解码", codecSummary, statusBadge));
        return panel;
    }

    private static FrameworkElement BuildKeyboardTab(AppShellController shell)
    {
        var panel = new StackPanel { Spacing = 4 };
        bool syncing = false;

        panel.Children.Add(UiFactory.SettingsGroupTitle("键盘映射", isFirst: true));
        var smartToggle = UiFactory.SettingsToggle(shell.KeyboardMapping.SmartMatch);
        var ctrlCombo = new ComboBox { Width = 160, ItemsSource = ModifierLabels, SelectedIndex = (int)shell.KeyboardMapping.Ctrl };
        var cmdCombo = new ComboBox { Width = 160, ItemsSource = ModifierLabels, SelectedIndex = (int)shell.KeyboardMapping.Cmd };
        var altCombo = new ComboBox { Width = 160, ItemsSource = ModifierLabels, SelectedIndex = (int)shell.KeyboardMapping.Alt };

        void ApplyModifier(int source, int targetIndex)
        {
            if (syncing || targetIndex < 0) return;
            var modifier = (StreamModifier)targetIndex;
            var current = shell.KeyboardMapping;
            var next = source switch
            {
                0 => current with { SmartMatch = false, Ctrl = modifier },
                1 => current with { SmartMatch = false, Cmd = modifier },
                _ => current with { SmartMatch = false, Alt = modifier },
            };
            syncing = true;
            try { smartToggle.IsOn = false; }
            finally { syncing = false; }
            shell.SetKeyboardMapping(next);
        }

        smartToggle.Toggled += (_, _) =>
        {
            if (syncing) return;
            shell.SetKeyboardMapping(shell.KeyboardMapping with { SmartMatch = smartToggle.IsOn });
        };
        ctrlCombo.SelectionChanged += (_, _) => ApplyModifier(0, ctrlCombo.SelectedIndex);
        cmdCombo.SelectionChanged += (_, _) => ApplyModifier(1, cmdCombo.SelectedIndex);
        altCombo.SelectionChanged += (_, _) => ApplyModifier(2, altCombo.SelectedIndex);

        panel.Children.Add(UiFactory.SettingsCard(
            "\uE734", "智能匹配目标系统", "按远端系统自动交换 Ctrl 与 ⌘ / Win", smartToggle));
        panel.Children.Add(UiFactory.SettingsCard("\uE765", "Ctrl 映射到", null, ctrlCombo));
        panel.Children.Add(UiFactory.SettingsCard("\uE765", "⌘ / Win 映射到", null, cmdCombo));
        panel.Children.Add(UiFactory.SettingsCard("\uE765", "Alt / Option 映射到", null, altCombo));

        panel.Children.Add(UiFactory.SettingsGroupTitle("快捷键"));
        var shortcutsToggle = UiFactory.SettingsToggle(shell.KeyboardMapping.PassSystemShortcuts);
        shortcutsToggle.Toggled += (_, _) =>
            shell.SetKeyboardMapping(shell.KeyboardMapping with { PassSystemShortcuts = shortcutsToggle.IsOn });
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE75B", "向远端透传系统快捷键", "例如 Alt+Tab、Win 键；关闭后由本机系统处理", shortcutsToggle));

        return panel;
    }

    private static FrameworkElement BuildNetworkTab(KfrRdBridgeClient bridge)
    {
        var panel = new StackPanel { Spacing = 4 };
        panel.Children.Add(UiFactory.SettingsGroupTitle("服务器（兼容 RustDesk）", isFirst: true));

        var idServer = new TextBox { Width = 260, PlaceholderText = "id.example.test:21116" };
        var relayServer = new TextBox { Width = 260, PlaceholderText = "relay.example.test:21117" };
        var apiServer = new TextBox { Width = 260, PlaceholderText = "https://api.example.test" };
        var key = new TextBox { Width = 260, PlaceholderText = "id_ed25519.pub 内容" };
        var status = UiFactory.Caption("");
        bool busy = false;

        void ShowStatus(string message, bool success = false)
        {
            status.Text = message;
            status.Foreground = success ? UiFactory.SuccessText : UiFactory.MutedText;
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
                var draft = new RustDeskServerConfig(
                    idServer.Text.Trim(), relayServer.Text.Trim(),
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

        var pasteButton = UiFactory.SecondaryButton("一键粘贴", async (_, _) =>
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
        });
        var saveButton = UiFactory.PrimaryButton("保存", async (_, _) => await UpdateAsync(true));
        var actionButtons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        actionButtons.Children.Add(pasteButton);
        actionButtons.Children.Add(saveButton);

        panel.Children.Add(UiFactory.SettingsCard("\uE968", "ID 服务器", null, idServer));
        panel.Children.Add(UiFactory.SettingsCard("\uE8AB", "中继服务器", null, relayServer));
        panel.Children.Add(UiFactory.SettingsCard("\uE753", "API 服务器", null, apiServer));
        panel.Children.Add(UiFactory.SettingsCard("\uE192", "公钥 Key", null, key));
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE77F", "从剪贴板导入配置", "粘贴四项服务器配置后自动填入，请核对后保存", actionButtons));
        panel.Children.Add(status);

        panel.Loaded += async (_, _) => await UpdateAsync(false);
        return panel;
    }

    private static FrameworkElement BuildDiagnosticsTab(AppShellController shell)
    {
        var gpu = shell.GpuReport;
        var diag = shell.Diagnostics;
        var panel = new StackPanel { Spacing = 4 };

        panel.Children.Add(UiFactory.SettingsGroupTitle("记录（默认关闭）", isFirst: true));
        var verboseToggle = UiFactory.SettingsToggle(diag.VerboseLoggingEnabled);
        verboseToggle.Toggled += async (_, _) =>
        {
            bool enabled = verboseToggle.IsOn;
            verboseToggle.IsEnabled = false;
            try { await Task.Run(() => diag.VerboseLoggingEnabled = enabled); }
            finally { verboseToggle.IsEnabled = true; }
        };
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE8A5", "详细诊断日志", "自动隐藏密码、Token 与哈希；4 MB 滚动保存", verboseToggle));

        var perfToggle = UiFactory.SettingsToggle(diag.PerfRecordingEnabled);
        perfToggle.Toggled += async (_, _) =>
        {
            bool enabled = perfToggle.IsOn;
            perfToggle.IsEnabled = false;
            try { await Task.Run(() => diag.PerfRecordingEnabled = enabled); }
            finally { perfToggle.IsEnabled = true; }
        };
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE9D9", "串流性能记录", "每秒 2 次采样：帧率、GPU 耗时、内存与卡顿原因", perfToggle));

        panel.Children.Add(UiFactory.SettingsGroupTitle("导出"));
        var status = UiFactory.Caption("");
        var exportButton = UiFactory.PrimaryButton("导出", async (sender, _) =>
        {
            var button = (Button)sender;
            button.IsEnabled = false;
            status.Text = "正在导出…";
            status.Foreground = UiFactory.MutedText;
            try
            {
                string path = await Task.Run(() => diag.ExportDiagnosticBundle(gpu));
                status.Text = $"已导出：{path}";
                status.Foreground = UiFactory.SuccessText;
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                status.Text = "无法导出诊断包，请检查文件夹权限后重试。";
                status.Foreground = UiFactory.DangerRed;
            }
            finally { button.IsEnabled = true; }
        });
        panel.Children.Add(UiFactory.SettingsCard(
            "\uEDE1", "导出脱敏诊断包", "包含日志、性能样本与硬件信息，不含任何凭据", exportButton));

        panel.Children.Add(UiFactory.SettingsGroupTitle("硬件信息"));
        var hwBody = new StackPanel { Spacing = 6 };
        hwBody.Children.Add(UiFactory.KeyValueRow("GPU", gpu.PrimaryGpu?.Description ?? "未检测到"));
        hwBody.Children.Add(UiFactory.KeyValueRow("显存 / D3D11", $"{gpu.PrimaryGpu?.DedicatedVramGb:F2} GiB · {gpu.D3D11FeatureLevel}"));
        hwBody.Children.Add(UiFactory.KeyValueRow("显示器", gpu.PrimaryDisplay.DisplayLabel));
        panel.Children.Add(UiFactory.Card(hwBody, new Thickness(16, 12, 16, 12)));
        panel.Children.Add(status);
        return panel;
    }

    private static FrameworkElement BuildAboutTab()
    {
        var panel = new StackPanel { Spacing = 4 };
        string version = typeof(SettingsView).Assembly.GetName().Version?.ToString(3) ?? "0.1.0";
        var copyFeedback = UiFactory.Caption("");

        var copyButton = UiFactory.SecondaryButton("复制版本信息", (_, _) =>
        {
            UiFactory.CopyToClipboard($"KenFutRemote {version} (Windows · AGPL-3.0-only)");
            copyFeedback.Text = "已复制版本信息。";
            copyFeedback.Foreground = UiFactory.SuccessText;
        });
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE71D", "KenFutRemote", $"版本 {version} · AGPL-3.0-only", copyButton));

        var licenseButton = UiFactory.SecondaryButton("查看", async (sender, _) =>
        {
            if (sender is FrameworkElement { XamlRoot: { } xamlRoot })
            {
                await UiFactory.ShowMessageAsync(
                    xamlRoot,
                    "第三方许可",
                    "本软件基于 AGPL-3.0-only 许可发布。\n\n包含并遵循以下开源组件的许可协议：\n• RustDesk 协议兼容层（AGPL-3.0-only）\n• Windows App SDK / WinUI 3（MIT）\n• Font Awesome Free 品牌图标（CC BY 4.0）",
                    "关闭");
            }
        });
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE8A5", "第三方许可", "RustDesk 协议兼容层、WinUI 3、Font Awesome Free 等", licenseButton));
        panel.Children.Add(copyFeedback);
        return panel;
    }
}
