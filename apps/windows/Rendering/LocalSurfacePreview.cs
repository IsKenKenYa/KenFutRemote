// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Shared DXGI Desktop Duplication capturer feeding BOTH:
//   1) Local hardware preview on shared `D3D11VideoSurface`
//   2) Remote Host hardware encoding (`WindowsUnifiedHost`)

using System.Diagnostics;
using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Rendering;

public readonly record struct LoopbackTelemetry(
    double CaptureFps, double RenderFps, double CaptureMs, double RenderMs,
    uint DroppedFrames, int CaptureWidth, int CaptureHeight,
    string PixelFormat, string GpuName, string PresentPath);

/// <summary>
/// Thin DXGI Desktop Duplication local-preview driver backed by the single `D3D11VideoSurface`.
/// </summary>
public sealed unsafe class LocalSurfacePreview : IDisposable
{
    private const int DXGI_ERROR_WAIT_TIMEOUT = unchecked((int)0x887A0027);
    private const int DXGI_ERROR_ACCESS_LOST = unchecked((int)0x887A0026);

    [StructLayout(LayoutKind.Sequential)]
    internal struct DXGI_OUTDUPL_FRAME_INFO
    {
        public long LastPresentTime, LastMouseUpdateTime;
        public uint AccumulatedFrames;
        public int RectsCoalesced, ProtectedContentMaskedOut;
        public int PointerPosX, PointerPosY, PointerVisible;
        public uint TotalMetadataBufferSize, PointerShapeBufferSize;
    }

    private readonly object _lock = new();
    private D3D11VideoSurface? _surface;
    private IntPtr _dupl, _tex, _srv;
    private uint _texW, _texH;
    private volatile bool _running;
    private int _targetFps = 120;
    private Thread? _thread;

    public string GpuName => _surface?.GpuName ?? "Unknown GPU";
    public int CaptureWidth => _surface?.OutputWidth ?? 0;
    public int CaptureHeight => _surface?.OutputHeight ?? 0;
    public string PresentPath => _surface is { IsHwndMode: true }
        ? (_surface.AllowTearing ? "DirectFlip HWND (FLIP_DISCARD + Tearing)" : "DirectFlip HWND (FLIP_DISCARD)")
        : "Zero-Copy D3D11 (FLIP_DISCARD)";

    public event Action<LoopbackTelemetry>? TelemetryUpdated;
    public event Action<string>? ErrorOccurred;

    public void StartForSwapChainPanel(
        Microsoft.UI.Xaml.Controls.SwapChainPanel panel,
        uint w, uint h, float sx, float sy, int targetFps)
    {
        Stop();
        _targetFps = Math.Clamp(targetFps, 30, 240);
        var surf = new D3D11VideoSurface();
        surf.InitializeForSwapChainPanel(panel, w, h, sx, sy, bindPrimaryOutput: true, videoSupport: false);
        _surface = surf;
        EnsureDuplication();
        StartThread();
    }

    public void StartForHwnd(IntPtr hwnd, uint w, uint h, int targetFps, bool allowTearing)
    {
        Stop();
        _targetFps = Math.Clamp(targetFps, 30, 240);
        var surf = new D3D11VideoSurface();
        surf.InitializeForHwnd(hwnd, w, h, allowTearing, bindPrimaryOutput: true);
        _surface = surf;
        EnsureDuplication();
        StartThread();
    }

    public void RequestResize(uint w, uint h, float sx = 1.0f, float sy = 1.0f) { lock (_lock) _surface?.RequestResize(w, h, sx, sy); }
    public void UpdateTargetFps(int fps) => _targetFps = Math.Clamp(fps, 30, 240);

