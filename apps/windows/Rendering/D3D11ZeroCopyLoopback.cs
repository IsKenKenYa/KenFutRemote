// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Zero-Copy GPU local screen loopback powered by shared `D3D11VideoSurface` + DXGI Desktop Duplication.

using System.Diagnostics;
using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Rendering;

public readonly record struct LoopbackTelemetry(
    double CaptureFps,
    double RenderFps,
    double CaptureMs,
    double RenderMs,
    uint DroppedFrames,
    int CaptureWidth,
    int CaptureHeight,
    string PixelFormat,
    string GpuName,
    string PresentPath);

public sealed unsafe class D3D11ZeroCopyLoopback : IDisposable
{
    private const int DXGI_ERROR_WAIT_TIMEOUT = unchecked((int)0x887A0027);
    private const int DXGI_ERROR_ACCESS_LOST = unchecked((int)0x887A0026);

    [StructLayout(LayoutKind.Sequential)]
    private struct DXGI_OUTDUPL_FRAME_INFO
    {
        public long LastPresentTime, LastMouseUpdateTime;
        public uint AccumulatedFrames;
        public int RectsCoalesced, ProtectedContentMaskedOut;
        public int PointerPosX, PointerPosY, PointerVisible;
        public uint TotalMetadataBufferSize, PointerShapeBufferSize;
    }

