// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Zero-dependency native Windows WASAPI low-latency audio:
// - `WasapiAudioLoopback`: captures default system playback as 48 kHz stereo PCM16 in exact 10 ms (480-frame / 960-sample) chunks.
// - `WasapiAudioPlayer`: shared-mode 48 kHz stereo PCM16 playback with bounded 60 ms jitter ring buffer + instant mute.

using System.Diagnostics;
using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Media;

internal static class WasapiCom
{
    public static readonly Guid CLSID_MMDeviceEnumerator = new("BCDE0395-E52F-467C-8E3D-C4579291692E");
    public static readonly Guid IID_IMMDeviceEnumerator = new("A95664D2-9614-4F35-A746-DE8DB63617E6");
    public static readonly Guid IID_IAudioClient = new("1CB9AD4C-DBFA-4C32-B178-C2F568A703B2");
    public static readonly Guid IID_IAudioRenderClient = new("F294ACFC-3146-4483-A7BF-ADDCA7C260E2");
    public static readonly Guid IID_IAudioCaptureClient = new("C8ADBD64-E71E-48A0-A4DE-185C395CD317");

    public const uint CLSCTX_ALL = 23;
    public const uint COINIT_MULTITHREADED = 0x0;
    public const uint EDataFlow_eRender = 0;
    public const uint ERole_eConsole = 0;
    public const uint AUDCLNT_SHAREMODE_SHARED = 0;
    public const uint AUDCLNT_STREAMFLAGS_LOOPBACK = 0x00020000;
    public const uint AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY = 0x08000000;
    public const uint AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM = 0x80000000;
    public const uint AUDCLNT_BUFFERFLAGS_SILENT = 0x00000002;
    public const ushort WAVE_FORMAT_PCM = 1;

    [StructLayout(LayoutKind.Sequential, Pack = 1)]
    public struct WAVEFORMATEX
    {
        public ushort wFormatTag;
        public ushort nChannels;
        public uint nSamplesPerSec;
        public uint nAvgBytesPerSec;
        public ushort nBlockAlign;
        public ushort wBitsPerSample;
        public ushort cbSize;
    }

    public static WAVEFORMATEX Create48kStereoPcm16() => new()
    {
        wFormatTag = WAVE_FORMAT_PCM,
        nChannels = 2,
        nSamplesPerSec = 48_000,
        nAvgBytesPerSec = 48_000 * 4,
        nBlockAlign = 4,
        wBitsPerSample = 16,
        cbSize = 0,
    };

    [DllImport("ole32.dll")] public static extern int CoInitializeEx(IntPtr pvReserved, uint dwCoInit);
    [DllImport("ole32.dll")] public static extern void CoUninitialize();
    [DllImport("ole32.dll")] public static extern int CoCreateInstance(in Guid rclsid, IntPtr pUnkOuter, uint dwClsContext, in Guid riid, out IntPtr ppv);

    public static unsafe bool TryOpenDefaultAudioClient(out IntPtr enumerator, out IntPtr device, out IntPtr audioClient)
    {
        enumerator = device = audioClient = IntPtr.Zero;
        if (CoCreateInstance(in CLSID_MMDeviceEnumerator, IntPtr.Zero, CLSCTX_ALL, in IID_IMMDeviceEnumerator, out enumerator) < 0 || enumerator == IntPtr.Zero)
            return false;

        // IMMDeviceEnumerator::GetDefaultAudioEndpoint = vtable slot 4
        var enumVtbl = *(IntPtr**)enumerator;
        IntPtr dev = IntPtr.Zero;
        if (((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, int>)enumVtbl[4])(enumerator, EDataFlow_eRender, ERole_eConsole, &dev) < 0 || dev == IntPtr.Zero)
        {
            Marshal.Release(enumerator); enumerator = IntPtr.Zero;
            return false;
        }
        device = dev;

        // IMMDevice::Activate = vtable slot 3
        var devVtbl = *(IntPtr**)device;
        Guid iidClient = IID_IAudioClient;
        IntPtr ac = IntPtr.Zero;
        if (((delegate* unmanaged[Stdcall]<IntPtr, Guid*, uint, IntPtr, IntPtr*, int>)devVtbl[3])(device, &iidClient, CLSCTX_ALL, IntPtr.Zero, &ac) < 0 || ac == IntPtr.Zero)
        {
            Marshal.Release(device); Marshal.Release(enumerator);
            device = enumerator = IntPtr.Zero;
            return false;
        }
        audioClient = ac;
        return true;
    }
}

