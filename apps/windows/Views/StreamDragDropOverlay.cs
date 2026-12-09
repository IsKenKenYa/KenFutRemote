using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;

namespace KenFutRemote.WinUI.Views;

internal sealed class StreamDragDropOverlay : IDisposable
{
    private readonly FrameworkElement _surface;
    private readonly Grid _host;
    private readonly Func<SidecarSessionContext?> _session;
    private readonly Func<Action<string[]>?> _rustDeskSender;
    private readonly DevicePlatform _platform;
    private readonly CancellationTokenSource _lifetime = new();
    private readonly TextBlock _message = new()
    {
        Foreground = UiFactory.WhiteText, MaxWidth = 360,
        TextTrimming = TextTrimming.CharacterEllipsis,
    };
    private readonly DispatcherTimer _dismiss = new() { Interval = TimeSpan.FromSeconds(2.2) };
    private bool _uploading;
    private bool _disposed;
    private int _progressGeneration;

    public StreamDragDropOverlay(
        FrameworkElement surface, Grid host, Func<SidecarSessionContext?> session, DevicePlatform platform,
        Func<Action<string[]>?> rustDeskSender)
    {
        _surface = surface;
        _host = host;
        _session = session;
        _rustDeskSender = rustDeskSender;
        _platform = platform;
        UiFactory.Tabular(_message);
        _host.Children.Add(new Border
        {
            Background = UiFactory.VideoGlass(),
            BorderBrush = UiFactory.Brush(255, 255, 255, 31),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(16),
            Padding = new Thickness(14, 8, 14, 8),
            Child = _message,
        });
        _dismiss.Tick += (_, _) =>
        {
            _dismiss.Stop();
            _host.Visibility = Visibility.Collapsed;
        };
        _surface.DragOver += OnDragOver;
        _surface.Drop += OnDrop;
    }

    private void OnDragOver(object sender, DragEventArgs e)
    {
        if (!e.DataView.Contains(StandardDataFormats.StorageItems)) return;
        bool rustDeskReady = _rustDeskSender() is not null;
        bool ready = !_uploading && (rustDeskReady || _session() is not null);
        e.AcceptedOperation = ready ? DataPackageOperation.Copy : DataPackageOperation.None;
        e.DragUIOverride.Caption = ready ? (rustDeskReady ? "发送到远端设备" : "发送到远端 Downloads") :
            _uploading ? "正在发送文件" : "文件传输需要已认证的直连会话";
        e.Handled = true;
    }

    private async void OnDrop(object sender, DragEventArgs e)
    {
        if (_uploading || !e.DataView.Contains(StandardDataFormats.StorageItems)) return;
        var senderToRustDesk = _rustDeskSender();
        var context = _session();
        if (senderToRustDesk is null && context is null) return;
        var deferral = e.GetDeferral();
        e.AcceptedOperation = DataPackageOperation.Copy;
        e.Handled = true;
        _uploading = true;
        var cancellation = _lifetime.Token;
        Show("正在读取拖入的文件…");
        try
        {
            IReadOnlyList<IStorageItem> items;
            try { items = await e.DataView.GetStorageItemsAsync(); }
            finally { deferral.Complete(); }
            string[] paths = items.OfType<StorageFile>().Select(file => file.Path).ToArray();
            if (paths.Length == 0 || paths.Length != items.Count || paths.Any(string.IsNullOrWhiteSpace))
                throw new IOException("请拖入本地文件，文件夹可压缩后发送。");
            if (senderToRustDesk is not null)
                await Task.Run(() => senderToRustDesk(paths), cancellation);
            else if (context is not null)
                await Task.Run(() => UploadAsync(context, paths, cancellation), cancellation);
            if (_disposed) return;
            Show(senderToRustDesk is not null ? "已提交文件传输请求" :
                paths.Length == 1 ? $"{Path.GetFileName(paths[0])} · 100%" : $"{paths.Length} 个文件 · 100%");
            _dismiss.Start();
        }
        catch (Exception ex)
        {
            if (!_disposed) Show($"传输失败 · {ex.Message}");
        }
        finally { _uploading = false; }
    }

