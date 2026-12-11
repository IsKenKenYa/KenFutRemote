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
    private readonly KfrRdBridgeClient _bridge;
    private readonly Func<ulong?> _readySession;
    private readonly TextBlock _message = new()
    {
        Foreground = UiFactory.OverlayText, MaxWidth = 360,
        TextTrimming = TextTrimming.CharacterEllipsis,
    };
    private readonly ProgressBar _progress = new() { Maximum = 100, Visibility = Visibility.Collapsed };
    private readonly StackPanel _overwrite = new() { Orientation = Orientation.Horizontal, Spacing = 8 };
    private readonly Button _cancel;
    private readonly Button _close;
    private readonly DispatcherTimer _dismiss = new() { Interval = TimeSpan.FromSeconds(3) };
    private FileTransferBatch? _batch;
    private bool _uploading;
    private bool _disposed;

    public StreamDragDropOverlay(
        FrameworkElement surface, Grid host, KfrRdBridgeClient bridge, Func<ulong?> readySession)
    {
        _surface = surface;
        _host = host;
        _bridge = bridge;
        _readySession = readySession;
        UiFactory.Tabular(_message);
        _cancel = UiFactory.SecondaryButton("取消", async (_, _) =>
        {
            if (_batch is not { } batch) return;
            try { await batch.CancelAsync(); }
            catch (KfrRdBridgeException error) { if (!_disposed) Show(error.Message); }
        });
        _close = UiFactory.SecondaryButton("×", (_, _) => Hide());
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(_close, "关闭传输提示");
        var heading = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 8, Children = { _message, _cancel, _close },
        };
        _host.Children.Add(new Border
        {
            Background = UiFactory.OverlayBg,
            BorderBrush = UiFactory.OverlayBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = UiFactory.PanelRadius,
            Padding = new Thickness(14, 8, 14, 8),
            Child = new StackPanel { Spacing = 6, Children = { heading, _progress, _overwrite } },
        });
        _dismiss.Tick += (_, _) => Hide();
        _surface.DragOver += OnDragOver;
        _surface.Drop += OnDrop;
    }

    private void OnDragOver(object sender, DragEventArgs e)
    {
        if (!e.DataView.Contains(StandardDataFormats.StorageItems)) return;
        bool ready = !_uploading && _readySession() is not null;
        e.AcceptedOperation = ready ? DataPackageOperation.Copy : DataPackageOperation.None;
        e.DragUIOverride.Caption = ready ? "发送到远端设备" :
            _uploading ? "正在发送文件" : "请先连接远端设备并退出观看模式";
        e.Handled = true;
    }

    private async void OnDrop(object sender, DragEventArgs e)
    {
        if (_uploading || !e.DataView.Contains(StandardDataFormats.StorageItems)) return;
        if (_readySession() is not { } session) return;
        var deferral = e.GetDeferral();
        e.AcceptedOperation = DataPackageOperation.Copy;
        e.Handled = true;
        _uploading = true;
        Show("正在读取拖入的项目…");
        try
        {
            IReadOnlyList<IStorageItem> items;
            try { items = await e.DataView.GetStorageItemsAsync(); }
            finally { deferral.Complete(); }
            if (_disposed || _readySession() != session)
                throw new IOException("远端连接已断开，请重新连接后再传输。");
            if (items.Count == 0 || items.Any(item => item is not (StorageFile or StorageFolder) ||
                string.IsNullOrWhiteSpace(item.Path) || string.IsNullOrWhiteSpace(item.Name) ||
                item.Name is "." or ".." || item.Name.IndexOfAny(['/', '\\', ':']) >= 0))
                throw new IOException("请拖入本机文件或文件夹。");

            var transfers = items.Select(item => new FileTransferBatch.Item(item.Name, item.Path, item.Name)).ToArray();
            var batch = _batch = new FileTransferBatch(_bridge, session, UpdateButtons);
            string label = "";
            batch.JobEvent += message =>
            {
                if (_disposed) return;
                if (message.Type == "fs_override_confirm" && message.JobId is { } job &&
                    message.FileNumber is { } number)
                {
                    PromptOverwrite(batch, job, number);
                    Show($"{label} · 远端已有同名项目");
                    return;
                }
                if (message.TotalSize is not > 0) return;
                double percent = Math.Clamp((message.FinishedSize ?? 0) * 100.0 / message.TotalSize.Value, 0, 100);
                _progress.Value = percent;
                _progress.IsIndeterminate = false;
                Show($"{label} · {percent:0}%");
            };
            await batch.RunAsync(transfers, upload: true, (item, index) =>
            {
                label = $"{index + 1}/{transfers.Length} · {item.Name}";
                _overwrite.Children.Clear();
                _progress.Visibility = Visibility.Visible;
                _progress.IsIndeterminate = true;
                Show($"{label} · 正在传输…");
            });
            if (!_disposed)
            {
                Finish($"已发送 {transfers.Length} 项");
                _dismiss.Start();
            }
        }
        catch (OperationCanceledException)
        {
            if (!_disposed) Finish("已取消传输。");
        }
        catch (Exception ex)
        {
            if (!_disposed) Finish($"传输失败 · {ex.Message}");
        }
        finally
        {
            _uploading = false;
            _batch = null;
            UpdateButtons();
        }
    }

    internal void ApplyEvent(KfrRdEvent message) => _batch?.ApplyEvent(message);

    internal void ConnectionLost() => _batch?.ConnectionLost();

    private void PromptOverwrite(FileTransferBatch batch, int job, int number)
    {
        _overwrite.Children.Clear();
        async Task AnswerAsync(bool overwrite)
        {
            if (batch.JobId != job) return;
            _overwrite.Visibility = Visibility.Collapsed;
            try { await batch.ConfirmOverwriteAsync(job, number, overwrite, upload: true); }
            catch (KfrRdBridgeException error)
            {
                if (_disposed || batch.JobId != job) return;
                _overwrite.Visibility = Visibility.Visible;
                Show(error.Message);
            }
        }
        _overwrite.Children.Add(UiFactory.SecondaryButton("跳过", async (_, _) => await AnswerAsync(false)));
        _overwrite.Children.Add(UiFactory.SecondaryButton("覆盖", async (_, _) => await AnswerAsync(true)));
        _overwrite.Visibility = Visibility.Visible;
    }

    private void Finish(string text)
    {
        _overwrite.Children.Clear();
        _progress.Visibility = Visibility.Collapsed;
        Show(text);
    }

    private void UpdateButtons()
    {
        if (_disposed) return;
        _cancel.Visibility = _batch?.IsRunning == true ? Visibility.Visible : Visibility.Collapsed;
        _cancel.IsEnabled = _batch?.CanCancel == true;
        _close.Visibility = _uploading ? Visibility.Collapsed : Visibility.Visible;
    }

    private void Show(string text)
    {
        _dismiss.Stop();
        _message.Text = text;
        _host.IsHitTestVisible = true;
        _host.Visibility = Visibility.Visible;
        UpdateButtons();
    }

    private void Hide()
    {
        _dismiss.Stop();
        _host.IsHitTestVisible = false;
        _host.Visibility = Visibility.Collapsed;
    }

    public void Dispose()
    {
        _disposed = true;
        _surface.DragOver -= OnDragOver;
        _surface.Drop -= OnDrop;
        _batch?.ConnectionLost();
        Hide();
    }
}
