// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thread-safe single-surface frame sink feeding the native Win32 D3D11VideoSurface.

using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed class RustDeskStreamFrames(Action<Exception> onSurfaceError) : IDisposable
{
    private readonly object _present = new();
    private D3D11VideoSurface? _surface;
    private bool _errorReported;
    private bool _disposed;

    public bool Present(IntPtr handle, uint width, uint height, ulong adapterLuid)
    {
        Exception? failure = null;
        bool accepted = false;
        lock (_present)
        {
            if (_disposed || _surface is not { } surface) return false;
            try
            {
                accepted = surface.PresentRustDeskFrame(handle, width, height, adapterLuid);
                if (accepted) _errorReported = false;
            }
            catch (Exception error)
            {
                if (!_errorReported) failure = error;
                _errorReported = true;
            }
        }
        if (failure is not null) onSurfaceError(failure);
        return accepted;
    }

    public bool AttachSurface(D3D11VideoSurface surface)
    {
        lock (_present)
        {
            if (_disposed) return false;
            surface.EnableIdleRedraw(onSurfaceError);
            _surface = surface;
            _errorReported = false;
            return true;
        }
    }

    public void DetachSurface(D3D11VideoSurface surface)
    {
        lock (_present)
        {
            if (ReferenceEquals(_surface, surface)) _surface = null;
        }
    }

    public void Dispose()
    {
        lock (_present)
        {
            if (_disposed) return;
            _disposed = true;
            _surface = null;
        }
    }
}