    private readonly object _lock = new();
    private D3D11VideoSurface? _surface;
    private IntPtr _duplication, _cachedTex, _cachedSrv;
    private uint _cachedW, _cachedH;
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
        uint initialWidth, uint initialHeight,
        float scaleX, float scaleY, int targetFps)
    {
        Stop();
        _targetFps = Math.Clamp(targetFps, 30, 240);
        var surface = new D3D11VideoSurface();
        surface.InitializeForSwapChainPanel(panel, initialWidth, initialHeight, scaleX, scaleY, bindPrimaryOutput: true, videoSupport: false);
        _surface = surface;
        CreateDuplication();
        StartThread();
    }

    public void StartForHwnd(IntPtr hwnd, uint initialWidth, uint initialHeight, int targetFps, bool allowTearing)
    {
        Stop();
        _targetFps = Math.Clamp(targetFps, 30, 240);
        var surface = new D3D11VideoSurface();
        surface.InitializeForHwnd(hwnd, initialWidth, initialHeight, allowTearing, bindPrimaryOutput: true);
        _surface = surface;
        CreateDuplication();
        StartThread();
    }

    public void RequestResize(uint width, uint height, float scaleX = 1.0f, float scaleY = 1.0f)
    {
        lock (_lock) _surface?.RequestResize(width, height, scaleX, scaleY);
    }

    public void UpdateTargetFps(int fps) => _targetFps = Math.Clamp(fps, 30, 240);

    public void Stop()
    {
        _running = false;
        var t = _thread;
        _thread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread) t.Join(1500);
        ReleaseAll();
    }

    public void Dispose() => Stop();

    private void StartThread()
    {
        _running = true;
        _thread = new Thread(LoopMain) { IsBackground = true, Name = "KenFutRemote.D3D11Loopback", Priority = ThreadPriority.Highest };
        _thread.Start();
    }

    private void CreateDuplication()
    {
        if (_duplication != IntPtr.Zero) { Marshal.Release(_duplication); _duplication = IntPtr.Zero; }
        if (_surface is null || _surface.Output1 == IntPtr.Zero) return;
        var outVtbl = *(IntPtr**)_surface.Output1;
        IntPtr d = IntPtr.Zero;
        int hr = ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr*, int>)outVtbl[22])(_surface.Output1, _surface.Device, &d);
        if (hr < 0 || d == IntPtr.Zero)
            throw new InvalidOperationException($"DXGI DuplicateOutput 失败: 0x{hr:X8}");
        _duplication = d;
    }

    private void LoopMain()
    {
        var sw = Stopwatch.StartNew();
        double lastReport = 0;
        double lastPresentSec = 0;
        int capFrames = 0, renFrames = 0;
        uint dropped = 0;
        double capMsAccum = 0, renMsAccum = 0;

        while (_running)
        {
            try
            {
                if (_surface is null) break;
                bool resized;
                lock (_lock) resized = _surface.ApplyPendingResize();

                if (_duplication == IntPtr.Zero)
                {
                    Thread.Sleep(60);
                    CreateDuplication();
                    continue;
                }

                var dVtbl = *(IntPtr**)_duplication;
                var acquire = (delegate* unmanaged[Stdcall]<IntPtr, uint, DXGI_OUTDUPL_FRAME_INFO*, IntPtr*, int>)dVtbl[8];
                var releaseFrame = (delegate* unmanaged[Stdcall]<IntPtr, int>)dVtbl[14];
                uint waitMs = (uint)Math.Clamp(1000 / Math.Max(30, _targetFps), 2, 16);

                DXGI_OUTDUPL_FRAME_INFO info = default;
                IntPtr res = IntPtr.Zero;
                int hr = acquire(_duplication, waitMs, &info, &res);

                if (hr == DXGI_ERROR_ACCESS_LOST)
                {
                    Marshal.Release(_duplication);
                    _duplication = IntPtr.Zero;
                    continue;
                }
                bool gotNewFrame = false;
                if (hr >= 0 && res != IntPtr.Zero)
                {
                    long t0 = Stopwatch.GetTimestamp();
                    try
                    {
                        if (Marshal.QueryInterface(res, in D3D11VideoSurface.IID_ID3D11Texture2D, out IntPtr srcTex) == 0 && srcTex != IntPtr.Zero)
                        {
                            try
                            {
                                CopyDesktopTexture(srcTex);
                                gotNewFrame = true;
                                capFrames++;
                                if (info.AccumulatedFrames > 1) dropped += info.AccumulatedFrames - 1;
                            }
                            finally { Marshal.Release(srcTex); }
                        }
                    }
                    finally
                    {
                        Marshal.Release(res);
                        releaseFrame(_duplication);
                    }
                    capMsAccum += (Stopwatch.GetTimestamp() - t0) * 1000.0 / Stopwatch.Frequency;
                }
                else if (hr != DXGI_ERROR_WAIT_TIMEOUT && hr < 0)
                {
                    Thread.Sleep(10);
                    continue;
                }

                double nowBeforePresent = sw.Elapsed.TotalSeconds;
                bool shouldPresent = gotNewFrame || resized || (nowBeforePresent - lastPresentSec) >= 0.2;
                if (_cachedSrv != IntPtr.Zero && shouldPresent)
                {
                    _surface.WaitFrameLatency(16);
                    long r0 = Stopwatch.GetTimestamp();
                    _surface.PresentSrv(_cachedSrv, _cachedW, _cachedH, vsync: !_surface.AllowTearing);
                    renMsAccum += (Stopwatch.GetTimestamp() - r0) * 1000.0 / Stopwatch.Frequency;
                    renFrames++;
                    lastPresentSec = sw.Elapsed.TotalSeconds;
                }

                double now = sw.Elapsed.TotalSeconds;
                double dt = now - lastReport;
                if (dt >= 0.5)
                {
                    TelemetryUpdated?.Invoke(new LoopbackTelemetry(
                        capFrames / dt, renFrames / dt,
                        capFrames > 0 ? capMsAccum / capFrames : 0,
                        renFrames > 0 ? renMsAccum / renFrames : 0,
                        dropped, (int)_cachedW, (int)_cachedH,
                        "BGRA8", _surface.GpuName, PresentPath));
                    capFrames = renFrames = 0; dropped = 0; capMsAccum = renMsAccum = 0; lastReport = now;
                }
            }
            catch (Exception ex)
            {
                ErrorOccurred?.Invoke(ex.Message);
                Thread.Sleep(200);
            }
        }
    }

    private void CopyDesktopTexture(IntPtr srcTex)
    {
        if (_surface is null) return;
        var texVtbl = *(IntPtr**)srcTex;
        D3D11VideoSurface.D3D11_TEXTURE2D_DESC desc = default;
        ((delegate* unmanaged[Stdcall]<IntPtr, D3D11VideoSurface.D3D11_TEXTURE2D_DESC*, void>)texVtbl[10])(srcTex, &desc);

        if (_cachedTex == IntPtr.Zero || _cachedW != desc.Width || _cachedH != desc.Height)
        {
            if (_cachedSrv != IntPtr.Zero) { Marshal.Release(_cachedSrv); _cachedSrv = IntPtr.Zero; }
            if (_cachedTex != IntPtr.Zero) { Marshal.Release(_cachedTex); _cachedTex = IntPtr.Zero; }
            (_cachedTex, _cachedSrv) = _surface.CreateBgraTextureWithSrv(desc.Width, desc.Height, renderTarget: false);
            _cachedW = desc.Width;
            _cachedH = desc.Height;
        }
        if (_cachedTex != IntPtr.Zero)
        {
            var ctxVtbl = *(IntPtr**)_surface.Context;
            ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, void>)ctxVtbl[47])(_surface.Context, _cachedTex, srcTex);
        }
    }

    private void ReleaseAll()
    {
        if (_duplication != IntPtr.Zero) { Marshal.Release(_duplication); _duplication = IntPtr.Zero; }
        if (_cachedSrv != IntPtr.Zero) { Marshal.Release(_cachedSrv); _cachedSrv = IntPtr.Zero; }
        if (_cachedTex != IntPtr.Zero) { Marshal.Release(_cachedTex); _cachedTex = IntPtr.Zero; }
        _surface?.Dispose();
        _surface = null;
    }
}
