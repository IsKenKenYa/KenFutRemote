using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed class RustDeskStreamFrames : IDisposable
{
    private readonly D3D11VideoSurface _panel;
    private readonly Action<Exception> _onResizeError;
    private readonly object _present = new();
    private D3D11VideoSurface? _directFlip;
    private bool _disposed;
    private long _videoSize;

    public RustDeskStreamFrames(D3D11VideoSurface panel, Action<Exception> onResizeError)
    {
        _panel = panel;
        _onResizeError = onResizeError;
        _panel.EnableIdleRedraw(onResizeError);
    }

    public (uint Width, uint Height) VideoSize
    {
        get
        {
            long size = Volatile.Read(ref _videoSize);
            return ((uint)(size >> 32), unchecked((uint)size));
        }
    }

    public void Present(IntPtr handle, uint width, uint height, ulong adapterLuid)
    {
        lock (_present)
        {
            if (_disposed) return;
            Volatile.Write(ref _videoSize, ((long)width << 32) | height);
            (_directFlip ?? _panel).PresentRustDeskFrame(handle, width, height, adapterLuid);
        }
    }

    public bool AttachDirectFlipSurface(D3D11VideoSurface surface)
    {
        lock (_present)
        {
            if (_disposed) return false;
            surface.EnableIdleRedraw(_onResizeError);
            _directFlip = surface;
            return true;
        }
    }

    public void DetachDirectFlipSurface(D3D11VideoSurface surface)
    {
        lock (_present)
        {
            if (ReferenceEquals(_directFlip, surface)) _directFlip = null;
        }
    }

    public void Resize(uint width, uint height, float scaleX, float scaleY) =>
        _panel.RequestResize(width, height, scaleX, scaleY);

    public void Dispose()
    {
        lock (_present)
        {
            if (_disposed) return;
            _disposed = true;
            _directFlip = null;
            _panel.Dispose();
        }
    }
}
