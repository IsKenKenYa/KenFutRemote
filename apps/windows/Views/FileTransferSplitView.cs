// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Independent WinUI 3 dual-pane file transfer panel backed by `:52888` `kfr-sidecar-v1`.

using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

public sealed class FileTransferSplitView : Grid
{
    private readonly SidecarSessionContext? _remoteCtx;
    private readonly bool _isLocal;
    private readonly TextBox _localPathBox;
    private readonly TextBox _remotePathBox;
    private readonly ListView _localList;
    private readonly ListView _remoteList;
    private readonly TextBlock _statusText;
    public FileTransferSplitView(string deviceName, SidecarSessionContext? remoteCtx, bool isLocal = false, Action? restoreVideoFocus = null)
    {
        _remoteCtx = remoteCtx;
        _isLocal = isLocal;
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
        UiFactory.KeepVideoFocus(sendBtn, restoreVideoFocus);
        sendBtn.Click += async (_, _) => await TransferSelectedAsync(upload: true);
        var pullBtn = new Button { Content = "拉取到左侧" };
        UiFactory.KeepVideoFocus(pullBtn, restoreVideoFocus);
        pullBtn.Click += async (_, _) => await TransferSelectedAsync(upload: false);
        var refreshBtn = new Button { Content = "刷新" };
        UiFactory.KeepVideoFocus(refreshBtn, restoreVideoFocus);
        refreshBtn.Click += async (_, _) => { await ReloadLocalAsync(); await ReloadRemoteAsync(); };
        header.Children.Add(sendBtn);
        header.Children.Add(pullBtn);
        header.Children.Add(refreshBtn);
        SetRow(header, 0);
        Children.Add(header);

        var split = new Grid { ColumnSpacing = 12, Margin = new Thickness(12, 0, 12, 8) };
        split.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        split.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        _localPathBox = new TextBox { Text = home };
        _remotePathBox = new TextBox { Text = _isLocal ? home : "" };
        _localList = new ListView();
        _remoteList = new ListView();

        var leftPane = BuildPane("本机目录", _localPathBox, _localList, () => _ = ReloadLocalAsync(), restoreVideoFocus);
        var rightPane = BuildPane($"远端目录 · {deviceName}", _remotePathBox, _remoteList, () => _ = ReloadRemoteAsync(), restoreVideoFocus);
        SetColumn(leftPane, 0);
        SetColumn(rightPane, 1);
        split.Children.Add(leftPane);
        split.Children.Add(rightPane);
        SetRow(split, 1);
        Children.Add(split);

        _statusText = new TextBlock
        {
            Text = _isLocal ? "本机目录模式" : (_remoteCtx is not null ? $"已连接 :52888 Sidecar ({_remoteCtx.Endpoint})" : "未提供远端 Sidecar 会话凭据"),
            FontSize = 12,
            Margin = new Thickness(12, 4, 12, 10),
        };
        UiFactory.Tabular(_statusText);
        SetRow(_statusText, 2);
        Children.Add(_statusText);

        _ = ReloadLocalAsync();
        _ = InitRemoteAsync();
    }

    private static Grid BuildPane(string title, TextBox pathBox, ListView list, Action onGo, Action? restoreVideoFocus)
    {
        var g = new Grid { RowSpacing = 6 };
        g.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        g.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        g.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        var hdr = new TextBlock { Text = title, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold };
        var nav = new Grid { ColumnSpacing = 6 };
        nav.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        nav.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var goBtn = new Button { Content = "打开" };
        UiFactory.KeepVideoFocus(goBtn, restoreVideoFocus);
        goBtn.Click += (_, _) => onGo();
        SetColumn(pathBox, 0);
        SetColumn(goBtn, 1);
        nav.Children.Add(pathBox);
        nav.Children.Add(goBtn);
        SetRow(hdr, 0);
        SetRow(nav, 1);
        SetRow(list, 2);
        g.Children.Add(hdr);
        g.Children.Add(nav);
        g.Children.Add(list);
        return g;
    }

    private async Task ReloadLocalAsync()
    {
        await ReloadLocalDirectoryAsync(_localList, _localPathBox.Text);
    }

