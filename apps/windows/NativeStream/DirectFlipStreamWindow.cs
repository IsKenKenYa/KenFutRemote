// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Launches an independent Win32 HWND outside WinUI 3 XAML composition so the
// native D3D11 FLIP_DISCARD renderer preserves DirectFlip / Independent Flip.

namespace KenFutRemote.WinUI.NativeStream;

public sealed class DirectFlipStreamWindow
{
    /// <summary>
    /// Window handle passed to kfr_stream.h (`KfrStreamConfig.native_window_handle`).
    /// Allocated by a dedicated Win32/SDL3 top-level window outside XAML.
    /// </summary>
    public IntPtr NativeHwnd { get; private set; } = IntPtr.Zero;

    public bool IsOpen => NativeHwnd != IntPtr.Zero;

    public void AttachHandle(IntPtr hwnd)
    {
        if (hwnd == IntPtr.Zero)
        {
            throw new ArgumentException("DirectFlip stream window requires a valid Win32 HWND.", nameof(hwnd));
        }

        NativeHwnd = hwnd;
    }

    public void Detach()
    {
        NativeHwnd = IntPtr.Zero;
    }
}
