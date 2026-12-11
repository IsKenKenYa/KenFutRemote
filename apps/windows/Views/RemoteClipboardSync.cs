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
        if (!enabled) _lastSentText = null;
    }

    private bool CanSync => _enabled && !_disposed;

    public void ApplyRemoteText(string text)
    {
        if (!CanSync) return;
        try
        {
            var data = new DataPackage();
            data.Properties[RemoteClipboardOrigin] = true;
            if (text.Length > 0) data.SetText(text);
            if (text.Length > 0) Clipboard.SetContent(data);
            else Clipboard.Clear();
            _lastRemoteText = text;
            _lastSentText = null;
            _suppressUntil = Environment.TickCount64 + EchoSuppressionMs;
        }
        catch (COMException) { _showNotice("无法写入剪贴板，请检查系统剪贴板状态。"); }
    }

    private void OnClipboardChanged(object? sender, object args) => _dispatcher.TryEnqueue(ReadChangesAsync);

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
                var data = Clipboard.GetContent();
                if (!data.Contains(StandardDataFormats.Text) || data.Properties.ContainsKey(RemoteClipboardOrigin)) continue;
                string text = await data.GetTextAsync();
                if (!CanSync || _changed || permission != Volatile.Read(ref _permissionVersion) || text == _lastSentText ||
                    (text == _lastRemoteText && Environment.TickCount64 < _suppressUntil)) continue;
                bool sent = await Task.Run(() => _bridge.SetClipboard(_sessionHandle, text,
                    () => CanSync && permission == Volatile.Read(ref _permissionVersion)));
                if (sent && CanSync && !_changed && permission == Volatile.Read(ref _permissionVersion))
                    _lastSentText = text;
            }
        }
        catch (KfrRdBridgeException ex)
        {
            if (CanSync) _showNotice(ex.Message);
        }
        catch (COMException)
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