    private async Task ReloadLocalDirectoryAsync(ListView list, string directory)
    {
        try
        {
            var entries = await Task.Run(() => EnumerateLocalEntries(directory));
            list.Items.Clear();
            foreach (var entry in entries) list.Items.Add(BuildEntry(entry));
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException)
        {
            _statusText.Text = $"无法读取该目录。请检查路径和权限。{error.Message}";
        }
    }

    private static List<SidecarFsEntryDto> EnumerateLocalEntries(string dir)
    {
        return new DirectoryInfo(dir).EnumerateFileSystemInfos()
            .OrderByDescending(item => item is DirectoryInfo)
            .ThenBy(item => item.Name)
            .Select(item => new SidecarFsEntryDto
            {
                Name = item.Name, Path = item.FullName, IsDir = item is DirectoryInfo,
                SizeBytes = item is FileInfo file ? (ulong)file.Length : 0,
            }).ToList();
    }

    private static ListViewItem BuildEntry(SidecarFsEntryDto item)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        row.Children.Add(UiFactory.Icon(item.IsDir ? "\uE8B7" : "\uE8A5"));
        row.Children.Add(UiFactory.Caption(item.IsDir ? item.Name : $"{item.Name} · {item.SizeBytes} B"));
        return new ListViewItem { Tag = item, Content = row };
    }

    private async Task InitRemoteAsync()
    {
        if (_isLocal || _remoteCtx is null)
        {
            await ReloadRemoteAsync();
            return;
        }
        var (roots, err) = await Task.Run(() => KfrSidecarClient.ListRoots(_remoteCtx));
        if (err is not null)
        {
            _statusText.Text = $"获取远端卷失败：{err}";
            return;
        }
        if (roots.Count > 0 && string.IsNullOrWhiteSpace(_remotePathBox.Text))
        {
            _remotePathBox.Text = roots[0].Path;
        }
        await ReloadRemoteAsync();
    }

    private async Task ReloadRemoteAsync()
    {
        if (_isLocal)
        {
            await ReloadLocalDirectoryAsync(_remoteList, _remotePathBox.Text);
            return;
        }
        if (_remoteCtx is null || string.IsNullOrWhiteSpace(_remotePathBox.Text)) return;
        string target = _remotePathBox.Text;
        var (entries, err) = await Task.Run(() => KfrSidecarClient.ListDirectory(_remoteCtx, target));
        if (err is not null)
        {
            _statusText.Text = $"读取远端目录失败：{err}";
            return;
        }
        _remoteList.Items.Clear();
        foreach (var e in entries)
            _remoteList.Items.Add(BuildEntry(e));
    }

    private async Task TransferSelectedAsync(bool upload)
    {
        var source = upload ? _localList : _remoteList;
        if (source.SelectedItem is not ListViewItem { Tag: SidecarFsEntryDto { IsDir: false } entry }) return;
        string name = entry.Name;
        if (_isLocal)
        {
            string dst = Path.Combine(upload ? _remotePathBox.Text : _localPathBox.Text, name);
            _statusText.Text = $"正在复制 {name}…";
            await Task.Run(() => File.Copy(entry.Path, dst, overwrite: false));
            _statusText.Text = $"已复制 {name}";
            await ReloadLocalAsync();
            await ReloadRemoteAsync();
            return;
        }
        if (_remoteCtx is null) return;
        if (upload)
        {
            string localFile = entry.Path;
            string remoteDir = _remotePathBox.Text;
            string sep = remoteDir.Contains('\\') ? "\\" : "/";
            string remoteFile = remoteDir.EndsWith(sep, StringComparison.Ordinal) ? remoteDir + name : remoteDir + sep + name;
            _statusText.Text = $"正在上传 {name}…";
            var (bytes, err) = await Task.Run(() => KfrSidecarClient.UploadFile(_remoteCtx, localFile, remoteFile));
            _statusText.Text = err is null ? $"已上传 {name}（{bytes} B）" : $"上传失败：{err}";
            await ReloadRemoteAsync();
        }
        else
        {
            string localFile = Path.Combine(_localPathBox.Text, entry.Name);
            _statusText.Text = $"正在下载 {entry.Name}…";
            var (bytes, err) = await Task.Run(() => KfrSidecarClient.DownloadFile(_remoteCtx, entry.Path, localFile));
            _statusText.Text = err is null ? $"已下载 {entry.Name}（{bytes} B）" : $"下载失败：{err}";
            await ReloadLocalAsync();
        }
    }
}
