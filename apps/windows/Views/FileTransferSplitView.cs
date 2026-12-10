using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal sealed class FileTransferSplitView : Grid
{
    private sealed record Entry(string Name, string Path, bool Directory)
    {
        public override string ToString() => Directory ? $"[文件夹] {Name}" : Name;
    }

    private readonly KfrRdBridgeClient _bridge;
    private readonly ulong _session;
    private readonly DevicePlatform _platform;
    private readonly TextBox _localPath = new() { Header = "本机目录" };
    private readonly TextBox _remotePath = new() { Header = "远端目录", PlaceholderText = "远端主目录" };
    private readonly ListView _localList = new();
    private readonly ListView _remoteList = new();
    private readonly TextBlock _localStatus = UiFactory.Caption("");
    private readonly TextBlock _remoteStatus = UiFactory.Caption("");
    private readonly TextBlock _transferStatus = UiFactory.Caption("");
    private readonly Border _overwritePrompt = new() { Visibility = Visibility.Collapsed };
    private readonly Button _upload;
    private readonly Button _download;
    private readonly Button _cancel;
    private readonly Button _create;
    private readonly Button _remove;
    private string? _localDirectory;
    private string? _remoteDirectory;
    private bool _readingLocal;
    private bool _readingRemote;
    private bool _sending;
    private int? _job;
    private bool _jobIsUpload;
    private bool _cancelRequested;
    private readonly List<KfrRdEvent> _earlyJobEvents = [];

    internal FileTransferSplitView(KfrRdBridgeClient bridge, ulong session, string deviceName, DevicePlatform platform)
    {
        _bridge = bridge;
        _session = session;
        _platform = platform;
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        AddPane(0, "本机", _localPath, _localList, _localStatus, NavigateLocalAsync);
        AddPane(1, deviceName, _remotePath, _remoteList, _remoteStatus, NavigateRemoteAsync, () =>
            _remoteDirectory is { } path && RemoteParent(path) is { } parent
                ? NavigateRemoteAsync(parent) : Task.CompletedTask);
        _localPath.Text = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        _localList.SelectionChanged += (_, _) => UpdateButtons();
        _remoteList.SelectionChanged += (_, _) => UpdateButtons();

        _upload = UiFactory.SecondaryButton("上传至远端", async (_, _) => await TransferAsync(true));
        _download = UiFactory.SecondaryButton("下载至本机", async (_, _) => await TransferAsync(false));
        _cancel = UiFactory.SecondaryButton("取消传输", async (_, _) =>
        {
            if (_job is not { } id) return;
            _cancelRequested = true;
            if (await SendAsync("cancel", new { job_id = id }, "正在取消传输…") is null && _job == id)
            {
                _cancelRequested = false;
                UpdateButtons();
            }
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
        Loaded += async (_, _) => await Task.WhenAll(NavigateLocalAsync(_localPath.Text), NavigateRemoteAsync(""));
    }

    private void AddPane(int column, string title, TextBox path, ListView list, TextBlock status,
        Func<string, Task> navigate, Func<Task>? navigateUp = null)
    {
        var pane = new Grid { Margin = new Thickness(8), RowSpacing = 8 };
        pane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        pane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        pane.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        pane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        pane.Children.Add(UiFactory.Title(title, 16));
        var address = new Grid { ColumnSpacing = 8 };
        address.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        address.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        address.Children.Add(path);
        var navigation = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Bottom, Spacing = 4 };
        if (navigateUp is not null)
            navigation.Children.Add(UiFactory.SecondaryButton("上一级", async (_, _) => await navigateUp()));
        navigation.Children.Add(UiFactory.SecondaryButton("打开", async (_, _) => await navigate(path.Text)));
        SetColumn(navigation, 1);
        address.Children.Add(navigation);
        SetRow(address, 1);
        pane.Children.Add(address);
        list.IsItemClickEnabled = true;
        list.DoubleTapped += async (_, _) =>
        {
            if (list.SelectedItem is Entry { Directory: true } entry) await navigate(entry.Path);
            if (list.SelectedItem is KfrRdFileEntry { IsDir: true } remote) await navigate(remote.Path);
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
                IEnumerable<Entry> children = folder.EnumerateFileSystemInfos().Select(item =>
                    new Entry(item.Name, item.FullName, (item.Attributes & FileAttributes.Directory) != 0));
                if (folder.Parent is { } parent) children = children.Prepend(new Entry("..", parent.FullName, true));
                return (folder.FullName, children.ToArray());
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
        _readingRemote = true;
        _remoteStatus.Text = "正在读取远端目录…";
        UpdateButtons();
        try { await Task.Run(() => _bridge.FileCall(_session, "read_dir", new { path, is_remote = true })); }
        catch (KfrRdBridgeException error)
        {
            _readingRemote = false;
            _remotePath.Text = _remoteDirectory ?? "";
            _remoteStatus.Text = error.Message;
            UpdateButtons();
        }
    }

    internal void ApplyEvent(KfrRdEvent message)
    {
        if (message.Handle != _session) return;
        switch (message.Type)
        {
            case "fs_dir_list" when _readingRemote && string.IsNullOrEmpty(message.Error) &&
                message.Path is { } path && message.Entries is { } entries:
                _readingRemote = false;
                _remoteDirectory = _remotePath.Text = path;
                _remoteList.ItemsSource = entries;
                _remoteStatus.Text = "";
                UpdateButtons();
                break;
            case "fs_dir_list" when _readingRemote:
                _readingRemote = false;
                _remotePath.Text = _remoteDirectory ?? "";
                _remoteStatus.Text = "无法读取远端目录，请检查路径和访问权限后重试。";
                UpdateButtons();
                break;
            case "fs_job_progress" when _job is { } id && message.JobId == id:
                UpdateProgress(message);
                break;
            case "fs_override_confirm" when _job is { } job && message.JobId == job &&
                message.FileNumber is { } number && message.Path is { } filePath:
                PromptOverwrite(job, number, filePath);
                break;
            case "fs_job_progress" or "fs_override_confirm" when _sending && _job is null:
                _earlyJobEvents.Add(message);
                break;
        }
    }

    private void UpdateProgress(KfrRdEvent message)
    {
        if (message.Done == true || !string.IsNullOrEmpty(message.Error))
        {
            _job = null;
            _cancelRequested = false;
            _overwritePrompt.Visibility = Visibility.Collapsed;
            _transferStatus.Text = string.IsNullOrEmpty(message.Error)
                ? "传输已结束。" : "传输未完成，请检查文件和目标目录权限。";
            UpdateButtons();
            if (_jobIsUpload && _remoteDirectory is { } remote) _ = NavigateRemoteAsync(remote);
            else if (!_jobIsUpload && _localDirectory is { } local) _ = NavigateLocalAsync(local);
            return;
        }
        _transferStatus.Text = $"{message.FinishedSize:N0} / {message.TotalSize:N0} 字节 · {message.Speed:N0} 字节/秒";
    }

    private void PromptOverwrite(int job, int fileNumber, string path)
    {
        var text = UiFactory.Caption($"目标已有同名项目。是否覆盖？\n{path}");
        var buttons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var body = new StackPanel { Padding = new Thickness(8), Spacing = 6, Children = { text, buttons } };
        async Task AnswerAsync(bool overwrite)
        {
            if (_job != job) return;
            var reply = await SendAsync("confirm_override",
                new { job_id = job, file_num = fileNumber, need_override = overwrite, is_upload = _jobIsUpload }, "正在提交处理方式…");
            if (reply is not null && ReferenceEquals(_overwritePrompt.Child, body)) _overwritePrompt.Visibility = Visibility.Collapsed;
        }
        buttons.Children.Add(UiFactory.SecondaryButton("跳过", async (_, _) => await AnswerAsync(false)));
        buttons.Children.Add(UiFactory.SecondaryButton("覆盖", async (_, _) => await AnswerAsync(true), UiFactory.DangerRed));
        _overwritePrompt.Child = body;
        _overwritePrompt.Visibility = Visibility.Visible;
    }

    private async Task TransferAsync(bool upload)
    {
        if (_job is not null || _sending || _localDirectory is not { } local || _remoteDirectory is not { } remote) return;
        Entry? entry = upload ? _localList.SelectedItem as Entry :
            _remoteList.SelectedItem is KfrRdFileEntry remoteEntry ? new Entry(remoteEntry.Name, remoteEntry.Path, remoteEntry.IsDir) : null;
        if (entry is null || entry.Name == "..") return;
        if (!ValidFileName(entry.Name))
        {
            _transferStatus.Text = "目标文件名含有无效字符。";
            return;
        }

        _earlyJobEvents.Clear();
        _jobIsUpload = upload;
        var reply = await SendAsync(upload ? "upload" : "download", new
        {
            path = entry.Path,
            to = upload ? AppendRemote(remote, entry.Name) : Path.Combine(local, entry.Name),
        }, "正在提交传输请求…");
        if (reply is not null)
        {
            _job = reply.JobId;
            _transferStatus.Text = _job is not null ? "已提交传输请求，等待进度。" : "连接组件未返回任务编号。";
        }
        foreach (var message in _earlyJobEvents) ApplyEvent(message);
        _earlyJobEvents.Clear();
        UpdateButtons();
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
        bool ready = !_sending && !_readingLocal && !_readingRemote && _job is null;
        _upload.IsEnabled = ready && _remoteDirectory is not null && _localList.SelectedItem is Entry { Name: not ".." };
        _download.IsEnabled = ready && _localDirectory is not null && _remoteList.SelectedItem is KfrRdFileEntry { Name: not ".." };
        _cancel.IsEnabled = !_sending && !_cancelRequested && _job is not null;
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
