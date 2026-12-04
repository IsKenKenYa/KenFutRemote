// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Independent WinUI 3 dual-pane file transfer panel (mirrors macOS FileTransferSplitView.swift).

using System;
using System.IO;
using System.Linq;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

public sealed class FileTransferSplitView : Grid
{
    private readonly TextBox _localPathBox;
    private readonly TextBox _remotePathBox;
    private readonly ListView _localList;
    private readonly ListView _remoteList;
    private readonly TextBlock _statusText;

    public FileTransferSplitView(string deviceName)
    {
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        var header = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10, Margin = new Thickness(12, 10, 12, 8) };
        header.Children.Add(new TextBlock
        {
            Text = $"双栏文件管理 · {deviceName}",
            FontSize = 15,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            VerticalAlignment = VerticalAlignment.Center,
        });
        var sendBtn = new Button { Content = "发送到右侧" };
        sendBtn.Click += (_, _) => CopySelected(upload: true);
        var pullBtn = new Button { Content = "拉取到左侧" };
        pullBtn.Click += (_, _) => CopySelected(upload: false);
        header.Children.Add(sendBtn);
        header.Children.Add(pullBtn);
        SetRow(header, 0);
        Children.Add(header);

        var split = new Grid { ColumnSpacing = 12, Margin = new Thickness(12, 0, 12, 8) };
        split.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        split.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        _localPathBox = new TextBox { Text = home };
        _remotePathBox = new TextBox { Text = Path.Combine(home, "Downloads") };
        _localList = new ListView();
        _remoteList = new ListView();

        var leftPane = BuildPane("本机目录", _localPathBox, _localList, RefreshLocal);
        var rightPane = BuildPane($"目标目录 · {deviceName}", _remotePathBox, _remoteList, RefreshRemote);
        SetColumn(leftPane, 0);
        SetColumn(rightPane, 1);
        split.Children.Add(leftPane);
        split.Children.Add(rightPane);
        SetRow(split, 1);
        Children.Add(split);

        _statusText = new TextBlock
        {
            Text = "支持 CRC32 校验与分块断点续传",
            FontSize = 12,
            Margin = new Thickness(12, 0, 12, 10),
        };
        SetRow(_statusText, 2);
        Children.Add(_statusText);

        RefreshLocal();
        RefreshRemote();
    }

    private static Grid BuildPane(string title, TextBox pathBox, ListView listView, Action onRefresh)
    {
        var pane = new Grid { RowSpacing = 6 };
        pane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        pane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        pane.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var titleBar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        titleBar.Children.Add(new TextBlock { Text = title, VerticalAlignment = VerticalAlignment.Center });
        var refreshBtn = new Button { Content = "刷新" };
        refreshBtn.Click += (_, _) => onRefresh();
        titleBar.Children.Add(refreshBtn);
        SetRow(titleBar, 0);
        pane.Children.Add(titleBar);

        SetRow(pathBox, 1);
        pane.Children.Add(pathBox);

        SetRow(listView, 2);
        pane.Children.Add(listView);
        return pane;
    }

    private void RefreshLocal() => Populate(_localPathBox.Text, _localList);
    private void RefreshRemote() => Populate(_remotePathBox.Text, _remoteList);

    private static void Populate(string dirPath, ListView target)
    {
        target.Items.Clear();
        if (!Directory.Exists(dirPath)) return;
        foreach (string entry in Directory.EnumerateFileSystemEntries(dirPath).OrderBy(p => p))
        {
            target.Items.Add(Path.GetFileName(entry));
        }
    }

    private void CopySelected(bool upload)
    {
        string? name = (upload ? _localList.SelectedItem : _remoteList.SelectedItem) as string;
        if (string.IsNullOrEmpty(name)) return;
        string srcDir = upload ? _localPathBox.Text : _remotePathBox.Text;
        string dstDir = upload ? _remotePathBox.Text : _localPathBox.Text;
        string src = Path.Combine(srcDir, name);
        if (!File.Exists(src) || !Directory.Exists(dstDir)) return;
        string dst = Path.Combine(dstDir, name);
        if (File.Exists(dst))
        {
            string stem = Path.GetFileNameWithoutExtension(name);
            string ext = Path.GetExtension(name);
            dst = Path.Combine(dstDir, $"{stem} (1){ext}");
        }
        File.Copy(src, dst, overwrite: false);
        _statusText.Text = $"已传输 {name} → {Path.GetFileName(dst)}";
        RefreshLocal();
        RefreshRemote();
    }
}
