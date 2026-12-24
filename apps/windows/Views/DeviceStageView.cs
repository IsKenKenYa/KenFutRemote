// KenFutRemote Windows Native Shell (AGPL-3.0-only)
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class DeviceStageView
{
    public static UIElement BuildTitle(DeviceItem device, double size)
    {
        var (title, id) = DeviceLabels(device);
        return BuildTitle(title, id, device.IsFavorite, size);
    }

    public static UIElement BuildDetail(
        DeviceItem device, ActiveStreamSession? activeSession, bool isSelfHost,
        Action<DeviceItem, KfrRdSessionMode> onConnect, Action onFocusWindow, Action onDisconnect,
        Action<DeviceItem> onRemoveHost, Action<DeviceItem> onToggleFavorite, Action<DeviceItem> onEditAddressBook,
        string? wakeOnLanMac = null, Action<DeviceItem>? onWakeOnLan = null)
    {
        var heroGrid = new Grid { Height = 240 };
        heroGrid.Children.Add(new Border
        {
            CornerRadius = new CornerRadius(12, 12, 0, 0),
            Background = UiFactory.DeviceHero(device.IsOnline),
        });
        var platform = KfrIcons.PlatformBadge(device.Platform, 68);
        platform.HorizontalAlignment = HorizontalAlignment.Center;
        platform.VerticalAlignment = VerticalAlignment.Center;
        platform.Margin = new Thickness(0, 0, 0, 42);
        heroGrid.Children.Add(platform);

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 8,
            VerticalAlignment = VerticalAlignment.Bottom, HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 0, 0, 20),
        };
        if (activeSession is not null)
        {
            actions.Children.Add(UiFactory.PrimaryButton("显示会话窗口", (_, _) => onFocusWindow()));
            actions.Children.Add(UiFactory.SecondaryButton("断开连接", (_, _) => onDisconnect(), UiFactory.DangerRed));
        }
        else
        {
            actions.Children.Add(UiFactory.PrimaryButton(
                isSelfHost ? "本机画面自测" : "进入桌面",
                (_, _) => onConnect(device, KfrRdSessionMode.Control)));
            if (!isSelfHost && !device.IsOnline && onWakeOnLan is not null)
            {
                actions.Children.Add(UiFactory.SecondaryButton(
                    "远程唤醒 (WOL)",
                    (_, _) => onWakeOnLan(device)));
            }
        }
        heroGrid.Children.Add(actions);

        var bar = new Grid { Height = 44 };
        Button Tool(string glyph, string label, Action? action = null)
        {
            bool iconOnly = label.Length == 0;
            int column = bar.ColumnDefinitions.Count;
            bar.ColumnDefinitions.Add(new ColumnDefinition
            {
                Width = iconOnly ? new GridLength(52) : new GridLength(1, GridUnitType.Star),
            });
            var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
            content.Children.Add(UiFactory.Icon(glyph));
            if (!iconOnly) content.Children.Add(UiFactory.Caption(label, UiFactory.SubtleText, wrap: false));
            var button = new Button
            {
                Content = content, Background = UiFactory.Transparent,
                BorderBrush = UiFactory.CardBorder, BorderThickness = new Thickness(0, 0, iconOnly ? 0 : 1, 0),
                HorizontalAlignment = HorizontalAlignment.Stretch, VerticalAlignment = VerticalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Center, Padding = new Thickness(4, 0, 4, 0),
                CornerRadius = UiFactory.ControlRadius,
            };
            UiFactory.SetButtonHover(button, UiFactory.HoverBg, UiFactory.SubtleText);
            if (action is not null) button.Click += (_, _) => action();
            Grid.SetColumn(button, column);
            bar.Children.Add(button);
            return button;
        }

        if (!isSelfHost)
        {
            Tool("\uE8B7", "文件传输", () => onConnect(device, KfrRdSessionMode.FileTransfer));
            Tool("\uE7B3", "观看模式", () => onConnect(device, KfrRdSessionMode.ViewOnly));
            Tool("\uE756", "终端", () => onConnect(device, KfrRdSessionMode.Terminal));
            var menu = new MenuFlyout();
            AddDeviceAction(menu, device.IsFavorite ? "取消收藏" : "收藏", () => onToggleFavorite(device));
            AddDeviceAction(menu, "编辑别名与 MAC", () => onEditAddressBook(device));
            if (!device.IsOnline && onWakeOnLan is not null)
                AddDeviceAction(menu, "远程唤醒 (WOL)", () => onWakeOnLan(device));
            AddDeviceAction(menu, "移除设备", () => onRemoveHost(device));
            var more = Tool("\uE712", "");
            more.Flyout = menu;
            AutomationProperties.SetName(more, "设备操作");
        }

        var (title, id) = DeviceLabels(device);
        var metadata = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 12, Margin = new Thickness(16, 12, 16, 12),
            Children = { UiFactory.Status(device.IsOnline), UiFactory.Caption(device.PlatformDisplayName) },
        };
        if (!string.IsNullOrWhiteSpace(device.ResolutionHint))
            metadata.Children.Add(UiFactory.Caption(device.ResolutionHint, wrap: false));
        if (id is not null && id != title)
            metadata.Children.Add(IdCaption(id));
        if (!isSelfHost && !string.IsNullOrWhiteSpace(wakeOnLanMac))
            metadata.Children.Add(IdCaption($"MAC {wakeOnLanMac}"));
        var heroCard = new StackPanel
        {
            Children = { heroGrid, metadata },
        };
        if (!isSelfHost)
        {
            heroCard.Children.Add(new Border { Height = 1, Background = UiFactory.CardBorder });
            heroCard.Children.Add(bar);
        }
        var surface = UiFactory.Card(heroCard, new Thickness(0));
        surface.MaxWidth = 600;
        surface.SizeChanged += (_, e) => heroGrid.Height = Math.Max(168, e.NewSize.Width / 2.5);
        return surface;
    }

    public static UIElement BuildAllDevices(
        IEnumerable<DeviceItem> devices, Action<string> onSelect, Action<DeviceItem, KfrRdSessionMode> onConnect,
        string query, Action<string> onSearch, out Action<IEnumerable<DeviceItem>> update,
        Func<string, bool>? isSessionOpen = null, Action<DeviceItem>? onEditAddressBook = null,
        Action<DeviceItem>? onWakeOnLan = null)
    {
        const double cardWidth = 220;
        const double gap = 16;
        var search = new TextBox
        {
            PlaceholderText = "搜索设备名称或 ID", MaxWidth = 280,
            HorizontalAlignment = HorizontalAlignment.Left, Text = query,
        };
        AutomationProperties.SetName(search, search.PlaceholderText);
        var empty = UiFactory.Caption("没有符合条件的设备");
        var grid = new Grid { ColumnSpacing = gap, RowSpacing = gap };
        var root = new StackPanel { Spacing = gap, MaxWidth = 1120, Children = { search, grid, empty } };
        (DeviceItem Device, bool IsOpen, Border Card)[] cards = [];
        Border BuildCard(DeviceItem device, bool isOpen)
        {
            bool local = device.Id == AppShellController.LocalSelfId;
            var (title, id) = DeviceLabels(device);
            var statusBadge = new Border
            {
                HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(8), Padding = new Thickness(8, 3, 8, 3),
                CornerRadius = UiFactory.RowRadius, Background = UiFactory.CardBg,
                Child = UiFactory.Status(device.IsOnline),
            };
            var platform = KfrIcons.PlatformBadge(device.Platform, 44);
            platform.HorizontalAlignment = HorizontalAlignment.Center;
            platform.VerticalAlignment = VerticalAlignment.Center;
            var hero = new Border
            {
                Height = 92, Background = UiFactory.DeviceHero(device.IsOnline),
                CornerRadius = new CornerRadius(12, 12, 0, 0),
                Child = new Grid { Children = { platform, statusBadge } },
            };
            var metadata = new StackPanel
            {
                Spacing = 8, Padding = new Thickness(12),
                Children =
                {
                    BuildTitle(title, id, device.IsFavorite, 13),
                    id is not null && id != title ? IdCaption(id) : UiFactory.Caption(device.PlatformDisplayName),
                },
            };
            if (local && !string.IsNullOrWhiteSpace(device.ResolutionHint))
                metadata.Children.Add(UiFactory.Caption(device.ResolutionHint));

            var buttons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            string primaryLabel = local
                ? (isOpen ? "显示自测窗口" : "本机画面自测")
                : (isOpen ? "显示会话窗口" : "进入桌面");
            buttons.Children.Add(UiFactory.PrimaryButton(primaryLabel,
                (_, _) => onConnect(device, KfrRdSessionMode.Control)));
            if (local) buttons.Children.Add(UiFactory.SecondaryButton("详情", (_, _) => onSelect(device.Id)));
            else
            {
                var more = UiFactory.SecondaryButton("更多");
                var menu = new MenuFlyout();
                AddDeviceAction(menu, "详情", () => onSelect(device.Id));
                AddDeviceAction(menu, "观看模式", () => onConnect(device, KfrRdSessionMode.ViewOnly));
                AddDeviceAction(menu, "文件传输", () => onConnect(device, KfrRdSessionMode.FileTransfer));
                AddDeviceAction(menu, "终端", () => onConnect(device, KfrRdSessionMode.Terminal));
                if (onEditAddressBook is not null)
                    AddDeviceAction(menu, "编辑别名与 MAC", () => onEditAddressBook(device));
                if (!device.IsOnline && onWakeOnLan is not null)
                    AddDeviceAction(menu, "远程唤醒 (WOL)", () => onWakeOnLan(device));
                more.Flyout = menu;
                buttons.Children.Add(more);
            }
            metadata.Children.Add(buttons);
            return UiFactory.Card(new StackPanel { Children = { hero, metadata } }, new Thickness(0));
        }

        int ColumnsFor(double width) => Math.Max(1, (int)((width + gap) / (cardWidth + gap)));
        int columns = 0;
        void LayoutCards()
        {
            columns = ColumnsFor(root.ActualWidth);
            while (grid.ColumnDefinitions.Count > columns)
                grid.ColumnDefinitions.RemoveAt(grid.ColumnDefinitions.Count - 1);
            while (grid.ColumnDefinitions.Count < columns)
                grid.ColumnDefinitions.Add(new ColumnDefinition { MaxWidth = 280 });

            string filter = search.Text.Trim();
            string idFilter = filter.Replace(" ", "");
            var visible = new HashSet<Border>();
            int index = 0;
            foreach (var (device, _, card) in cards)
            {
                string? rawId = device.Id == AppShellController.LocalSelfId ? null : device.Id;
                if (!device.DisplayName.Contains(filter, StringComparison.CurrentCultureIgnoreCase) &&
                    !MatchesId(rawId, idFilter) && !MatchesId(device.FormattedId, idFilter))
                    continue;
                int column = index % columns;
                if (index / columns >= grid.RowDefinitions.Count)
                    grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
                Grid.SetRow(card, index / columns);
                Grid.SetColumn(card, column);
                visible.Add(card);
                if (card.Parent != grid) grid.Children.Add(card);
                index++;
            }
            for (int child = grid.Children.Count - 1; child >= 0; child--)
                if (grid.Children[child] is Border card && !visible.Contains(card)) grid.Children.RemoveAt(child);
            int rows = (index + columns - 1) / columns;
            while (grid.RowDefinitions.Count > rows)
                grid.RowDefinitions.RemoveAt(grid.RowDefinitions.Count - 1);
            empty.Visibility = index == 0 ? Visibility.Visible : Visibility.Collapsed;
            grid.Visibility = index == 0 ? Visibility.Collapsed : Visibility.Visible;
        }
        root.SizeChanged += (_, e) =>
        {
            if (columns != ColumnsFor(e.NewSize.Width)) LayoutCards();
        };
        search.TextChanged += (_, _) =>
        {
            onSearch(search.Text);
            LayoutCards();
        };
        void UpdateDevices(IEnumerable<DeviceItem> next)
        {
            var previous = cards.ToDictionary(entry => entry.Device.Id);
            var updated = next.Select(device =>
            {
                bool open = isSessionOpen?.Invoke(device.Id) == true;
                if (previous.TryGetValue(device.Id, out var entry) &&
                    entry.IsOpen == open &&
                    entry.Device.DisplayName == device.DisplayName && entry.Device.Platform == device.Platform &&
                    entry.Device.FormattedId == device.FormattedId && entry.Device.IsFavorite == device.IsFavorite &&
                    entry.Device.IsOnline == device.IsOnline && entry.Device.ResolutionHint == device.ResolutionHint)
                    return entry;
                return (Device: device, IsOpen: open, Card: BuildCard(device, open));
            }).ToArray();
            if (cards.SequenceEqual(updated)) return;
            cards = updated;
            LayoutCards();
        }
        update = UpdateDevices;
        UpdateDevices(devices);
        return root;
    }

    private static (string Title, string? Id) DeviceLabels(DeviceItem device)
    {
        string? id = device.FormattedId ?? (device.Id == AppShellController.LocalSelfId
            ? null : KfrRdBridgeClient.FormatDeviceId(device.Id));
        id = id?.Trim();
        if (id is "" or "0" or "—") id = null;

        string name = device.DisplayName;
        if (device.IsFavorite && name.StartsWith("★ ", StringComparison.Ordinal))
            name = name[2..];
        string trimmed = name.Trim();
        if (trimmed.Length == 0 || trimmed == device.Id || trimmed == id ||
            (id is null && trimmed is "0" or "—"))
            name = id ?? "未命名设备";
        return (name, id);
    }

    private static bool MatchesId(string? id, string filter) =>
        id?.Replace(" ", "") is { Length: > 0 } compact && compact is not ("0" or "—") &&
        compact.Contains(filter, StringComparison.OrdinalIgnoreCase);

    private static UIElement BuildTitle(string title, string? id, bool favorite, double size)
    {
        var label = UiFactory.Title(title, size);
        if (title == id) label.FontFamily = UiFactory.MonoFont;
        if (!favorite) return label;

        var star = UiFactory.Title("★", size);
        star.Foreground = UiFactory.Warning;
        AutomationProperties.SetName(star, "已收藏");
        var row = new Grid { ColumnSpacing = 4 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition());
        Grid.SetColumn(label, 1);
        row.Children.Add(star);
        row.Children.Add(label);
        return row;
    }

    private static TextBlock IdCaption(string id)
    {
        var caption = UiFactory.Caption(id);
        caption.FontFamily = UiFactory.MonoFont;
        return caption;
    }

    private static void AddDeviceAction(MenuFlyout menu, string label, Action action)
    {
        var item = new MenuFlyoutItem { Text = label };
        item.Click += (_, _) => action();
        menu.Items.Add(item);
    }
}