    private async Task UploadAsync(SidecarSessionContext context, string[] paths, CancellationToken cancellation)
    {
        cancellation.ThrowIfCancellationRequested();
        char separator = _platform == DevicePlatform.Windows ? '\\' : '/';
        string home = KfrSidecarClient.ResolveRemoteHome(context, _platform, cancellation);
        string directory = home.TrimEnd(separator) + separator + "Downloads";
        var (homeEntries, homeError) = KfrSidecarClient.ListDirectory(context, home);
        if (homeError is not null) throw new IOException(homeError);
        var names = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (homeEntries.Any(item => string.Equals(item.Name, "Downloads", StringComparison.OrdinalIgnoreCase)))
        {
            var (existing, error) = KfrSidecarClient.ListDirectory(context, directory, includeHidden: true);
            if (error is not null) throw new IOException(error);
            names.UnionWith(existing.Select(item => item.Name));
        }

        var files = paths.Select(path => new FileInfo(path)).ToArray();
        foreach (var file in files)
        {
            if (!names.Add(file.Name)) throw new IOException($"Downloads 中已有同名文件「{file.Name}」，请更改文件名。");
        }
        foreach (var file in files)
        {
            cancellation.ThrowIfCancellationRequested();
            long size = file.Length;
            int generation = Interlocked.Increment(ref _progressGeneration);
            Report(generation, $"{file.Name} · 0%");
            using var observing = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
            var observation = ObserveAsync(context, directory, file.Name, size, generation, observing.Token);
            try
            {
                var (written, error) = KfrSidecarClient.UploadFile(context, file.FullName, directory + separator + file.Name);
                if (error is not null) throw new IOException(error);
                if (written != (ulong)size) throw new IOException("上传期间文件大小发生变化，请检查远端文件。");
            }
            finally
            {
                Interlocked.Increment(ref _progressGeneration);
                observing.Cancel();
                try { await observation.ConfigureAwait(false); }
                catch (OperationCanceledException) when (observing.IsCancellationRequested)
                {
                    // 上传结束，无需继续查询目录。
                }
            }
        }
    }

    private async Task ObserveAsync(
        SidecarSessionContext context, string directory, string name, long size, int generation, CancellationToken cancellation)
    {
        if (size == 0) return;
        int previous = 0;
        while (true)
        {
            await Task.Delay(TimeSpan.FromSeconds(1), cancellation).ConfigureAwait(false);
            var (entries, error) = KfrSidecarClient.ListDirectory(context, directory, includeHidden: true);
            if (cancellation.IsCancellationRequested) return;
            if (error is not null)
            {
                Report(generation, $"{name} · 等待远端确认");
                continue;
            }
            var entry = entries.FirstOrDefault(item => string.Equals(item.Name, name, StringComparison.Ordinal));
            if (entry is null) continue;
            int percent = (int)Math.Min(99, entry.SizeBytes / (double)size * 100);
            if (percent <= previous) continue;
            previous = percent;
            Report(generation, $"{name} · {percent}%");
        }
    }

    internal void UpdateRustDeskProgress(int percent)
    {
        if (_disposed) return;
        Show($"发送文件 · {percent}%");
        if (percent == 100) _dismiss.Start();
    }

    private void Report(int generation, string text) => _host.DispatcherQueue.TryEnqueue(() =>
    {
        if (!_disposed && _uploading && generation == Volatile.Read(ref _progressGeneration)) Show(text);
    });

    private void Show(string text)
    {
        _dismiss.Stop();
        _message.Text = text;
        _host.Visibility = Visibility.Visible;
    }

    public void Dispose()
    {
        _disposed = true;
        _surface.DragOver -= OnDragOver;
        _surface.Drop -= OnDrop;
        _dismiss.Stop();
        _lifetime.Cancel();
        _lifetime.Dispose();
    }

}
