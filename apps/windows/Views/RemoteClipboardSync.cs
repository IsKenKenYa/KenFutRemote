using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Dispatching;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics.Imaging;
using Windows.Storage.Streams;

namespace KenFutRemote.WinUI.Views;

internal sealed class RemoteClipboardSync : IDisposable
{
    private const string RemoteClipboardOrigin = "KenFutRemote.RemoteClipboard";
    private const long EchoSuppressionMs = 2000;
    private const int MaxImageBytes = 6 * 1024 * 1024;
    private readonly DispatcherQueue _dispatcher;
    private readonly KfrRdBridgeClient _bridge;
    private readonly ulong _sessionHandle;
    private readonly Action<string> _showNotice;
    private string? _lastRemoteText;
    private string? _lastSentText;
    private string? _lastRemoteImageHash;
    private string? _lastSentImageHash;
    private InMemoryRandomAccessStream? _remoteImageStream;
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
        if (!enabled)
        {
            _lastRemoteText = _lastSentText = null;
            _lastRemoteImageHash = _lastSentImageHash = null;
        }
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
            _lastRemoteImageHash = _lastSentImageHash = null;
            _suppressUntil = Environment.TickCount64 + EchoSuppressionMs;
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException)
        {
            if (CanSync) _showNotice($"无法同步剪贴板（0x{error.HResult:X8}），请检查系统剪贴板状态。");
        }
    }

    public async Task ApplyRemoteImageAsync(byte[] pngBytes)
    {
        if (!CanSync || pngBytes.Length == 0 || pngBytes.Length > MaxImageBytes) return;
        string hash = Convert.ToHexString(SHA256.HashData(pngBytes));
        if (hash == _lastRemoteImageHash || hash == _lastSentImageHash) return;
        int update = ++_remoteUpdateVersion;
        int permission = Volatile.Read(ref _permissionVersion);
        int clipboard = Volatile.Read(ref _clipboardVersion);
        InMemoryRandomAccessStream? stream = null;
        try
        {
            stream = new InMemoryRandomAccessStream();
            using (var writer = new DataWriter(stream.GetOutputStreamAt(0)))
            {
                writer.WriteBytes(pngBytes);
                await writer.StoreAsync();
                await writer.FlushAsync();
                writer.DetachStream();
            }
            stream.Seek(0);
            if (!CanSync || update != _remoteUpdateVersion || permission != Volatile.Read(ref _permissionVersion) ||
                clipboard != Volatile.Read(ref _clipboardVersion) || hash == _lastSentImageHash)
            {
                stream.Dispose();
                return;
            }
            var data = new DataPackage();
            data.Properties[RemoteClipboardOrigin] = true;
            data.SetBitmap(RandomAccessStreamReference.CreateFromStream(stream));
            Clipboard.SetContent(data);
            // 保留已写入剪贴板的内存流，避免目标应用延迟粘贴时流已释放。
            var previous = Interlocked.Exchange(ref _remoteImageStream, stream);
            stream = null;
            previous?.Dispose();
            _lastRemoteImageHash = hash;
            _lastSentImageHash = null;
            _lastRemoteText = _lastSentText = null;
            _suppressUntil = Environment.TickCount64 + EchoSuppressionMs;
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException)
        {
            stream?.Dispose();
            if (CanSync) _showNotice($"无法同步图片剪贴板（0x{error.HResult:X8}），请检查系统剪贴板状态。");
        }
        catch
        {
            stream?.Dispose();
            throw;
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
                if (data.Contains(StandardDataFormats.Text))
                {
                    _lastRemoteImageHash = _lastSentImageHash = null;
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
                else if (data.Contains(StandardDataFormats.Bitmap))
                {
                    _lastRemoteText = _lastSentText = null;
                    byte[]? pngBytes = await ReadBitmapAsPngAsync(data);
                    if (pngBytes is null || pngBytes.Length == 0 || pngBytes.Length > MaxImageBytes) continue;
                    if (!CanSync || _changed || permission != Volatile.Read(ref _permissionVersion) ||
                        clipboard != Volatile.Read(ref _clipboardVersion)) continue;
                    string hash = Convert.ToHexString(SHA256.HashData(pngBytes));
                    if (hash != _lastRemoteImageHash) _lastRemoteImageHash = null;
                    if (hash == _lastSentImageHash ||
                        (hash == _lastRemoteImageHash && Environment.TickCount64 < _suppressUntil)) continue;
                    bool sent = await Task.Run(() => _bridge.SetClipboardImage(_sessionHandle, pngBytes,
                        () => CanSync && permission == Volatile.Read(ref _permissionVersion) &&
                            clipboard == Volatile.Read(ref _clipboardVersion)));
                    if (sent && CanSync && permission == Volatile.Read(ref _permissionVersion) &&
                        clipboard == Volatile.Read(ref _clipboardVersion))
                        _lastSentImageHash = hash;
                }
                else
                {
                    _lastRemoteText = _lastSentText = null;
                    _lastRemoteImageHash = _lastSentImageHash = null;
                }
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

    private static async Task<byte[]?> ReadBitmapAsPngAsync(DataPackageView data)
    {
        var bitmapRef = await data.GetBitmapAsync();
        using var sourceStream = await bitmapRef.OpenReadAsync();
        var decoder = await BitmapDecoder.CreateAsync(sourceStream);
        using var softwareBitmap = await decoder.GetSoftwareBitmapAsync(
            BitmapPixelFormat.Bgra8, BitmapAlphaMode.Premultiplied);
        using var pngStream = new InMemoryRandomAccessStream();
        var encoder = await BitmapEncoder.CreateAsync(BitmapEncoder.PngEncoderId, pngStream);
        encoder.SetSoftwareBitmap(softwareBitmap);
        await encoder.FlushAsync();
        if (pngStream.Size == 0 || pngStream.Size > MaxImageBytes) return null;
        uint length = (uint)pngStream.Size;
        pngStream.Seek(0);
        byte[] bytes = new byte[length];
        using (var reader = new DataReader(pngStream.GetInputStreamAt(0)))
        {
            await reader.LoadAsync(length);
            reader.ReadBytes(bytes);
            reader.DetachStream();
        }
        return bytes;
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        Interlocked.Exchange(ref _remoteImageStream, null)?.Dispose();
        try { Clipboard.ContentChanged -= OnClipboardChanged; }
        catch (COMException ex) { Trace.TraceWarning($"无法取消剪贴板订阅（0x{ex.HResult:X8}）。"); }
    }
}
