// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 远程协助视图：本设备凭据卡（三位分组 ID、默认隐藏密码）+ 连接伙伴设备卡。

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class RemoteAssistView
{
    internal static UIElement BuildRustDesk(KfrRdBridgeClient bridge, Action<string, string, DevicePlatform?, bool> connect,
        out Action<KfrRdLocalIdentity> updateIdentity)
    {
        string rawId = "";
        string rawPassword = "";
        bool passwordVisible = false;
        bool allowAssist = false;
        bool assistLoaded = false;
        bool updatingAssist = false;
        bool loading = false;

        // ===== 上半卡：本设备 =====
        var localCardRoot = new StackPanel { Spacing = 0 };

        var localHeader = new Grid { Padding = new Thickness(18, 12, 18, 12) };
        localHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        localHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var localTitle = UiFactory.Title("本设备", 15);
        localTitle.VerticalAlignment = VerticalAlignment.Center;
        localHeader.Children.Add(localTitle);

        var assistToggle = UiFactory.SettingsToggle(false);
        assistToggle.IsEnabled = false;
        var headerRight = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10, VerticalAlignment = VerticalAlignment.Center };
        var allowLabel = UiFactory.Caption("允许他人远程协助", UiFactory.SubtleText, wrap: false);
        allowLabel.VerticalAlignment = VerticalAlignment.Center;
        headerRight.Children.Add(allowLabel);
        headerRight.Children.Add(assistToggle);
        Grid.SetColumn(headerRight, 1);
        localHeader.Children.Add(headerRight);

        localCardRoot.Children.Add(localHeader);
        localCardRoot.Children.Add(new Border { Height = 1, Background = UiFactory.CardBorder });

        var identityText = new TextBlock
        {
            Text = "—",
            FontSize = 28,
            FontWeight = FontWeights.Bold,
            FontFamily = UiFactory.MonoFont,
            Foreground = UiFactory.SubtleText,
            IsTextSelectionEnabled = true,
            VerticalAlignment = VerticalAlignment.Center,
        };
        UiFactory.Tabular(identityText);

        var passwordText = new TextBlock
        {
            Text = "••••••••",
            FontSize = 22,
            FontWeight = FontWeights.SemiBold,
            FontFamily = UiFactory.MonoFont,
            Foreground = UiFactory.SubtleText,
            VerticalAlignment = VerticalAlignment.Center,
        };
        UiFactory.Tabular(passwordText);

        var eyeIcon = UiFactory.Icon("\uE7B3", 16, UiFactory.MutedText);
        var eyeButton = new Button
        {
            Content = eyeIcon,
            Background = UiFactory.Transparent,
            BorderThickness = new Thickness(0),
            Padding = new Thickness(6),
            CornerRadius = UiFactory.ControlRadius,
            VerticalAlignment = VerticalAlignment.Center,
        };
        ToolTipService.SetToolTip(eyeButton, "显示或隐藏密码");
        UiFactory.SetButtonHover(eyeButton, UiFactory.HoverBg, UiFactory.SubtleText);

        var refreshButton = new Button
        {
            Content = UiFactory.Icon("\uE72C", 15, UiFactory.MutedText),
            Background = UiFactory.Transparent,
            BorderThickness = new Thickness(0),
            Padding = new Thickness(6),
            CornerRadius = UiFactory.ControlRadius,
            VerticalAlignment = VerticalAlignment.Center,
        };
        ToolTipService.SetToolTip(refreshButton, "刷新一次性密码");
        UiFactory.SetButtonHover(refreshButton, UiFactory.HoverBg, UiFactory.SubtleText);

        var shareContent = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
        shareContent.Children.Add(UiFactory.Icon("\uE8C8", 14, UiFactory.SubtleText));
        shareContent.Children.Add(new TextBlock { Text = "复制并分享", FontSize = 13, VerticalAlignment = VerticalAlignment.Center });
        var shareButton = new Button
        {
            Content = shareContent,
            Background = UiFactory.SubtleBg,
            Foreground = UiFactory.SubtleText,
            BorderBrush = UiFactory.StrongBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = UiFactory.ControlRadius,
            Padding = new Thickness(12, 7, 12, 7),
            VerticalAlignment = VerticalAlignment.Center,
        };

        var status = UiFactory.Caption("");
        status.Visibility = Visibility.Collapsed;

        void UpdatePasswordDisplay()
        {
            bool showPlain = allowAssist && passwordVisible && rawPassword.Length > 0;
            passwordText.Text = showPlain ? rawPassword : "••••••••";
            passwordText.IsTextSelectionEnabled = showPlain;
            eyeIcon.Glyph = showPlain ? "\uED1A" : "\uE7B3";
        }

        void ApplyIdentity(KfrRdLocalIdentity identity)
        {
            rawId = identity.DeviceId;
            rawPassword = identity.OneTimePassword;
            identityText.Text = identity.DisplayDeviceId;
            UpdatePasswordDisplay();
        }
        updateIdentity = ApplyIdentity;

        async Task LoadIdentityAsync(bool rotate)
        {
            if (loading) return;
            loading = true;
            refreshButton.IsEnabled = false;
            try
            {
                if (rotate)
                {
                    rawPassword = await Task.Run(bridge.RefreshOneTimePassword);
                }
                else
                {
                    ApplyIdentity(await Task.Run(bridge.GetLocalIdentity));
                }
                UpdatePasswordDisplay();
                status.Text = "";
                status.Visibility = Visibility.Collapsed;
            }
            catch (Exception error)
            {
                status.Text = error.Message;
                status.Foreground = UiFactory.DangerRed;
                status.Visibility = Visibility.Visible;
            }
            finally
            {
                loading = false;
                refreshButton.IsEnabled = allowAssist;
            }
        }

        eyeButton.Click += (_, _) =>
        {
            if (!allowAssist) return;
            passwordVisible = !passwordVisible;
            UpdatePasswordDisplay();
        };
        refreshButton.Click += async (_, _) => await LoadIdentityAsync(true);
        shareButton.Click += (_, _) =>
        {
            if (!allowAssist || string.IsNullOrWhiteSpace(rawId)) return;
            string formatted = identityText.Text;
            string payload = string.IsNullOrWhiteSpace(rawPassword)
                ? $"设备 ID：{formatted}"
                : $"设备 ID：{formatted}\n一次性密码：{rawPassword}";
            UiFactory.CopyToClipboard(payload);
            status.Text = "已复制设备 ID 与密码到剪贴板。";
            status.Foreground = UiFactory.SuccessText;
            status.Visibility = Visibility.Visible;
        };

        var credGrid = new Grid { ColumnSpacing = 32, RowSpacing = 6 };
        credGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        credGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        credGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        credGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        credGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        credGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        var idLabel = UiFactory.Caption("设备 ID");
        credGrid.Children.Add(idLabel);

        var pwLabel = UiFactory.Caption("密码 · 一次性密码");
        Grid.SetColumn(pwLabel, 1);
        credGrid.Children.Add(pwLabel);

        Grid.SetRow(identityText, 1);
        credGrid.Children.Add(identityText);

        var pwRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center };
        pwRow.Children.Add(passwordText);
        pwRow.Children.Add(eyeButton);
        pwRow.Children.Add(refreshButton);
        Grid.SetRow(pwRow, 1);
        Grid.SetColumn(pwRow, 1);
        credGrid.Children.Add(pwRow);

        Grid.SetRow(shareButton, 1);
        Grid.SetColumn(shareButton, 2);
        credGrid.Children.Add(shareButton);

        var pwHint = UiFactory.Caption("每次远控结束后刷新");
        Grid.SetRow(pwHint, 2);
        Grid.SetColumn(pwHint, 1);
        credGrid.Children.Add(pwHint);

        var localBody = new StackPanel { Spacing = 10, Padding = new Thickness(18, 16, 18, 16) };
        localBody.Children.Add(credGrid);
        localBody.Children.Add(status);
        localCardRoot.Children.Add(localBody);

        var assistStatus = UiFactory.Caption("", UiFactory.DangerRed);
        localCardRoot.Children.Add(assistStatus);

        void ApplyAssistState()
        {
            assistToggle.IsOn = allowAssist;
            if (!allowAssist) passwordVisible = false;
            eyeButton.IsEnabled = shareButton.IsEnabled = allowAssist;
            refreshButton.IsEnabled = allowAssist && !loading;
            UpdatePasswordDisplay();
        }

        async Task UpdateAssistAsync(bool? enabled)
        {
            if (updatingAssist) return;
            updatingAssist = true;
            assistToggle.IsEnabled = false;
            assistStatus.Text = "";
            try
            {
                if (enabled is { } desired)
                {
                    var result = await Task.Run(() => bridge.SetRemoteAssistEnabled(desired));
                    if (!result.Ok) throw new KfrRdBridgeException("远程协助设置未保存，请重试。");
                    allowAssist = result.Enabled;
                }
                else
                {
                    allowAssist = (await Task.Run(bridge.GetRemoteAssistEnabled)).Enabled;
                    assistLoaded = true;
                }
            }
            catch (KfrRdBridgeException error) { assistStatus.Text = error.Message; }
            finally
            {
                ApplyAssistState();
                assistToggle.IsEnabled = assistLoaded;
                updatingAssist = false;
            }
        }

        assistToggle.Toggled += async (_, _) =>
        {
            if (assistLoaded && assistToggle.IsOn != allowAssist)
                await UpdateAssistAsync(assistToggle.IsOn);
        };
        ApplyAssistState();

        // ===== 下半卡：连接伙伴设备 =====
        var partnerCardRoot = new StackPanel { Spacing = 0 };
        var partnerHeader = new Border { Padding = new Thickness(18, 12, 18, 12), Child = UiFactory.Title("连接伙伴设备", 15) };
        partnerCardRoot.Children.Add(partnerHeader);
        partnerCardRoot.Children.Add(new Border { Height = 1, Background = UiFactory.CardBorder });

        var peerBox = new TextBox { Header = "伙伴的设备 ID 或 IP 地址", PlaceholderText = "例如 482 117 905" };
        var secretBox = new PasswordBox { Header = "密码", PlaceholderText = "一次性或固定密码" };
        DevicePlatform?[] platformValues = [null, DevicePlatform.Windows, DevicePlatform.Macos, DevicePlatform.Linux];
        var platformCombo = new ComboBox
        {
            Header = "目标系统",
            ItemsSource = new[] { "自动", "Windows", "macOS", "Linux" },
            SelectedIndex = 0,
            Width = 128,
            VerticalAlignment = VerticalAlignment.Bottom,
        };

        void DispatchConnect(bool viewOnly)
        {
            string targetId = peerBox.Text.Trim().Replace(" ", "");
            if (targetId.Length == 0) return;
            DevicePlatform? selectedPlatform = platformCombo.SelectedIndex >= 0 && platformCombo.SelectedIndex < platformValues.Length
                ? platformValues[platformCombo.SelectedIndex]
                : null;
            connect(targetId, secretBox.Password, selectedPlatform, viewOnly);
            secretBox.Password = "";
        }

        var connectButton = UiFactory.PrimaryButton("连接", (_, _) => DispatchConnect(viewOnly: false));
        connectButton.VerticalAlignment = VerticalAlignment.Bottom;
        connectButton.IsEnabled = false;

        var viewOnlyContent = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
        viewOnlyContent.Children.Add(UiFactory.Icon("\uE7B3", 14, UiFactory.SubtleText));
        viewOnlyContent.Children.Add(new TextBlock { Text = "仅观看", FontSize = 13, VerticalAlignment = VerticalAlignment.Center });
        var viewOnlyButton = new Button
        {
            Content = viewOnlyContent,
            Background = UiFactory.SubtleBg,
            Foreground = UiFactory.SubtleText,
            BorderBrush = UiFactory.StrongBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = UiFactory.ControlRadius,
            Padding = new Thickness(12, 7, 12, 7),
            VerticalAlignment = VerticalAlignment.Bottom,
            IsEnabled = false,
        };
        viewOnlyButton.Click += (_, _) => DispatchConnect(viewOnly: true);
        Task ConnectAsync()
        {
            DispatchConnect(viewOnly: false);
            return Task.CompletedTask;
        }
        UiFactory.SubmitOnEnter(peerBox, ConnectAsync);
        UiFactory.SubmitOnEnter(secretBox, ConnectAsync);

        peerBox.TextChanged += (_, _) =>
        {
            bool hasTarget = !string.IsNullOrWhiteSpace(peerBox.Text);
            connectButton.IsEnabled = viewOnlyButton.IsEnabled = hasTarget;
        };

        var inputGrid = new Grid { ColumnSpacing = 10 };
        inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        inputGrid.Children.Add(peerBox);
        Grid.SetColumn(secretBox, 1);
        inputGrid.Children.Add(secretBox);
        Grid.SetColumn(platformCombo, 2);
        inputGrid.Children.Add(platformCombo);

        var actionRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 10,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actionRow.Children.Add(connectButton);
        actionRow.Children.Add(viewOnlyButton);

        var partnerBody = new StackPanel { Spacing = 12, Padding = new Thickness(18, 16, 18, 16) };
        partnerBody.Children.Add(inputGrid);
        partnerBody.Children.Add(actionRow);
        partnerCardRoot.Children.Add(partnerBody);

        localCardRoot.Loaded += async (_, _) =>
            await Task.WhenAll(UpdateAssistAsync(null), LoadIdentityAsync(false));

        return new StackPanel
        {
            Spacing = 14,
            MaxWidth = 840,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Children =
            {
                UiFactory.Card(localCardRoot, new Thickness(0)),
                UiFactory.Card(partnerCardRoot, new Thickness(0)),
            },
        };
    }
}
