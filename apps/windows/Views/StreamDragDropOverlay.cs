using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;

namespace KenFutRemote.WinUI.Views;

internal sealed class StreamDragDropOverlay : IDisposable
{
    private readonly FrameworkElement _surface;
    private readonly Grid _host;
    private readonly Func<Action<string[]>?> _rustDeskSender;
    private readonly CancellationTokenSource _lifetime = new();
    private readonly TextBlock _message = new()
    {
        Foreground = UiFactory.OverlayText, MaxWidth = 360,
        TextTrimming = TextTrimming.CharacterEllipsis,
    };
    private readonly DispatcherTimer _dismiss = new() { Interval = TimeSpan.FromSeconds(2.2) };
    private bool _uploading;
    private bool _disposed;

    public StreamDragDropOverlay(
        FrameworkElement surface, Grid host, Func<Action<string[]>?> rustDeskSender)
    {
        _surface = surface;
        _host = host;
        _rustDeskSender = rustDeskSender;
        UiFactory.Tabular(_message);
        _host.Children.Add(new Border
        {
            Background = UiFactory.OverlayBg,
            BorderBrush = UiFactory.OverlayBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = UiFactory.PanelRadius,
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
        bool ready = !_uploading && _rustDeskSender() is not null;
        e.AcceptedOperation = ready ? DataPackageOperation.Copy : DataPackageOperation.None;
        e.DragUIOverride.Caption = ready ? "发送到远端设备" :
            _uploading ? "正在发送文件" : "请先连接远端设备并退出观看模式";
        e.Handled = true;
    }

    private async void OnDrop(object sender, DragEventArgs e)
    {
        if (_uploading || !e.DataView.Contains(StandardDataFormats.StorageItems)) return;
        var senderToRustDesk = _rustDeskSender();
        if (senderToRustDesk is null) return;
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
            Show("正在发送文件…");
            await Task.Run(() => senderToRustDesk(paths), cancellation);
        }
        catch (Exception ex)
        {
            if (!_disposed) Show($"传输失败 · {ex.Message}");
        }
        finally { _uploading = false; }
    }

    internal void UpdateRustDeskProgress(int percent)
    {
        if (_disposed) return;
        Show($"发送文件 · {percent}%");
        if (percent == 100) _dismiss.Start();
    }

    internal void ReportTransferFailed()
    {
        if (!_disposed) Show("发送文件未完成，请检查远端权限和连接。");
    }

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
