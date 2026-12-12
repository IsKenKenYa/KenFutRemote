using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed class RustDeskStreamFrames : IDisposable
{
    private readonly D3D11VideoSurface _panel;
    private readonly Action<Exception> _onResizeError;
    private readonly object _present = new();
    private D3D11VideoSurface? _directFlip;
    private bool _panelErrorReported;
    private bool _directFlipErrorReported;
    private bool _disposed;

    public RustDeskStreamFrames(D3D11VideoSurface panel, Action<Exception> onResizeError)
    {
        _panel = panel;
        _onResizeError = onResizeError;
        _panel.EnableIdleRedraw(onResizeError);
    }

    public bool Present(IntPtr handle, uint width, uint height, ulong adapterLuid)
    {
        Exception? panelError;
        Exception? flipError = null;
        bool accepted;
        lock (_present)
        {
            if (_disposed) return false;
            accepted = PresentTo(_panel, ref _panelErrorReported, out panelError);
            if (_directFlip is { } directFlip)
                accepted |= PresentTo(directFlip, ref _directFlipErrorReported, out flipError);
        }
        if (panelError is not null) _onResizeError(panelError);
        if (flipError is not null) _onResizeError(flipError);
        return accepted;

        bool PresentTo(D3D11VideoSurface surface, ref bool errorReported, out Exception? failure)
        {
            failure = null;
            try
            {
                bool cached = surface.PresentRustDeskFrame(handle, width, height, adapterLuid);
                if (cached) errorReported = false;
                return cached;
            }
            catch (Exception error)
            {
                if (!errorReported) failure = error;
                errorReported = true;
                return false;
            }
        }
    }

    public bool AttachDirectFlipSurface(D3D11VideoSurface surface)
    {
        lock (_present)
        {
            if (_disposed) return false;
            surface.EnableIdleRedraw(_onResizeError);
            _directFlip = surface;
            _directFlipErrorReported = false;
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
        }
        _panel.Dispose();
    }
}
