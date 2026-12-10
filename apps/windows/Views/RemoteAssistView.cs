// KenFutRemote Windows Native Shell (AGPL-3.0-only)
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class RemoteAssistView
{
    internal static UIElement BuildRustDesk(KfrRdBridgeClient bridge, Action<string, string, DevicePlatform, bool> connect)
    {
        var localCard = new StackPanel { Spacing = 12 };
        var localHeader = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        localHeader.Children.Add(KfrIcons.PlatformBadge(DevicePlatform.Windows, 24));
        var localTitle = UiFactory.Title("本机连接信息");
        localTitle.VerticalAlignment = VerticalAlignment.Center;
        localHeader.Children.Add(localTitle);
        localCard.Children.Add(localHeader);

        var identity = UiFactory.Title("—", 22);
        var password = UiFactory.Title("—", 15);
        identity.FontFamily = password.FontFamily = UiFactory.MonoFont;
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
                    password.Text = refreshed;
                }
                else
                {
                    var local = await Task.Run(bridge.GetLocalIdentity);
                    identity.Text = local.DeviceId;
                    password.Text = local.OneTimePassword;
                }
                status.Text = "";
            }
            catch (Exception error) { status.Text = error.Message; }
            finally { loading = false; }
        }
        localCard.Children.Add(UiFactory.Caption("本机 ID"));
        localCard.Children.Add(identity);
        localCard.Children.Add(UiFactory.Caption("一次性密码"));
        var passwordRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        password.VerticalAlignment = VerticalAlignment.Center;
        passwordRow.Children.Add(password);
        passwordRow.Children.Add(UiFactory.SecondaryButton("刷新一次性密码", async (_, _) => await LoadIdentity(true)));
        localCard.Children.Add(passwordRow);
        localCard.Children.Add(status);

        var body = new StackPanel { Spacing = 12 };
        body.Children.Add(UiFactory.Title("连接对方设备"));
        var peer = new TextBox { Header = "对方设备 ID" };
        var secret = new PasswordBox { Header = "对方设备密码" };
        var platform = new ComboBox { Header = "对方系统" };
        foreach (var option in Enum.GetValues<DevicePlatform>())
        {
            var label = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            label.Children.Add(KfrIcons.PlatformBadge(option, 24));
            var name = UiFactory.Caption(option.DisplayName(), UiFactory.SubtleText, wrap: false);
            name.VerticalAlignment = VerticalAlignment.Center;
            label.Children.Add(name);
            var item = new ComboBoxItem { Content = label, Tag = option };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(item, option.DisplayName());
            platform.Items.Add(item);
        }
        platform.SelectedIndex = 0;
        var viewOnly = new CheckBox { Content = "仅查看" };
        var submit = UiFactory.PrimaryButton("连接", (_, _) =>
        {
            if (platform.SelectedItem is not ComboBoxItem { Tag: DevicePlatform targetPlatform }) return;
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
        localCard.Loaded += async (_, _) => await LoadIdentity(false);
        return new StackPanel
        {
            Spacing = 16, MaxWidth = 600,
            Children = { UiFactory.Card(localCard), UiFactory.Card(body) },
        };
    }

}