/// <summary>
/// Host-side WASAPI Loopback capturer producing exact 10 ms (480 frames = 960 i16 samples) 48 kHz stereo PCM16 chunks.
/// </summary>
public sealed unsafe class WasapiAudioLoopback : IDisposable
{
    public const int ChunkFrames = 480; // 10 ms @ 48 kHz
    public const int ChunkSamples = ChunkFrames * 2; // 960 interleaved stereo i16 samples

    private readonly Action<uint, ulong, short[], int> _onChunk;
    private readonly Action<string>? _onLog;
    private volatile bool _running;
    private Thread? _thread;

    public WasapiAudioLoopback(Action<uint, ulong, short[], int> onChunk, Action<string>? onLog = null)
    {
        _onChunk = onChunk;
        _onLog = onLog;
    }

    public void Start()
    {
        Stop();
        _running = true;
        _thread = new Thread(CaptureLoop) { IsBackground = true, Name = "KenFutRemote.WasapiLoopback", Priority = ThreadPriority.AboveNormal };
        _thread.Start();
    }

    public void Stop()
    {
        _running = false;
        var t = _thread; _thread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread) t.Join(800);
    }

    public void Dispose() => Stop();

    private void CaptureLoop()
    {
        bool comInit = WasapiCom.CoInitializeEx(IntPtr.Zero, WasapiCom.COINIT_MULTITHREADED) >= 0;
        IntPtr enumerator = IntPtr.Zero, device = IntPtr.Zero, audioClient = IntPtr.Zero, captureClient = IntPtr.Zero;
        try
        {
            if (!WasapiCom.TryOpenDefaultAudioClient(out enumerator, out device, out audioClient))
            {
                _onLog?.Invoke("WASAPI Loopback 未找到默认音频输出设备");
                return;
            }

            var wfx = WasapiCom.Create48kStereoPcm16();
            uint flags = WasapiCom.AUDCLNT_STREAMFLAGS_LOOPBACK
                       | WasapiCom.AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                       | WasapiCom.AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

            var acVtbl = *(IntPtr**)audioClient;
            // IAudioClient::Initialize = slot 3
            int hr = ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, long, long, WasapiCom.WAVEFORMATEX*, IntPtr, int>)acVtbl[3])(
                audioClient, WasapiCom.AUDCLNT_SHAREMODE_SHARED, flags, 400_000, 0, &wfx, IntPtr.Zero);
            if (hr < 0) { _onLog?.Invoke($"WASAPI Loopback Initialize 失败: 0x{hr:X8}"); return; }

            // IAudioClient::GetService = slot 14
            Guid iidCap = WasapiCom.IID_IAudioCaptureClient;
            IntPtr cap = IntPtr.Zero;
            hr = ((delegate* unmanaged[Stdcall]<IntPtr, Guid*, IntPtr*, int>)acVtbl[14])(audioClient, &iidCap, &cap);
            if (hr < 0 || cap == IntPtr.Zero) return;
            captureClient = cap;

            // IAudioClient::Start = slot 10
            if (((delegate* unmanaged[Stdcall]<IntPtr, int>)acVtbl[10])(audioClient) < 0) return;

            var capVtbl = *(IntPtr**)captureClient;
            var getNextPkt = (delegate* unmanaged[Stdcall]<IntPtr, uint*, int>)capVtbl[5];
            var getBuffer = (delegate* unmanaged[Stdcall]<IntPtr, byte**, uint*, uint*, ulong*, ulong*, int>)capVtbl[3];
            var releaseBuffer = (delegate* unmanaged[Stdcall]<IntPtr, uint, int>)capVtbl[4];

            short[] accum = new short[ChunkSamples];
            int accumOffset = 0;
            uint seq = 0;
            int trailingSilentChunks = 0;
            var sw = Stopwatch.StartNew();

            while (_running)
            {
                uint pktFrames = 0;
                if (getNextPkt(captureClient, &pktFrames) < 0) break;
                if (pktFrames == 0) { Thread.Sleep(4); continue; }

                while (_running && pktFrames > 0)
                {
                    byte* pData = null;
                    uint framesRead = 0, bufFlags = 0;
                    ulong devPos = 0, qpcPos = 0;
                    if (getBuffer(captureClient, &pData, &framesRead, &bufFlags, &devPos, &qpcPos) < 0) break;

                    try
                    {
                        bool silent = (bufFlags & WasapiCom.AUDCLNT_BUFFERFLAGS_SILENT) != 0 || pData == null;
                        int totalSamples = (int)framesRead * 2;
                        int srcIdx = 0;
                        short* pSrc = (short*)pData;

                        while (srcIdx < totalSamples)
                        {
                            int copy = Math.Min(ChunkSamples - accumOffset, totalSamples - srcIdx);
                            if (silent) Array.Clear(accum, accumOffset, copy);
                            else
                            {
                                fixed (short* pDst = &accum[accumOffset])
                                    Buffer.MemoryCopy(pSrc + srcIdx, pDst, copy * sizeof(short), copy * sizeof(short));
                            }
                            accumOffset += copy;
                            srcIdx += copy;

                            if (accumOffset >= ChunkSamples)
                            {
                                accumOffset = 0;
                                bool hasAudio = !silent && !IsAllZero(accum);
                                if (hasAudio) trailingSilentChunks = 3;
                                if (hasAudio || trailingSilentChunks > 0)
                                {
                                    if (!hasAudio) trailingSilentChunks--;
                                    seq++;
                                    ulong ptsUs = (ulong)(sw.Elapsed.TotalMilliseconds * 1000.0);
                                    _onChunk(seq, ptsUs, accum, ChunkSamples);
                                }
                            }
                        }
                    }
                    finally { releaseBuffer(captureClient, framesRead); }

                    if (getNextPkt(captureClient, &pktFrames) < 0) break;
                }
            }

            // IAudioClient::Stop = slot 11
            ((delegate* unmanaged[Stdcall]<IntPtr, int>)acVtbl[11])(audioClient);
        }
        catch (Exception ex) { _onLog?.Invoke($"WASAPI Loopback 异常：{ex.Message}"); }
        finally
        {
            if (captureClient != IntPtr.Zero) Marshal.Release(captureClient);
            if (audioClient != IntPtr.Zero) Marshal.Release(audioClient);
            if (device != IntPtr.Zero) Marshal.Release(device);
            if (enumerator != IntPtr.Zero) Marshal.Release(enumerator);
            if (comInit) WasapiCom.CoUninitialize();
        }
    }

    private static bool IsAllZero(short[] buf)
    {
        // Check EVERY sample across both Left and Right channels so right-channel-only audio is never treated as silent.
        for (int i = 0; i < buf.Length; i++)
            if (buf[i] != 0) return false;
        return true;
    }
}

