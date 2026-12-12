using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal sealed class FileTransferSplitView : Grid
{
    private static readonly TimeSpan RemoteReadTimeout = TimeSpan.FromSeconds(15);
    private sealed record Entry(string Name, string Path, bool Directory, long Size)
    {
        public override string ToString() => Directory ? $"[文件夹] {Name}" : $"{Name}　{KfrRdFileEntry.FormatSize(Size)}";
    }

    private readonly KfrRdBridgeClient _bridge;
    private readonly ulong _session;
    private readonly DevicePlatform _platform;
    private readonly TextBox _localPath = new() { Header = "本机目录" };
    private readonly TextBox _remotePath = new() { Header = "远端目录", PlaceholderText = "远端主目录" };
    private readonly ListView _localList = new();
    private readonly ListView _remoteList = new();
    private readonly ComboBox _localDrives = new() { PlaceholderText = "本机盘符", MinWidth = 110 };
    private readonly ComboBox _remoteDrives = new() { PlaceholderText = "远端盘符", MinWidth = 110 };
    private readonly TextBlock _localStatus = UiFactory.Caption("");
    private readonly TextBlock _remoteStatus = UiFactory.Caption("");
    private readonly TextBlock _transferStatus = UiFactory.Caption("");
    private readonly Border _overwritePrompt = new() { Visibility = Visibility.Collapsed };
    private readonly Button _upload;
    private readonly Button _download;
    private readonly Button _cancel;
    private readonly Button _create;
    private readonly Button _remove;
    private readonly FileTransferBatch _batch;
    private string? _localDirectory;
    private string? _remoteDirectory;
    private bool _readingLocal;
    private bool _readingRemote;
    private bool _remoteReplyMayBeLate;
    private DispatcherTimer? _remoteReadTimer;
    private long _remoteReadGeneration;
    private string? _requestedRemotePath;
    private bool _sending;
    private bool _loadingRemoteDrives;
    private bool _loaded;

    internal FileTransferSplitView(KfrRdBridgeClient bridge, ulong session, string deviceName, DevicePlatform platform)
    {
        _bridge = bridge;
        _session = session;
        _platform = platform;
        _batch = new FileTransferBatch(bridge, session, UpdateButtons);
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        AddPane(0, "本机", _localPath, _localList, _localStatus, _localDrives, NavigateLocalAsync, () =>
            _localDirectory is { } path && Path.GetDirectoryName(path) is { } parent
                ? NavigateLocalAsync(parent) : Task.CompletedTask);
        AddPane(1, deviceName, _remotePath, _remoteList, _remoteStatus,
            _platform == DevicePlatform.Windows ? _remoteDrives : null, NavigateRemoteAsync, () =>
            _remoteDirectory is { } path && RemoteParent(path) is { } parent
                ? NavigateRemoteAsync(parent) : Task.CompletedTask);
        _localPath.Text = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        _localList.SelectionChanged += (_, _) => UpdateButtons();
        _remoteList.SelectionChanged += (_, _) => UpdateButtons();

        _upload = UiFactory.SecondaryButton("上传至远端", async (_, _) => await TransferAsync(true));
        _download = UiFactory.SecondaryButton("下载至本机", async (_, _) => await TransferAsync(false));
        _cancel = UiFactory.SecondaryButton("取消传输", async (_, _) =>
        {
            try { await _batch.CancelAsync(); }
            catch (KfrRdBridgeException error) { _transferStatus.Text = error.Message; }
        });
        _create = UiFactory.SecondaryButton("新建远端文件夹", async (_, _) => await CreateDirectoryAsync());
        _remove = UiFactory.SecondaryButton("删除远端项目", async (_, _) => await RemoveEntryAsync());
        var actions = new StackPanel
        {
            Padding = new Thickness(8), Spacing = 6,
            Children =
            {
                new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { _upload, _download, _cancel, _create, _remove } },
                _transferStatus,
            },
        };
        SetRow(actions, 1);
        SetColumnSpan(actions, 2);
        Children.Add(actions);
        SetRow(_overwritePrompt, 2);
        SetColumnSpan(_overwritePrompt, 2);
        Children.Add(_overwritePrompt);
        UpdateButtons();
        Loaded += async (_, _) =>
        {
            if (_loaded) return;
            _loaded = true;
            await Task.WhenAll(LoadLocalAsync(), LoadRemoteAsync());
        };
        Unloaded += (_, _) => FinishRemoteRead();
    }

    private void AddPane(int column, string title, TextBox path, ListView list, TextBlock status,
        ComboBox? drives, Func<string, Task> navigate, Func<Task> navigateUp)
    {
        var pane = new Grid { Margin = new Thickness(8), RowSpacing = 8 };
        pane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        pane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        pane.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        pane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        var header = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        header.Children.Add(UiFactory.Title(title, 16));
        if (drives is not null)
        {
            header.Children.Add(drives);
            drives.SelectionChanged += async (_, _) =>
            {
                if (drives.SelectedItem is not string drive) return;
                drives.SelectedIndex = -1;
                await navigate(drive);
            };
        }
        pane.Children.Add(header);
        var address = new Grid { ColumnSpacing = 8 };
        address.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        address.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        address.Children.Add(path);
        var navigation = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Bottom, Spacing = 4 };
        navigation.Children.Add(UiFactory.SecondaryButton(".. 返回上级", async (_, _) => await navigateUp()));
        navigation.Children.Add(UiFactory.SecondaryButton("打开", async (_, _) => await navigate(path.Text)));
        SetColumn(navigation, 1);
        address.Children.Add(navigation);
        SetRow(address, 1);
        pane.Children.Add(address);
        list.SelectionMode = ListViewSelectionMode.Extended;
        list.DoubleTapped += async (_, args) =>
        {
            var element = args.OriginalSource as DependencyObject;
            while (element is not null && element is not ListViewItem && element != list)
                element = Microsoft.UI.Xaml.Media.VisualTreeHelper.GetParent(element);
            if (element is not ListViewItem container) return;
            if (list.ItemFromContainer(container) is Entry { Directory: true } entry) await navigate(entry.Path);
            else if (list.ItemFromContainer(container) is KfrRdFileEntry { IsDir: true } remote)
                await navigate(remote.Path);
        };
        path.KeyDown += async (_, args) =>
        {
            if (args.Key == Windows.System.VirtualKey.Enter) await navigate(path.Text);
        };
        SetRow(list, 2);
        pane.Children.Add(list);
        SetRow(status, 3);
        pane.Children.Add(status);
        SetColumn(pane, column);
        Children.Add(pane);
    }

    private async Task LoadLocalAsync()
    {
        await NavigateLocalAsync(_localPath.Text);
        try { _localDrives.ItemsSource = await Task.Run(() => DriveInfo.GetDrives().Select(drive => drive.Name).ToArray()); }
        catch (IOException) { _localStatus.Text = "无法读取本机盘符，请输入要打开的目录。"; }
    }

    private async Task LoadRemoteAsync()
    {
        if (_platform != DevicePlatform.Windows)
        {
            await NavigateRemoteAsync("");
            return;
        }
        _loadingRemoteDrives = true;
        await NavigateRemoteAsync("/");
    }

    private Task FinishRemoteDriveLookupAsync(string[] drives)
    {
        _loadingRemoteDrives = false;
        _remoteDrives.ItemsSource = drives.Length > 0 ? drives : new[] { "C:\\", "D:\\" };
        return NavigateRemoteAsync("");
    }

    private async Task NavigateLocalAsync(string path)
    {
        if (_readingLocal) return;
        _readingLocal = true;
        _localStatus.Text = "正在读取本机目录…";
        UpdateButtons();
        try
        {
            var (directory, entries) = await Task.Run(() =>
            {
                var folder = new DirectoryInfo(path);
                var children = folder.EnumerateFileSystemInfos().Select(item => item is FileInfo file
                    ? new Entry(file.Name, file.FullName, false, file.Length)
                    : new Entry(item.Name, item.FullName, true, 0)).ToArray();
                return (folder.FullName, children);
            });
            _localDirectory = _localPath.Text = directory;
            _localList.ItemsSource = entries;
            _localStatus.Text = "";
        }
        catch (Exception error) when (error is IOException or ArgumentException or UnauthorizedAccessException)
        {
            _localPath.Text = _localDirectory ?? "";
            _localStatus.Text = "无法打开本机目录，请检查路径和访问权限。";
        }
        finally
        {
            _readingLocal = false;
            UpdateButtons();
        }
    }

    private async Task NavigateRemoteAsync(string path)
    {
        if (_readingRemote) return;
        long generation = ++_remoteReadGeneration;
        _requestedRemotePath = path;
        _readingRemote = true;
        _remoteStatus.Text = "正在读取远端目录…";
        _remoteReadTimer = new DispatcherTimer { Interval = RemoteReadTimeout };
        _remoteReadTimer.Tick += (_, _) =>
        {
            if (generation == _remoteReadGeneration)
            {
                _remoteReplyMayBeLate = true;
                FailRemoteRead("读取远端目录超时，请重试。");
            }
        };
        _remoteReadTimer.Start();
        UpdateButtons();
        try { await Task.Run(() => _bridge.FileCall(_session, "read_dir", new { path, is_remote = true })); }
        catch (KfrRdBridgeException error)
        {
            if (generation != _remoteReadGeneration) return;
            bool lookingUpDrives = _loadingRemoteDrives;
            FailRemoteRead(error.Message);
            if (lookingUpDrives) await FinishRemoteDriveLookupAsync([]);
        }
    }

    private void FinishRemoteRead()
    {
        ++_remoteReadGeneration;
        _remoteReadTimer?.Stop();
        _remoteReadTimer = null;
        _requestedRemotePath = null;
        _readingRemote = _loadingRemoteDrives = false;
        _remotePath.Text = _remoteDirectory ?? "";
        UpdateButtons();
    }

    private void FailRemoteRead(string message)
    {
        FinishRemoteRead();
        _remoteStatus.Text = message;
    }

    private bool IsRemoteDirectoryReply(KfrRdEvent message)
    {
        if (!_readingRemote || message.IsLocal == true) return false;
        if (message.Path is not { } path || _requestedRemotePath is not { Length: > 0 } requested)
            return true;
        // 远端返回目录路径，只有请求主目录时返回展开后的路径。
        if (_platform == DevicePlatform.Windows)
            return string.Equals(path.Replace('/', '\\').TrimEnd('\\'),
                requested.Replace('/', '\\').TrimEnd('\\'), StringComparison.OrdinalIgnoreCase);
        return string.Equals(path.TrimEnd('/'), requested.TrimEnd('/'), StringComparison.Ordinal);
    }

    internal void ApplyEvent(KfrRdEvent message)
    {
        if (message.Handle != _session) return;
        switch (message.Type)
        {
            case "fs_dir_list" when IsRemoteDirectoryReply(message) && string.IsNullOrEmpty(message.Error) &&
                message.Path is { } path && message.Entries is { } entries:
                bool loadedDrives = _loadingRemoteDrives;
                FinishRemoteRead();
                if (loadedDrives)
                {
                    var drives = entries.Where(entry => entry.IsDir && entry.Path.Length == 3 &&
                        Path.IsPathFullyQualified(entry.Path)).Select(entry => entry.Path).ToArray();
                    _ = FinishRemoteDriveLookupAsync(drives);
                    return;
                }
                _remoteDirectory = _remotePath.Text = path;
                _remoteList.ItemsSource = entries;
                _remoteStatus.Text = "";
                UpdateButtons();
                break;
            case "fs_dir_list" when IsRemoteDirectoryReply(message):
            // 目录错误未携带路径，超时后无法确定旧错误对应哪次请求。
            case "fs_job_progress" when _readingRemote && !_remoteReplyMayBeLate &&
                message.JobId == 0 && !string.IsNullOrEmpty(message.Error):
                bool lookingUpDrives = _loadingRemoteDrives;
                FailRemoteRead("无法读取远端目录，请检查路径和访问权限后重试。");
                if (lookingUpDrives)
                {
                    _ = FinishRemoteDriveLookupAsync([]);
                    return;
                }
                break;
            case "fs_job_progress" or "fs_override_confirm":
                _batch.ApplyEvent(message);
                break;
        }
    }

    internal void ConnectionLost()
    {
        if (_readingRemote) FailRemoteRead("连接已断开，请重新连接后读取远端目录。");
        else FinishRemoteRead();
        _batch.ConnectionLost();
    }

    private void PromptOverwrite(int job, int fileNumber, string path, bool upload)
    {
        var text = UiFactory.Caption($"目标已有同名项目。是否覆盖？\n{path}");
        var buttons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var body = new StackPanel { Padding = new Thickness(8), Spacing = 6, Children = { text, buttons } };
        async Task AnswerAsync(bool overwrite)
        {
            if (_batch.JobId != job) return;
            buttons.IsHitTestVisible = false;
            try
            {
                await _batch.ConfirmOverwriteAsync(job, fileNumber, overwrite, upload);
                if (ReferenceEquals(_overwritePrompt.Child, body)) _overwritePrompt.Visibility = Visibility.Collapsed;
            }
            catch (KfrRdBridgeException error) { _transferStatus.Text = error.Message; }
            finally { buttons.IsHitTestVisible = true; }
        }
        buttons.Children.Add(UiFactory.SecondaryButton("跳过", async (_, _) => await AnswerAsync(false)));
        buttons.Children.Add(UiFactory.SecondaryButton("覆盖", async (_, _) => await AnswerAsync(true), UiFactory.DangerRed));
        _overwritePrompt.Child = body;
        _overwritePrompt.Visibility = Visibility.Visible;
    }

    private async Task TransferAsync(bool upload)
    {
        if (_batch.IsRunning || _sending || _localDirectory is not { } local || _remoteDirectory is not { } remote) return;
        var selected = upload
            ? _localList.SelectedItems.OfType<Entry>().Select(entry => (entry.Name, entry.Path)).ToArray()
            : _remoteList.SelectedItems.OfType<KfrRdFileEntry>().Select(entry => (entry.Name, entry.Path)).ToArray();
        if (selected.Length == 0) return;
        if (selected.Any(entry => !ValidFileName(entry.Name)))
        {
            _transferStatus.Text = "目标文件名含有无效字符。";
            return;
        }

        var items = selected.Select(entry => new FileTransferBatch.Item(entry.Name, entry.Path,
            upload ? AppendRemote(remote, entry.Name) : Path.Combine(local, entry.Name))).ToArray();
        string itemStatus = "";
        void OnJobEvent(KfrRdEvent message)
        {
            if (message.Type == "fs_override_confirm" && message.JobId is { } job &&
                message.FileNumber is { } number && message.Path is { } path)
            {
                PromptOverwrite(job, number, path, upload);
                return;
            }
            if (message.Type != "fs_job_progress") return;
            _transferStatus.Text = $"{itemStatus} · {KfrRdFileEntry.FormatSize(message.FinishedSize ?? 0)} / " +
                $"{KfrRdFileEntry.FormatSize(message.TotalSize ?? 0)} · {KfrRdFileEntry.FormatSize(message.Speed ?? 0)}/s";
        }

        _batch.JobEvent += OnJobEvent;
        try
        {
            await _batch.RunAsync(items, upload, (item, index) =>
            {
                _overwritePrompt.Visibility = Visibility.Collapsed;
                itemStatus = $"{index + 1}/{items.Length} · {item.Name}";
                _transferStatus.Text = $"{itemStatus} · 正在传输…";
            });
            _transferStatus.Text = $"已传输 {items.Length} 项。";
        }
        catch (OperationCanceledException) { _transferStatus.Text = "已取消传输。"; }
        catch (KfrRdBridgeException error) { _transferStatus.Text = error.Message; }
        finally
        {
            _batch.JobEvent -= OnJobEvent;
            _overwritePrompt.Visibility = Visibility.Collapsed;
        }
        if (XamlRoot is null) return;
        if (upload && _remoteDirectory == remote) await NavigateRemoteAsync(remote);
        else if (!upload && _localDirectory == local) await NavigateLocalAsync(local);
    }

    private async Task<KfrRdFileReply?> SendAsync(string op, object parameters, string pending)
    {
        if (_sending) return null;
        _sending = true;
        _transferStatus.Text = pending;
        UpdateButtons();
        try
        {
            return await Task.Run(() => _bridge.FileCall(_session, op, parameters));
        }
        catch (KfrRdBridgeException error)
        {
            _transferStatus.Text = error.Message;
            return null;
        }
        finally
        {
            _sending = false;
            UpdateButtons();
        }
    }

    private async Task CreateDirectoryAsync()
    {
        if (_remoteDirectory is not { } directory) return;
        var name = new TextBox { Header = "文件夹名称" };
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot, Title = "新建远端文件夹", Content = name,
            PrimaryButtonText = "创建", CloseButtonText = "取消", IsPrimaryButtonEnabled = false,
        };
        name.TextChanged += (_, _) => dialog.IsPrimaryButtonEnabled = ValidFileName(name.Text);
        if (await dialog.ShowAsync() != ContentDialogResult.Primary || XamlRoot is null) return;
        if (await SendAsync("create_dir", new { path = AppendRemote(directory, name.Text), is_remote = true }, "正在创建远端文件夹…") is not null)
        {
            _transferStatus.Text = "";
            await NavigateRemoteAsync(directory);
        }
    }

    private async Task RemoveEntryAsync()
    {
        if (_remoteList.SelectedItem is not KfrRdFileEntry entry || entry.Name == ".." || _remoteDirectory is not { } directory) return;
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot, Title = "删除远端项目",
            Content = UiFactory.Caption($"删除「{entry.Name}」？"),
            PrimaryButtonText = "删除", CloseButtonText = "取消", DefaultButton = ContentDialogButton.Close,
        };
        if (await dialog.ShowAsync() != ContentDialogResult.Primary || XamlRoot is null) return;
        if (await SendAsync("remove", new { path = entry.Path, is_dir = entry.IsDir }, "正在删除远端项目…") is not null)
        {
            _transferStatus.Text = "";
            await NavigateRemoteAsync(directory);
        }
    }

    private void UpdateButtons()
    {
        bool ready = !_sending && !_readingLocal && !_readingRemote && !_batch.IsRunning;
        _upload.IsEnabled = ready && _remoteDirectory is not null && _localList.SelectedItems.Count > 0;
        _download.IsEnabled = ready && _localDirectory is not null && _remoteList.SelectedItems.Count > 0;
        _cancel.IsEnabled = _batch.CanCancel;
        _create.IsEnabled = ready && _remoteDirectory is not null;
        _remove.IsEnabled = ready && _remoteList.SelectedItem is KfrRdFileEntry { Name: not ".." };
    }

    private static bool ValidFileName(string name) =>
        !string.IsNullOrWhiteSpace(name) && name is not "." and not ".." &&
        name.IndexOfAny(Path.GetInvalidFileNameChars()) < 0 && !name.EndsWith(' ') && !name.EndsWith('.');

    private string AppendRemote(string directory, string name)
    {
        char separator = _platform == DevicePlatform.Windows ? '\\' : '/';
        return directory.Length == 0 ? name : $"{directory.TrimEnd(separator)}{separator}{name}";
    }

    private string? RemoteParent(string path)
    {
        bool windows = _platform == DevicePlatform.Windows;
        string root = windows ? Path.GetPathRoot(path) ?? "" : path.StartsWith('/') ? "/" : "";
        string trimmed = windows ? path.TrimEnd('\\', '/') : path.TrimEnd('/');
        if (trimmed.Length <= root.Length) return null;
        int separator = windows ? trimmed.LastIndexOfAny(['\\', '/']) : trimmed.LastIndexOf('/');
        return separator < root.Length ? root : trimmed[..separator];
    }
}
