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
    private List<SidecarFsEntryDto> _remoteEntries = new();

    public FileTransferSplitView(string deviceName, SidecarSessionContext? remoteCtx, bool isLocal = false)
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
        sendBtn.Click += async (_, _) => await TransferSelectedAsync(upload: true);
        var pullBtn = new Button { Content = "拉取到左侧" };
        pullBtn.Click += async (_, _) => await TransferSelectedAsync(upload: false);
        var refreshBtn = new Button { Content = "刷新" };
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

        var leftPane = BuildPane("本机目录", _localPathBox, _localList, () => _ = ReloadLocalAsync());
        var rightPane = BuildPane($"远端目录 · {deviceName}", _remotePathBox, _remoteList, () => _ = ReloadRemoteAsync());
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
        SetRow(_statusText, 2);
        Children.Add(_statusText);

        _ = ReloadLocalAsync();
        _ = InitRemoteAsync();
    }

    private static Grid BuildPane(string title, TextBox pathBox, ListView list, Action onGo)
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
        string dir = _localPathBox.Text;
        var items = await Task.Run(() => EnumerateLocalEntries(dir));
        _localList.Items.Clear();
        foreach (var item in items) _localList.Items.Add(item);
    }

    private static List<string> EnumerateLocalEntries(string dir)
    {
        var items = new List<string>();
        if (!Directory.Exists(dir)) return items;
        foreach (var d in Directory.GetDirectories(dir).OrderBy(x => x))
            items.Add("[目录] " + Path.GetFileName(d));
        foreach (var f in Directory.GetFiles(dir).OrderBy(x => x))
            items.Add(Path.GetFileName(f));
        return items;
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
        _remoteList.Items.Clear();
        _remoteEntries.Clear();
        if (_isLocal)
        {
            string dir = _remotePathBox.Text;
            var items = await Task.Run(() => EnumerateLocalEntries(dir));
            foreach (var item in items) _remoteList.Items.Add(item);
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
        _remoteEntries = entries;
        foreach (var e in entries)
            _remoteList.Items.Add(e.IsDir ? $"[目录] {e.Name}" : $"{e.Name} ({e.SizeBytes} B)");
    }

    private async Task TransferSelectedAsync(bool upload)
    {
        if (_isLocal)
        {
            string? name = (upload ? _localList.SelectedItem : _remoteList.SelectedItem)?.ToString();
            if (string.IsNullOrWhiteSpace(name) || name.StartsWith("[目录] ")) return;
            string src = Path.Combine(upload ? _localPathBox.Text : _remotePathBox.Text, name);
            string dst = Path.Combine(upload ? _remotePathBox.Text : _localPathBox.Text, name);
            _statusText.Text = $"正在复制 {name}…";
            await Task.Run(() => File.Copy(src, dst, overwrite: false));
            _statusText.Text = $"已复制 {name}";
            await ReloadLocalAsync();
            await ReloadRemoteAsync();
            return;
        }
        if (_remoteCtx is null) return;
        if (upload)
        {
            string? name = _localList.SelectedItem?.ToString();
            if (string.IsNullOrWhiteSpace(name) || name.StartsWith("[目录] ")) return;
            string localFile = Path.Combine(_localPathBox.Text, name);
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
            int idx = _remoteList.SelectedIndex;
            if (idx < 0 || idx >= _remoteEntries.Count || _remoteEntries[idx].IsDir) return;
            var entry = _remoteEntries[idx];
            string localFile = Path.Combine(_localPathBox.Text, entry.Name);
            _statusText.Text = $"正在下载 {entry.Name}…";
            var (bytes, err) = await Task.Run(() => KfrSidecarClient.DownloadFile(_remoteCtx, entry.Path, localFile));
            _statusText.Text = err is null ? $"已下载 {entry.Name}（{bytes} B）" : $"下载失败：{err}";
            await ReloadLocalAsync();
        }
    }
}