/// <summary>
/// Client-side WASAPI shared-mode 48 kHz stereo PCM16 player with bounded 60 ms low-latency jitter ring.
/// </summary>
public sealed unsafe class WasapiAudioPlayer : IDisposable
{
    private const int RingCapacitySamples = 48_000 * 2 * 60 / 1000; // 60 ms cap (5760 i16 samples)

    private readonly object _ringLock = new();
    private readonly short[] _ring = new short[RingCapacitySamples];
    private readonly Action<string>? _onError;
    private int _readPos, _writePos, _count;
    private volatile bool _running;
    private volatile bool _muted;
    private Thread? _thread;

    public bool IsMuted => _muted;
    public string? LastError { get; private set; }

    public WasapiAudioPlayer(Action<string>? onError = null) => _onError = onError;

    public void SetMuted(bool muted)
    {
        _muted = muted;
        if (muted)
        {
            lock (_ringLock) { _readPos = _writePos = _count = 0; }
        }
    }

    public void Start()
    {
        Stop();
        _running = true;
        _thread = new Thread(RenderLoop) { IsBackground = true, Name = "KenFutRemote.WasapiPlayer", Priority = ThreadPriority.AboveNormal };
        _thread.Start();
    }

    public void Stop()
    {
        _running = false;
        var t = _thread; _thread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread) t.Join(800);
        lock (_ringLock) { _readPos = _writePos = _count = 0; }
    }

    public void Dispose() => Stop();

    public void EnqueuePcm16(short* samples, int sampleCount)
    {
        if (samples == null || sampleCount <= 0 || _muted || !_running) return;
        lock (_ringLock)
        {
            if (sampleCount >= RingCapacitySamples)
            {
                samples += sampleCount - RingCapacitySamples;
                sampleCount = RingCapacitySamples;
                _readPos = _writePos = _count = 0;
            }
            int overflow = (_count + sampleCount) - RingCapacitySamples;
            if (overflow > 0)
            {
                // Drop oldest frames to keep <60 ms crisp real-time A/V sync
                overflow = (overflow + 1) & ~1;
                _readPos = (_readPos + overflow) % RingCapacitySamples;
                _count = Math.Max(0, _count - overflow);
            }
            for (int i = 0; i < sampleCount; i++)
            {
                _ring[_writePos] = samples[i];
                _writePos = (_writePos + 1) % RingCapacitySamples;
            }
            _count += sampleCount;
        }
    }

    private void RenderLoop()
    {
        bool comInit = WasapiCom.CoInitializeEx(IntPtr.Zero, WasapiCom.COINIT_MULTITHREADED) >= 0;
        IntPtr enumerator = IntPtr.Zero, device = IntPtr.Zero, audioClient = IntPtr.Zero, renderClient = IntPtr.Zero;
        try
        {
            if (!WasapiCom.TryOpenDefaultAudioClient(out enumerator, out device, out audioClient))
            {
                ReportError("WASAPI 播放启动失败：未找到默认音频输出设备");
                return;
            }

            var wfx = WasapiCom.Create48kStereoPcm16();
            uint flags = WasapiCom.AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | WasapiCom.AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            var acVtbl = *(IntPtr**)audioClient;
            int initHr = ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, long, long, WasapiCom.WAVEFORMATEX*, IntPtr, int>)acVtbl[3])(
                audioClient, WasapiCom.AUDCLNT_SHAREMODE_SHARED, flags, 600_000, 0, &wfx, IntPtr.Zero);
            if (initHr < 0) { ReportError($"WASAPI 播放 Initialize 失败: 0x{initHr:X8}"); return; }

            uint bufFrames = 0;
            if (((delegate* unmanaged[Stdcall]<IntPtr, uint*, int>)acVtbl[4])(audioClient, &bufFrames) < 0 || bufFrames == 0)
            {
                ReportError("WASAPI 播放 GetBufferSize 失败");
                return;
            }

            Guid iidRen = WasapiCom.IID_IAudioRenderClient;
            IntPtr ren = IntPtr.Zero;
            if (((delegate* unmanaged[Stdcall]<IntPtr, Guid*, IntPtr*, int>)acVtbl[14])(audioClient, &iidRen, &ren) < 0 || ren == IntPtr.Zero)
            {
                ReportError("WASAPI 播放 GetService(IAudioRenderClient) 失败");
                return;
            }
            renderClient = ren;

            int startHr = ((delegate* unmanaged[Stdcall]<IntPtr, int>)acVtbl[10])(audioClient);
            if (startHr < 0) { ReportError($"WASAPI 播放 Start 失败: 0x{startHr:X8}"); return; }

            var getPadding = (delegate* unmanaged[Stdcall]<IntPtr, uint*, int>)acVtbl[6];
            var renVtbl = *(IntPtr**)renderClient;
            var getBuffer = (delegate* unmanaged[Stdcall]<IntPtr, uint, byte**, int>)renVtbl[3];
            var releaseBuffer = (delegate* unmanaged[Stdcall]<IntPtr, uint, uint, int>)renVtbl[4];

            while (_running)
            {
                uint padding = 0;
                int padHr = getPadding(audioClient, &padding);
                if (padHr < 0) { ReportError($"WASAPI 播放设备已断开或失效: 0x{padHr:X8}"); break; }
                uint availFrames = bufFrames > padding ? bufFrames - padding : 0;
                if (availFrames < 120) { Thread.Sleep(4); continue; }

                int queuedFrames;
                lock (_ringLock) queuedFrames = _count / 2;

                if (queuedFrames == 0 || _muted)
                {
                    if (padding < 240)
                    {
                        uint silentFrames = Math.Min(availFrames, 240u);
                        byte* pOut = null;
                        if (getBuffer(renderClient, silentFrames, &pOut) >= 0 && pOut != null)
                            releaseBuffer(renderClient, silentFrames, WasapiCom.AUDCLNT_BUFFERFLAGS_SILENT);
                    }
                    Thread.Sleep(5);
                    continue;
                }

                uint framesToWrite = Math.Min(availFrames, (uint)queuedFrames);
                byte* pDstBytes = null;
                if (getBuffer(renderClient, framesToWrite, &pDstBytes) < 0 || pDstBytes == null)
                {
                    Thread.Sleep(4);
                    continue;
                }
                short* pDst = (short*)pDstBytes;
                int samplesToWrite = (int)framesToWrite * 2;
                lock (_ringLock)
                {
                    int actual = Math.Min(samplesToWrite, _count);
                    for (int i = 0; i < actual; i++)
                    {
                        pDst[i] = _ring[_readPos];
                        _readPos = (_readPos + 1) % RingCapacitySamples;
                    }
                    _count -= actual;
                    for (int i = actual; i < samplesToWrite; i++) pDst[i] = 0;
                }
                releaseBuffer(renderClient, framesToWrite, 0);
            }

            ((delegate* unmanaged[Stdcall]<IntPtr, int>)acVtbl[11])(audioClient);
        }
        catch (Exception ex) { ReportError($"WASAPI 播放异常：{ex.Message}"); }
        finally
        {
            if (renderClient != IntPtr.Zero) Marshal.Release(renderClient);
            if (audioClient != IntPtr.Zero) Marshal.Release(audioClient);
            if (device != IntPtr.Zero) Marshal.Release(device);
            if (enumerator != IntPtr.Zero) Marshal.Release(enumerator);
            if (comInit) WasapiCom.CoUninitialize();
        }
    }

    private void ReportError(string msg) { LastError = msg; _onError?.Invoke(msg); }
}