    public void Stop()
    {
        _running = false;
        var t = _thread; _thread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread) t.Join(1500);
        if (_dupl != IntPtr.Zero) { Marshal.Release(_dupl); _dupl = IntPtr.Zero; }
        if (_srv != IntPtr.Zero) { Marshal.Release(_srv); _srv = IntPtr.Zero; }
        if (_tex != IntPtr.Zero) { Marshal.Release(_tex); _tex = IntPtr.Zero; }
        _surface?.Dispose(); _surface = null;
    }

    public void Dispose() => Stop();

    private void StartThread()
    {
        _running = true;
        _thread = new Thread(LoopMain) { IsBackground = true, Name = "KenFutRemote.Preview", Priority = ThreadPriority.Highest };
        _thread.Start();
    }

    private void EnsureDuplication()
    {
        if (_dupl != IntPtr.Zero) { Marshal.Release(_dupl); _dupl = IntPtr.Zero; }
        if (_surface is null || _surface.Output1 == IntPtr.Zero) return;
        IntPtr d = IntPtr.Zero;
        int hr = ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr*, int>)(*(IntPtr**)_surface.Output1)[22])(_surface.Output1, _surface.Device, &d);
        if (hr < 0 || d == IntPtr.Zero) throw new InvalidOperationException($"DXGI DuplicateOutput 失败: 0x{hr:X8}");
        _dupl = d;
    }

    private void LoopMain()
    {
        var sw = Stopwatch.StartNew();
        double lastReport = 0, lastPresent = 0, capMs = 0, renMs = 0;
        int cap = 0, ren = 0; uint drop = 0;

        while (_running && _surface is not null)
        {
            try
            {
                bool resized; lock (_lock) resized = _surface.ApplyPendingResize();
                if (_dupl == IntPtr.Zero) { Thread.Sleep(60); EnsureDuplication(); continue; }

                var dVtbl = *(IntPtr**)_dupl;
                uint waitMs = (uint)Math.Clamp(1000 / Math.Max(30, _targetFps), 2, 16);
                DXGI_OUTDUPL_FRAME_INFO info = default;
                IntPtr res = IntPtr.Zero;
                int hr = ((delegate* unmanaged[Stdcall]<IntPtr, uint, DXGI_OUTDUPL_FRAME_INFO*, IntPtr*, int>)dVtbl[8])(_dupl, waitMs, &info, &res);

                if (hr == DXGI_ERROR_ACCESS_LOST) { Marshal.Release(_dupl); _dupl = IntPtr.Zero; continue; }
                bool gotNew = false;
                if (hr >= 0 && res != IntPtr.Zero)
                {
                    long t0 = Stopwatch.GetTimestamp();
                    try
                    {
                        if (Marshal.QueryInterface(res, in D3D11VideoSurface.IID_ID3D11Texture2D, out IntPtr srcTex) == 0 && srcTex != IntPtr.Zero)
                        {
                            try { CopyTexture(srcTex); gotNew = true; cap++; if (info.AccumulatedFrames > 1) drop += info.AccumulatedFrames - 1; }
                            finally { Marshal.Release(srcTex); }
                        }
                    }
                    finally { Marshal.Release(res); ((delegate* unmanaged[Stdcall]<IntPtr, int>)dVtbl[14])(_dupl); }
                    capMs += (Stopwatch.GetTimestamp() - t0) * 1000.0 / Stopwatch.Frequency;
                }
                else if (hr != DXGI_ERROR_WAIT_TIMEOUT && hr < 0) { Thread.Sleep(10); continue; }

                if (_srv != IntPtr.Zero && (gotNew || resized || sw.Elapsed.TotalSeconds - lastPresent >= 0.2))
                {
                    _surface.WaitFrameLatency(16);
                    long r0 = Stopwatch.GetTimestamp();
                    _surface.PresentSrv(_srv, _texW, _texH, vsync: !_surface.AllowTearing);
                    renMs += (Stopwatch.GetTimestamp() - r0) * 1000.0 / Stopwatch.Frequency;
                    ren++; lastPresent = sw.Elapsed.TotalSeconds;
                }

                double now = sw.Elapsed.TotalSeconds, dt = now - lastReport;
                if (dt >= 0.5)
                {
                    TelemetryUpdated?.Invoke(new LoopbackTelemetry(cap / dt, ren / dt, cap > 0 ? capMs / cap : 0, ren > 0 ? renMs / ren : 0, drop, (int)_texW, (int)_texH, "BGRA8", _surface.GpuName, PresentPath));
                    cap = ren = 0; drop = 0; capMs = renMs = 0; lastReport = now;
                }
            }
            catch (Exception ex) { ErrorOccurred?.Invoke(ex.Message); Thread.Sleep(200); }
        }
    }

    private void CopyTexture(IntPtr srcTex)
    {
        if (_surface is null) return;
        D3D11VideoSurface.D3D11_TEXTURE2D_DESC desc = default;
        ((delegate* unmanaged[Stdcall]<IntPtr, D3D11VideoSurface.D3D11_TEXTURE2D_DESC*, void>)(*(IntPtr**)srcTex)[10])(srcTex, &desc);
        if (_tex == IntPtr.Zero || _texW != desc.Width || _texH != desc.Height)
        {
            if (_srv != IntPtr.Zero) { Marshal.Release(_srv); _srv = IntPtr.Zero; }
            if (_tex != IntPtr.Zero) { Marshal.Release(_tex); _tex = IntPtr.Zero; }
            (_tex, _srv) = _surface.CreateBgraTextureWithSrv(desc.Width, desc.Height, renderTarget: false);
            _texW = desc.Width; _texH = desc.Height;
        }
        if (_tex != IntPtr.Zero)
            ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, void>)(*(IntPtr**)_surface.Context)[47])(_surface.Context, _tex, srcTex);
    }
}
