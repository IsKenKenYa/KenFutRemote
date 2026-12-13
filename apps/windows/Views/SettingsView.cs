// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// WinUI 3 七页签设置页（SelectorBar 风格页签 + SettingsCard 卡片行）。

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class SettingsView
{
    private static readonly string[] TabLabels = ["常规", "安全", "串流", "键盘", "网络", "诊断", "关于"];
    private static readonly string[] StreamPresetKeys = ["auto", "balanced_60", "smooth_144", "ultra_240"];
    private static readonly string[] StreamPresetLabels = ["自动", "均衡 60Hz", "流畅高刷 120/144Hz", "极速原画 165/240Hz"];
    private static readonly string[] CodecKeys = ["auto", "h265", "h264", "av1"];
    private static readonly string[] CodecLabels = ["自动（硬件优先）", "H.265", "H.264", "AV1"];
    private static readonly string[] ThemeLabels = ["跟随系统", "浅色", "深色"];
    private static readonly string[] ModifierLabels = ["Ctrl", "Cmd / Win", "Alt / Opt"];

    internal static UIElement Build(int selectedTab, AppShellController shell, Action<int> selectTab,
        Action? onServerConfigSaved = null)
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
            4 => BuildNetworkTab(shell.RustDesk, onServerConfigSaved),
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
        var startupStatus = UiFactory.Caption("", UiFactory.DangerRed);
        bool changingStartup = false;
        autoStart.Toggled += async (_, _) =>
        {
            if (changingStartup || autoStart.IsOn == shell.AutoStartEnabled) return;
            changingStartup = true;
            autoStart.IsEnabled = false;
            startupStatus.Text = "";
            try { await shell.SetAutoStartEnabledAsync(autoStart.IsOn); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Security.SecurityException)
            {
                startupStatus.Text = "无法更新开机启动，请检查注册表权限后重试。";
            }
            finally
            {
                autoStart.IsOn = shell.AutoStartEnabled;
                autoStart.IsEnabled = true;
                changingStartup = false;
            }
        };
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE7E8", "开机自动启动", "登录 Windows 时启动应用", autoStart));
        panel.Children.Add(startupStatus);

        panel.Children.Add(UiFactory.SettingsGroupTitle("系统服务"));
        panel.Children.Add(BuildSystemServiceCard(shell.RustDesk));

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

        panel.Children.Add(UiFactory.SettingsGroupTitle("电源"));
        var sleepMode = new ComboBox
        {
            ItemsSource = new[] { "关闭", "始终", "仅接通电源" },
            SelectedIndex = (int)shell.SleepPreventionMode,
        };
        AutomationProperties.SetName(sleepMode, "防止本机休眠");
        sleepMode.SelectionChanged += (_, _) =>
        {
            if (sleepMode.SelectedIndex >= 0) shell.SleepPreventionMode = (SleepPreventionMode)sleepMode.SelectedIndex;
        };
        panel.Children.Add(UiFactory.SettingsCard(KfrIcons.Power, "防止本机休眠", "关闭时仅在会话期间保持唤醒", sleepMode));

        panel.Children.Add(UiFactory.SettingsGroupTitle("被控"));
        var privacyToggle = UiFactory.SettingsToggle(shell.BlockLocalScreenOnControl);
        privacyToggle.Toggled += (_, _) => shell.BlockLocalScreenOnControl = privacyToggle.IsOn;
        panel.Children.Add(UiFactory.SettingsCard(
            "\uED1A", "被控时请求隐私屏",
            "当前连接组件只记录此设置，屏幕仍可见。", privacyToggle));

        return panel;
    }

    private static FrameworkElement BuildSystemServiceCard(KfrRdBridgeClient bridge)
    {
        var status = UiFactory.Caption("正在读取服务状态…");
        var feedback = UiFactory.Caption("");
        feedback.TextWrapping = TextWrapping.Wrap;
        var install = new Button { Content = "安装", IsEnabled = false };
        var start = new Button { Content = "启动", IsEnabled = false };
        var stop = new Button { Content = "停止", IsEnabled = false };
        var refresh = new Button { Content = "刷新", IsEnabled = false };
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
        actions.Children.Add(install);
        actions.Children.Add(start);
        actions.Children.Add(stop);
        actions.Children.Add(refresh);
        var controls = new StackPanel { Spacing = 6 };
        controls.Children.Add(status);
        controls.Children.Add(actions);
        controls.Children.Add(feedback);
        var card = UiFactory.SettingsCard("\uE713", "后台服务", "支持锁屏和 UAC 控制", controls);

        bool busy = false;
        async Task UpdateAsync(string? action = null)
        {
            if (busy) return;
            busy = true;
            install.IsEnabled = start.IsEnabled = stop.IsEnabled = refresh.IsEnabled = false;
            feedback.Text = "";
            status.Text = action is null ? "正在读取服务状态…" : "正在等待系统服务…";
            try
            {
                if (action is not null) await WindowsSystemTray.RunServiceActionAsync(action);
            }
            catch (Exception ex) { feedback.Text = ex.Message; }
            finally
            {
                var (service, installerPresent) = await Task.Run(() =>
                {
                    bool hasInstaller = WindowsSystemTray.IsServiceBinaryPresent();
                    try
                    {
                        var reported = bridge.GetServiceStatus();
                        if (reported is { Backend: "windows_scm", State: not "unknown" })
                            return (reported, hasInstaller);
                    }
                    catch (KfrRdBridgeException)
                    {
                        // 当前连接组件可能尚未提供系统服务 RPC。
                    }
                    return (WindowsSystemTray.QueryScmServiceStatus(), hasInstaller);
                });
                status.Text = service.State switch
                {
                    "not_installed" => "未安装",
                    "stopped" => "已停止",
                    "starting" => "正在启动",
                    "running" => "运行中",
                    "stopping" => "正在停止",
                    _ => "无法读取服务状态",
                };
                install.IsEnabled = service.State == "not_installed" && installerPresent;
                start.IsEnabled = service.State == "stopped";
                stop.IsEnabled = service.Running;
                refresh.IsEnabled = true;
                busy = false;
            }
        }

        card.Loaded += async (_, _) => await UpdateAsync();
        install.Click += async (_, _) => await UpdateAsync("install");
        start.Click += async (_, _) => await UpdateAsync("start");
        stop.Click += async (_, _) => await UpdateAsync("stop");
        refresh.Click += async (_, _) => await UpdateAsync();
        return card;
    }

    private static FrameworkElement BuildSecurityTab(KfrRdBridgeClient bridge)
    {
        string[] methods = ["use-temporary-password", "use-permanent-password", "use-both-passwords"];
        var panel = new StackPanel { Spacing = 4 };
        var feedback = UiFactory.Caption("");
        bool busy = false;
        bool syncing = false;
        KfrRdPasswordStatus? current = null;

        panel.Children.Add(UiFactory.SettingsGroupTitle("访问权限", isFirst: true));
        var sameAccountToggle = UiFactory.SettingsToggle(true);
        sameAccountToggle.IsEnabled = false;
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE716", "允许同账号设备控制本机", "已登录同一账号的设备可以直接连接", sameAccountToggle));
        AddAutoLockSetting(panel, bridge);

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
        var clearButton = UiFactory.SecondaryButton("清除固定密码");
        clearButton.Visibility = Visibility.Collapsed;
        var passwordControls = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        passwordControls.Children.Add(passwordBox);
        passwordControls.Children.Add(saveButton);
        passwordControls.Children.Add(clearButton);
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
            bool ready = current is not null && !busy;
            sameAccountToggle.IsEnabled = passwordBox.IsEnabled = methodCombo.IsEnabled = ready;
            refreshButton.IsEnabled = !busy;
            saveButton.IsEnabled = ready && passwordBox.Password.Length > 0 && methodCombo.SelectedIndex >= 0;
            clearButton.Visibility = current?.HasPassword == true ? Visibility.Visible : Visibility.Collapsed;
            clearButton.IsEnabled = ready;
        }

        void ApplyStatus()
        {
            var result = current;
            if (result is null) return;
            SetPasswordDescription(result.HasPassword ? "已设置 · 用于无人值守连接" : "尚未设置 · 用于无人值守连接");
            syncing = true;
            try
            {
                sameAccountToggle.IsOn = result.AllowSameAccount;
                methodCombo.SelectedIndex = Array.IndexOf(methods, result.VerificationMethod);
            }
            finally { syncing = false; }
        }

        async Task UpdateAsync(Func<KfrRdPasswordStatus> operation, string success = "", bool clearInput = false)
        {
            if (busy) return;
            busy = true;
            feedback.Text = "";
            UpdateEnabled();
            try
            {
                current = await Task.Run(operation);
                if (clearInput) passwordBox.Password = "";
                feedback.Text = success;
                feedback.Foreground = UiFactory.SuccessText;
            }
            catch (KfrRdBridgeException error)
            {
                if (current is null) SetPasswordDescription("固定密码状态不可用");
                feedback.Text = error.Message;
                feedback.Foreground = UiFactory.DangerRed;
            }
            finally
            {
                ApplyStatus();
                busy = false;
                UpdateEnabled();
            }
        }

        sameAccountToggle.Toggled += async (_, _) =>
        {
            bool enabled = sameAccountToggle.IsOn;
            if (syncing || current is not { } previous || enabled == previous.AllowSameAccount) return;
            await UpdateAsync(() =>
            {
                bridge.SetAllowSameAccount(enabled);
                return previous with { AllowSameAccount = enabled };
            }, enabled ? "已开启同账号设备免密控制。" : "已关闭同账号设备免密控制。");
        };
        methodCombo.SelectionChanged += async (_, _) =>
        {
            int selected = methodCombo.SelectedIndex;
            if (syncing || current is not { } previous || selected < 0 || methods[selected] == previous.VerificationMethod) return;
            await UpdateAsync(() =>
            {
                var result = bridge.SetApproveMode(methods[selected]);
                if (!result.Ok) throw new KfrRdBridgeException("验证方式未保存，请重试。");
                return previous with { VerificationMethod = result.VerificationMethod };
            }, "已保存验证方式。");
        };
        clearButton.Click += async (_, _) =>
        {
            if (current is not { HasPassword: true } previous) return;
            await UpdateAsync(() =>
            {
                var result = bridge.ClearPermanentPassword();
                if (!result.Ok || result.HasPassword) throw new KfrRdBridgeException("固定密码未清除，请重试。");
                return previous with { HasPassword = false };
            }, "已清除固定密码。", clearInput: true);
        };

        async Task SavePasswordAsync()
        {
            if (!saveButton.IsEnabled || current is not { } previous) return;
            string secret = passwordBox.Password;
            string method = methods[methodCombo.SelectedIndex];
            await UpdateAsync(() =>
            {
                bridge.SetPermanentPassword(secret, method);
                return previous with { HasPassword = true };
            }, "已保存固定密码。", clearInput: true);
        }

        refreshButton.Click += async (_, _) => await UpdateAsync(bridge.GetPermanentPasswordStatus);
        saveButton.Click += async (_, _) => await SavePasswordAsync();
        UiFactory.SubmitOnEnter(passwordBox, SavePasswordAsync);
        passwordBox.PasswordChanged += (_, _) => UpdateEnabled();
        panel.Loaded += async (_, _) => await UpdateAsync(bridge.GetPermanentPasswordStatus);
        return panel;
    }

    private static FrameworkElement BuildStreamTab(AppShellController shell)
    {
        var panel = new StackPanel { Spacing = 4 };
        var feedback = UiFactory.Caption("");

        panel.Children.Add(UiFactory.SettingsGroupTitle("超级拼装引擎", isFirst: true));
        panel.Children.Add(AssemblySettingsView.Build(shell.RustDesk));
        panel.Children.Add(UiFactory.SettingsGroupTitle("画面"));
        var presetWarning = new InfoBar
        {
            Severity = InfoBarSeverity.Warning,
            IsClosable = false,
            Title = "高帧率负载提示",
            Message = "极速原画（165/240Hz）会显著提升 GPU 编解码与网络带宽占用；如出现卡顿可切换回流畅高刷或均衡档。",
            IsOpen = shell.StreamPreset == "ultra_240",
            Margin = new Thickness(0, 4, 0, 4),
        };

        int presetIndex = Array.IndexOf(StreamPresetKeys, shell.StreamPreset);
        var presetSegment = UiFactory.SegmentedControl(StreamPresetLabels, presetIndex >= 0 ? presetIndex : 0, async index =>
        {
            string preset = StreamPresetKeys[index];
            int refreshHz = shell.GpuReport.PrimaryDisplay.RefreshHz;
            int targetFps = AppShellController.PresetTargetFps(preset, refreshHz);
            shell.SetStreamPreference(preset, preset == "auto" ? 0 : targetFps);
            presetWarning.IsOpen = preset == "ultra_240";
            feedback.Text = "正在保存串流预设…";
            feedback.Foreground = UiFactory.MutedText;
            try
            {
                var result = await shell.RustDesk.SetStreamPresetAsync(AppShellController.ResolveEffectivePreset(preset, refreshHz));
                if (shell.StreamPreset != preset) return;
                if (!result.Ok) throw new KfrRdBridgeException("串流预设未保存，请重试。");
                if (preset != "auto" && result.TargetFps > 0)
                {
                    targetFps = result.TargetFps;
                    shell.SetStreamPreference(preset, targetFps);
                }
                feedback.Text = $"已切换为「{StreamPresetLabels[index]}」（目标 {targetFps} FPS）。";
                feedback.Foreground = UiFactory.SuccessText;
            }
            catch (KfrRdBridgeException error)
            {
                feedback.Text = error.Message;
                feedback.Foreground = UiFactory.DangerRed;
            }
        });
        panel.Children.Add(UiFactory.SettingsCard(
            "\uEC4A", "帧率与画质预设", "按网络与显示器刷新率选择串流档位", presetSegment));
        panel.Children.Add(presetWarning);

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

        int codecIndex = Array.IndexOf(CodecKeys, shell.PreferredCodec);
        var codecCombo = new ComboBox
        {
            Width = 200,
            ItemsSource = CodecLabels,
            SelectedIndex = codecIndex >= 0 ? codecIndex : 0,
        };
        codecCombo.SelectionChanged += async (_, _) =>
        {
            if (codecCombo.SelectedIndex is not (>= 0 and int idx) || idx >= CodecKeys.Length) return;
            string codec = CodecKeys[idx];
            if (shell.PreferredCodec == codec) return;
            shell.PreferredCodec = codec;
            feedback.Text = "正在保存首选编码器…";
            feedback.Foreground = UiFactory.MutedText;
            try
            {
                await shell.RustDesk.SetPreferredCodecAsync(codec);
                if (shell.PreferredCodec != codec) return;
                feedback.Text = $"首选视频编码器已设为「{CodecLabels[idx]}」。";
                feedback.Foreground = UiFactory.SuccessText;
            }
            catch (KfrRdBridgeException error)
            {
                feedback.Text = error.Message;
                feedback.Foreground = UiFactory.DangerRed;
            }
        };
        var advancedContent = new StackPanel { Spacing = 4 };
        advancedContent.Children.Add(UiFactory.SettingsCard(
            "\uE713", "首选视频编码器", "默认按硬件能力自动选择，需要排障时可手动指定", codecCombo));
        var advancedExpander = new Expander
        {
            Header = "高级",
            IsExpanded = false,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Margin = new Thickness(0, 8, 0, 0),
            Content = advancedContent,
        };
        panel.Children.Add(advancedExpander);
        panel.Children.Add(feedback);
        panel.Children.Add(UiFactory.SettingsGroupTitle("音频"));
        panel.Children.Add(BuildAudioCard(shell.RustDesk));
        return panel;
    }

    private static FrameworkElement BuildAudioCard(KfrRdBridgeClient bridge)
    {
        var status = UiFactory.Caption("正在读取音频设备…");
        var devices = new ComboBox { MinWidth = 200, Visibility = Visibility.Collapsed };
        var card = UiFactory.SettingsCard("\uE767", "音频设备", null,
            new StackPanel { Spacing = 4, Children = { devices, status } });
        bool updating = false;
        string? selected = null;
        void ApplySelection() => devices.SelectedItem =
            (devices.ItemsSource as KfrRdAudioDevice[])?.FirstOrDefault(device => device.Id == selected);

        card.Loaded += async (_, _) =>
        {
            if (updating) return;
            updating = true;
            devices.IsEnabled = false;
            try
            {
                var result = await Task.Run(bridge.ListAudioDevices);
                selected = result.Selected;
                devices.ItemsSource = result.Devices;
                ApplySelection();
                devices.Visibility = result.Devices.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
                status.Text = result.Devices.Length > 0 ? "" : "未找到音频设备";
            }
            catch (KfrRdBridgeException)
            {
                devices.Visibility = Visibility.Collapsed;
                status.Text = "由当前连接组件提供";
            }
            finally
            {
                devices.IsEnabled = true;
                updating = false;
            }
        };
        devices.SelectionChanged += async (_, _) =>
        {
            if (updating || devices.SelectedItem is not KfrRdAudioDevice device || device.Id == selected) return;
            updating = true;
            devices.IsEnabled = false;
            status.Text = "";
            try
            {
                var result = await Task.Run(() => bridge.SetAudioDevice(device.Id));
                if (!result.Ok) throw new KfrRdBridgeException("音频设备未切换，请重试。");
                selected = result.Selected;
            }
            catch (KfrRdBridgeException error) { status.Text = error.Message; }
            finally
            {
                ApplySelection();
                devices.IsEnabled = true;
                updating = false;
            }
        };
        return card;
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

    private static void AddAutoLockSetting(StackPanel panel, KfrRdBridgeClient bridge)
    {
        var toggle = UiFactory.SettingsToggle(false);
        toggle.IsEnabled = false;
        var feedback = UiFactory.Caption("");
        var card = UiFactory.SettingsCard("\uE72E", "断开后自动锁定远端屏幕", null, toggle);
        panel.Children.Add(card);
        panel.Children.Add(feedback);
        bool? saved = null;
        bool busy = false;
        bool syncing = false;

        void Sync(bool enabled)
        {
            syncing = true;
            toggle.IsOn = enabled;
            syncing = false;
        }

        card.Loaded += async (_, _) =>
        {
            if (busy) return;
            busy = true;
            toggle.IsEnabled = false;
            feedback.Text = "";
            try
            {
                saved = (await bridge.GetAutoLockOnDisconnectAsync()).Enabled;
                Sync(saved.Value);
            }
            catch (KfrRdBridgeException error) { feedback.Text = error.Message; }
            finally
            {
                busy = false;
                toggle.IsEnabled = saved.HasValue;
            }
        };
        toggle.Toggled += async (_, _) =>
        {
            if (syncing || busy || saved is not bool previous || toggle.IsOn == previous) return;
            busy = true;
            toggle.IsEnabled = false;
            feedback.Text = "";
            try
            {
                var result = await bridge.SetAutoLockOnDisconnectAsync(toggle.IsOn);
                if (!result.Ok) throw new KfrRdBridgeException("自动锁屏设置保存失败，请重试。");
                saved = result.Enabled;
                Sync(result.Enabled);
            }
            catch (KfrRdBridgeException error)
            {
                Sync(previous);
                feedback.Text = error.Message;
            }
            finally
            {
                busy = false;
                toggle.IsEnabled = true;
            }
        };
    }

    private static FrameworkElement BuildNetworkTab(KfrRdBridgeClient bridge, Action? onServerConfigSaved)
    {
        var panel = new StackPanel { Spacing = 4 };
        panel.Children.Add(UiFactory.SettingsGroupTitle("服务器", isFirst: true));

        var serverUrl = new TextBox { Width = 260, PlaceholderText = "https://remote.example.test 或 kfr://..." };
        var idServer = new TextBox { Width = 260, PlaceholderText = "id.example.test:21116" };
        var relayServer = new TextBox { Width = 260, PlaceholderText = "relay.example.test:21117" };
        var apiServer = new TextBox { Width = 260, PlaceholderText = "https://api.example.test" };
        var key = new TextBox { Width = 260, PlaceholderText = "id_ed25519.pub 内容" };
        var status = UiFactory.Caption("");
        bool busy = false;

        Button syncButton = null!;
        Button pasteButton = null!;
        Button saveButton = null!;
        Button probeButton = null!;

        void ShowStatus(string message, bool success = false, bool isError = false)
        {
            status.Text = message;
            status.Foreground = isError
                ? UiFactory.DangerRed
                : (success ? UiFactory.SuccessText : UiFactory.MutedText);
        }

        void SetBusy(bool value)
        {
            busy = value;
            bool enabled = !value;
            serverUrl.IsEnabled = enabled;
            idServer.IsEnabled = enabled;
            relayServer.IsEnabled = enabled;
            apiServer.IsEnabled = enabled;
            key.IsEnabled = enabled;
            syncButton.IsEnabled = enabled;
            pasteButton.IsEnabled = enabled;
            saveButton.IsEnabled = enabled;
            probeButton.IsEnabled = enabled;
        }

        void Apply(RustDeskServerConfig config)
        {
            idServer.Text = config.IdServer;
            relayServer.Text = config.RelayServer;
            apiServer.Text = config.ApiServer;
            key.Text = config.Key;
        }

        async Task SyncBootstrapAsync()
        {
            if (busy) return;
            string url = serverUrl.Text.Trim();
            if (string.IsNullOrEmpty(url))
            {
                ShowStatus("请输入 https:// 服务器网址或单行 kfr:// 接入码。", isError: true);
                return;
            }
            SetBusy(true);
            ShowStatus("正在同步服务器配置…");
            try
            {
                var result = await bridge.BootstrapServerAsync(url);
                Apply(result.ToServerConfig());
                string versionSuffix = string.IsNullOrWhiteSpace(result.ServerVersion)
                    ? ""
                    : $"（v{result.ServerVersion}）";
                ShowStatus($"已同步并应用服务器配置{versionSuffix}。", success: true);
                onServerConfigSaved?.Invoke();
            }
            catch (Exception error) { ShowStatus(error.Message, isError: true); }
            finally { SetBusy(false); }
        }

        async Task UpdateManualAsync(bool save)
        {
            if (busy) return;
            SetBusy(true);
            try
            {
                var draft = new RustDeskServerConfig(
                    idServer.Text.Trim(), relayServer.Text.Trim(),
                    apiServer.Text.Trim(), key.Text.Trim());
                var result = await Task.Run(() => save ? bridge.SetServerConfig(draft) : bridge.GetServerConfig());
                Apply(result);
                ShowStatus(save ? "已保存服务器配置。" : "已读取服务器配置。", success: true);
                if (save) onServerConfigSaved?.Invoke();
            }
            catch (Exception error) { ShowStatus(error.Message, isError: true); }
            finally { SetBusy(false); }
        }

        syncButton = UiFactory.PrimaryButton("同步配置", async (_, _) => await SyncBootstrapAsync());
        var bootstrapControls = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        bootstrapControls.Children.Add(serverUrl);
        bootstrapControls.Children.Add(syncButton);
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE774", "服务器地址 / 接入码", "输入服务器网址或单行 kfr:// 接入码，一键获取 ID、中继、信令与公钥", bootstrapControls));

        pasteButton = UiFactory.SecondaryButton("一键粘贴", async (_, _) =>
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
            catch (Exception error) { ShowStatus(error.Message, isError: true); }
        });
        saveButton = UiFactory.PrimaryButton("保存", async (_, _) => await UpdateManualAsync(true));
        probeButton = UiFactory.SecondaryButton("连通性自检", async (_, _) =>
        {
            if (busy) return;
            string input = serverUrl.Text.Trim();
            var endpoints = (Server: input.StartsWith("kfr://", StringComparison.Ordinal) ? "" : input,
                Api: apiServer.Text.Trim(),
                Id: idServer.Text.Trim(), Relay: relayServer.Text.Trim());
            SetBusy(true);
            ShowStatus("正在检查服务器连通性…");
            try
            {
                var result = await Task.Run(() =>
                    NetworkConnectivityProbe.CheckAsync(endpoints.Server, endpoints.Api, endpoints.Id, endpoints.Relay));
                bool reachable = result.All(check => check.Reachable);
                ShowStatus(string.Join("\n", result.Select(check => check.Message)), success: reachable, isError: !reachable);
            }
            finally { SetBusy(false); }
        });
        UiFactory.SubmitOnEnter(serverUrl, SyncBootstrapAsync);
        foreach (var field in new[] { idServer, relayServer, apiServer, key })
            UiFactory.SubmitOnEnter(field, () => UpdateManualAsync(true));
        var actionButtons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        actionButtons.Children.Add(pasteButton);
        actionButtons.Children.Add(saveButton);

        var manualFields = new StackPanel { Spacing = 4 };
        manualFields.Children.Add(UiFactory.SettingsCard("\uE968", "ID 服务器", null, idServer));
        manualFields.Children.Add(UiFactory.SettingsCard("\uE8AB", "中继服务器", null, relayServer));
        manualFields.Children.Add(UiFactory.SettingsCard("\uE753", "API 服务器", null, apiServer));
        manualFields.Children.Add(UiFactory.SettingsCard("\uE192", "公钥 Key", null, key));
        manualFields.Children.Add(UiFactory.SettingsCard(
            "\uE77F", "从剪贴板导入配置", "粘贴四项服务器配置后自动填入，请核对后保存", actionButtons));

        var manualExpander = new Expander
        {
            Header = "高级手动配置（可选）",
            IsExpanded = false,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Margin = new Thickness(0, 8, 0, 0),
            Content = manualFields,
        };
        panel.Children.Add(manualExpander);
        panel.Children.Add(probeButton);
        panel.Children.Add(status);

        panel.Loaded += async (_, _) => await UpdateManualAsync(false);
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
            try { await shell.SetDiagnosticsPreferenceAsync(enabled, performance: false); }
            finally { verboseToggle.IsEnabled = true; }
        };
        panel.Children.Add(UiFactory.SettingsCard(
            "\uE8A5", "详细诊断日志", "自动隐藏密码、Token 与哈希；4 MB 滚动保存", verboseToggle));

        var perfToggle = UiFactory.SettingsToggle(diag.PerfRecordingEnabled);
        perfToggle.Toggled += async (_, _) =>
        {
            bool enabled = perfToggle.IsOn;
            perfToggle.IsEnabled = false;
            try { await shell.SetDiagnosticsPreferenceAsync(enabled, performance: true); }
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
