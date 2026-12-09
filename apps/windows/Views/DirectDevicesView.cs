// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Direct Devices page (LAN / Tailscale / WireGuard / EasyTier / Public IPv4 & IPv6):
// Pair ONCE with 6-digit code -> host records our Ed25519 key -> zero-code unattended reconnect forever.
// Also lists paired remote clients authorized to connect to THIS PC unattended, with 1-click Revoke.

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.System;

namespace KenFutRemote.WinUI.Views;

internal static class DirectDevicesView
{
    public static UIElement Build(
        KfrAppStateDto state,
        UIElement? topBanner,
        Func<string, string, string, Task<(bool Ok, string Message, SavedDirectHostDto? Host)>> onPairAndSave,
        Action<SavedDirectHostDto> onConnectHost,
        Action<string> onRemoveHost,
        Action<string> onRevokeClient)
    {
        var root = new StackPanel { Spacing = 16 };
        if (topBanner is not null) root.Children.Add(topBanner);

        // Card 1: Pair & Save Direct Device (Permanent Unattended Ed25519 Pairing)
        var addBody = new StackPanel { Spacing = 12 };
        addBody.Children.Add(UiFactory.Title(AppStrings.T("direct.card_title"), 15));
        addBody.Children.Add(UiFactory.Caption(AppStrings.IsEnglish
            ? "Supports LAN IP, Tailscale / WireGuard / EasyTier mesh IP, or public IPv4 / IPv6. Pair once with a 6-digit code to enable permanent zero-code unattended access."
            : "支持局域网 IP、Tailscale / WireGuard / EasyTier 组网 IP 或公网 IPv4 / IPv6。首次输入 6 位码完成配对后，以后点击「进入远控」直接免码秒连。"));

        var aliasBox = new TextBox { PlaceholderText = AppStrings.T("direct.alias_placeholder") };
        var addrBox = new TextBox { PlaceholderText = AppStrings.T("direct.addr_placeholder") };
        var codeBox = new TextBox { PlaceholderText = AppStrings.T("assist.code_placeholder"), Width = 140 };
        var statusText = UiFactory.Caption("", UiFactory.MutedText);
        statusText.Visibility = Visibility.Collapsed;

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
            }
            finally
            {
                applyingSmartPaste = false;
            }
        }
        addrBox.TextChanged += (_, _) => TryApplySmartPaste(addrBox.Text);
        codeBox.TextChanged += (_, _) => TryApplySmartPaste(codeBox.Text);

        var pairBtn = UiFactory.PrimaryButton(AppStrings.T("direct.add_btn"), null!);
        async Task SubmitPairAsync()
        {
            if (!pairBtn.IsEnabled) return;
            string addr = addrBox.Text.Trim();
            string code = codeBox.Text.Trim();
            if (string.IsNullOrEmpty(addr))
            {
                statusText.Text = AppStrings.IsEnglish ? "Please enter a host IP address." : "请输入对方主机 IP 地址。";
                statusText.Foreground = UiFactory.Brush(0xFB, 0xBF, 0x24);
                statusText.Visibility = Visibility.Visible;
                return;
            }
            if (code.Length != 6 || !code.All(char.IsAsciiDigit))
            {
                statusText.Text = AppStrings.IsEnglish ? "Enter the 6-digit verification code shown on the host." : "请输入对方屏幕上显示的 6 位验证码。";
                statusText.Foreground = UiFactory.Brush(0xFB, 0xBF, 0x24);
                statusText.Visibility = Visibility.Visible;
                return;
            }
            pairBtn.IsEnabled = false;
            statusText.Text = AppStrings.T("assist.connecting");
            statusText.Foreground = UiFactory.MutedText;
            statusText.Visibility = Visibility.Visible;

            var (ok, msg, _) = await onPairAndSave(addr, code, aliasBox.Text.Trim());
            pairBtn.IsEnabled = true;
            statusText.Text = msg;
            statusText.Foreground = ok ? UiFactory.SuccessGreen : UiFactory.Brush(0xF8, 0x71, 0x71);
        }
        pairBtn.Click += async (_, _) => await SubmitPairAsync();
        addrBox.KeyDown += async (_, e) => { if (e.Key == VirtualKey.Enter) await SubmitPairAsync(); };
        codeBox.KeyDown += async (_, e) => { if (e.Key == VirtualKey.Enter) await SubmitPairAsync(); };

        var inputRow = new Grid { ColumnSpacing = 10 };
        inputRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        inputRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        inputRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        inputRow.Children.Add(addrBox);
        Grid.SetColumn(codeBox, 1);
        inputRow.Children.Add(codeBox);
        Grid.SetColumn(pairBtn, 2);
        inputRow.Children.Add(pairBtn);

        addBody.Children.Add(aliasBox);
        addBody.Children.Add(inputRow);
        addBody.Children.Add(statusText);
        root.Children.Add(UiFactory.Card(addBody));

        // Card 2: Saved Direct Devices
        var savedBody = new StackPanel { Spacing = 10 };
        savedBody.Children.Add(UiFactory.Title(AppStrings.T("direct.saved_list"), 14.5));
        if (state.SavedHosts.Count == 0)
        {
            savedBody.Children.Add(UiFactory.Caption(AppStrings.T("direct.none_saved")));
        }
        else
        {
            foreach (var host in state.SavedHosts)
            {
                var row = new Grid();
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                var left = new StackPanel { Spacing = 3 };
                var titleRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                titleRow.Children.Add(UiFactory.Title(host.DisplayName, 14));
                if (host.Paired)
                {
                    titleRow.Children.Add(UiFactory.Status(
                        AppStrings.IsEnglish ? "Paired" : "已配对 · 免码", "\uE72E", active: true));
                }
                left.Children.Add(titleRow);
                left.Children.Add(UiFactory.Caption($"{host.Platform} · {host.Endpoint}"));
                row.Children.Add(left);

                var btns = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center };
                btns.Children.Add(UiFactory.PrimaryButton(AppStrings.T("action.enter_control"), (_, _) => onConnectHost(host)));
                btns.Children.Add(UiFactory.SecondaryButton(AppStrings.IsEnglish ? "Remove" : "移除", (_, _) => onRemoveHost(host.Endpoint)));
                Grid.SetColumn(btns, 1);
                row.Children.Add(btns);

                var card = UiFactory.Card(row, new Thickness(12, 5, 12, 5), UiFactory.HoverBg);
                card.Height = 56;
                card.CornerRadius = UiFactory.InnerRadius;
                savedBody.Children.Add(card);
            }
        }
        root.Children.Add(UiFactory.Card(savedBody));

        // Card 3: Paired Unattended Clients Authorized to Access THIS PC
        var pairedBody = new StackPanel { Spacing = 10 };
        pairedBody.Children.Add(UiFactory.Title(
            AppStrings.IsEnglish ? "Paired Controllers Authorized for This PC" : "已授权免码控制本机的设备", 14.5));
        if (state.PairedClients.Count == 0)
        {
            pairedBody.Children.Add(UiFactory.Caption(AppStrings.IsEnglish
                ? "No remote controllers paired yet. When your Mac or another PC pairs with this computer, it will appear here and you can revoke access anytime."
                : "暂无已配对的控制端。当您的 Mac 或其他自有设备完成一次配对后，将显示于此并可随时一键撤销。"));
        }
        else
        {
            foreach (var client in state.PairedClients)
            {
                var row = new Grid();
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                var left = new StackPanel { Spacing = 2 };
                left.Children.Add(UiFactory.Title(client.DisplayName, 13.5));
                string keyShort = client.Ed25519PubHex.Length >= 16 ? client.Ed25519PubHex[..16] + "…" : client.Ed25519PubHex;
                left.Children.Add(UiFactory.Caption($"{client.Platform} · ID {client.ClientDeviceId} · Key {keyShort}"));
                row.Children.Add(left);

                var revokeBtn = UiFactory.SecondaryButton(
                    AppStrings.IsEnglish ? "Revoke" : "撤销授权",
                    (_, _) => onRevokeClient(client.Ed25519PubHex));
                Grid.SetColumn(revokeBtn, 1);
                row.Children.Add(revokeBtn);

                var card = UiFactory.Card(row, new Thickness(12, 5, 12, 5), UiFactory.HoverBg);
                card.Height = 56;
                card.CornerRadius = UiFactory.InnerRadius;
                pairedBody.Children.Add(card);
            }
        }
        root.Children.Add(UiFactory.Card(pairedBody));

        return root;
    }
}
