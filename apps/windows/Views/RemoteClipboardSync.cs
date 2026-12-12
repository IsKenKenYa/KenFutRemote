using System.Diagnostics;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Dispatching;
using Windows.ApplicationModel.DataTransfer;

namespace KenFutRemote.WinUI.Views;

internal sealed class RemoteClipboardSync : IDisposable
{
    private const string RemoteClipboardOrigin = "KenFutRemote.RemoteClipboard";
    private const long EchoSuppressionMs = 2000;
    private readonly DispatcherQueue _dispatcher;
    private readonly KfrRdBridgeClient _bridge;
    private readonly ulong _sessionHandle;
    private readonly Action<string> _showNotice;
    private string? _lastRemoteText;
    private string? _lastSentText;
    private long _suppressUntil;
    private bool _reading;
    private bool _changed;
    private int _permissionVersion;
    private int _clipboardVersion;
    private int _remoteUpdateVersion;
    private volatile bool _enabled;
    private volatile bool _disposed;

    public RemoteClipboardSync(
        DispatcherQueue dispatcher, KfrRdBridgeClient bridge, ulong sessionHandle, Action<string> showNotice)
    {
        _dispatcher = dispatcher;
        _bridge = bridge;
        _sessionHandle = sessionHandle;
        _showNotice = showNotice;
        Clipboard.ContentChanged += OnClipboardChanged;
    }

    public void SetEnabled(bool enabled)
    {
        if (_enabled == enabled) return;
        _enabled = enabled;
        Interlocked.Increment(ref _permissionVersion);
        if (!enabled) _lastRemoteText = _lastSentText = null;
    }

    private bool CanSync => _enabled && !_disposed;

    public async Task ApplyRemoteTextAsync(string text)
    {
        if (!CanSync || text.Length == 0 || text == _lastRemoteText || text == _lastSentText) return;
        int update = ++_remoteUpdateVersion;
        int permission = Volatile.Read(ref _permissionVersion);
        int clipboard = Volatile.Read(ref _clipboardVersion);
        try
        {
            var current = Clipboard.GetContent();
            if (current.Contains(StandardDataFormats.Bitmap) || current.Contains(StandardDataFormats.StorageItems)) return;
            if (current.Contains(StandardDataFormats.Text))
            {
                string localText = await current.GetTextAsync();
                if (!CanSync || update != _remoteUpdateVersion || permission != Volatile.Read(ref _permissionVersion) ||
                    clipboard != Volatile.Read(ref _clipboardVersion) || text == _lastSentText) return;
                if (text == localText)
                {
                    _lastRemoteText = text;
                    _suppressUntil = Environment.TickCount64 + EchoSuppressionMs;
                    return;
                }
            }
            var data = new DataPackage();
            data.Properties[RemoteClipboardOrigin] = true;
            data.SetText(text);
            if (clipboard != Volatile.Read(ref _clipboardVersion)) return;
            Clipboard.SetContent(data);
            _lastRemoteText = text;
            _lastSentText = null;
            _suppressUntil = Environment.TickCount64 + EchoSuppressionMs;
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException)
        {
            if (CanSync) _showNotice($"无法同步剪贴板（0x{error.HResult:X8}），请检查系统剪贴板状态。");
        }
    }

    private void OnClipboardChanged(object? sender, object args)
    {
        Interlocked.Increment(ref _clipboardVersion);
        _dispatcher.TryEnqueue(ReadChangesAsync);
    }

    private async void ReadChangesAsync()
    {
        if (!CanSync) return;
        _changed = true;
        if (_reading) return;
        _reading = true;
        try
        {
            while (_changed && CanSync)
            {
                _changed = false;
                int permission = Volatile.Read(ref _permissionVersion);
                int clipboard = Volatile.Read(ref _clipboardVersion);
                var data = Clipboard.GetContent();
                if (data.Properties.ContainsKey(RemoteClipboardOrigin)) continue;
                if (!data.Contains(StandardDataFormats.Text))
                {
                    _lastRemoteText = _lastSentText = null;
                    continue;
                }
                string text = await data.GetTextAsync();
                if (!CanSync || _changed || permission != Volatile.Read(ref _permissionVersion) ||
                    clipboard != Volatile.Read(ref _clipboardVersion)) continue;
                if (text != _lastRemoteText) _lastRemoteText = null;
                if (text == _lastSentText ||
                    (text == _lastRemoteText && Environment.TickCount64 < _suppressUntil)) continue;
                bool sent = await Task.Run(() => _bridge.SetClipboard(_sessionHandle, text,
                    () => CanSync && permission == Volatile.Read(ref _permissionVersion) &&
                        clipboard == Volatile.Read(ref _clipboardVersion)));
                if (sent && CanSync && permission == Volatile.Read(ref _permissionVersion) &&
                    clipboard == Volatile.Read(ref _clipboardVersion))
                    _lastSentText = text;
            }
        }
        catch (KfrRdBridgeException ex)
        {
            if (CanSync) _showNotice(ex.Message);
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException)
        {
            if (CanSync) _showNotice("无法读取剪贴板，请检查系统剪贴板状态。");
        }
        finally
        {
            _reading = false;
            if (_changed && CanSync) _dispatcher.TryEnqueue(ReadChangesAsync);
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        try { Clipboard.ContentChanged -= OnClipboardChanged; }
        catch (COMException ex) { Trace.TraceWarning($"无法取消剪贴板订阅（0x{ex.HResult:X8}）。"); }
    }
}
