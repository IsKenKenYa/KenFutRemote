// KenFutRemote Windows Native Shell (AGPL-3.0-only)
using System.Diagnostics;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using static KenFutRemote.WinUI.Media.WasapiLoopbackAudioCapture;

namespace KenFutRemote.WinUI.Media;

internal sealed unsafe class WasapiAudioPlayback : IDisposable
{
    private const int SampleRate = (int)KfrStreamNative.AudioSampleRate;
    private const int Channels = (int)KfrStreamNative.AudioChannels;
    // 最多保留 100 ms 待播放声音；设备缓冲请求 20 ms，避免积压造成持续延迟。
    private const int QueueSamples = SampleRate * Channels / 10;
    private const long BufferDuration100Ns = 200_000;
    private const int PollIntervalMs = 5;
    private const uint StreamFlagsAutoConvertPcm = 0x80000000;
    private const uint StreamFlagsSrcDefaultQuality = 0x08000000;
    private const uint BufferFlagsSilent = 0x00000002;
    private static readonly Guid IidAudioClient = new("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2");
    private static readonly Guid IidAudioRenderClient = new("F294ACFC-3146-4483-A7BF-ADDCA7C260E2");

    [DllImport("ole32.dll")] private static extern int CoInitializeEx(IntPtr reserved, int flags);
    [DllImport("ole32.dll")] private static extern void CoUninitialize();

    [ComImport, Guid("F294ACFC-3146-4483-A7BF-ADDCA7C260E2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IAudioRenderClient
    {
        [PreserveSig] int GetBuffer(uint framesRequested, out IntPtr data);
        [PreserveSig] int ReleaseBuffer(uint framesWritten, uint flags);
    }

    private readonly Action<string> _onError;
    private readonly object _queueLock = new();
    private readonly short[] _queue = new short[QueueSamples];
    private int _readIndex;
    private int _queuedSamples;
    private readonly Thread _thread;
    private volatile bool _stopRequested;
    private bool _started;

    public WasapiAudioPlayback(Action<string> onError)
    {
        _onError = onError;
        _thread = new Thread(PlaybackThreadMain)
        {
            IsBackground = true,
            Name = "KenFutRemote.WasapiPlayback",
            Priority = ThreadPriority.AboveNormal,
        };
    }

    public bool IsStopRequested => _stopRequested;

    public void Start()
    {
        if (_stopRequested) return;
        _thread.Start();
        _started = true;
    }

    // Rust 回调中的缓冲只在本次调用内有效；复制后立即返回，不等待设备或播放线程。
    public void Enqueue(IntPtr pcm16, uint sampleCount)
    {
        if (_stopRequested || pcm16 == IntPtr.Zero || sampleCount == 0 ||
            sampleCount > int.MaxValue || sampleCount % Channels != 0) return;
        if (!Monitor.TryEnter(_queueLock)) return;
        try
        {
            if (_stopRequested) return;
            int count = Math.Min((int)sampleCount, QueueSamples);
            var input = new ReadOnlySpan<short>((short*)pcm16 + ((int)sampleCount - count), count);
            int excess = Math.Max(0, _queuedSamples + count - QueueSamples);
            _readIndex = (_readIndex + excess) % QueueSamples;
            _queuedSamples -= excess;
            int writeIndex = (_readIndex + _queuedSamples) % QueueSamples;
            int first = Math.Min(count, QueueSamples - writeIndex);
            input[..first].CopyTo(_queue.AsSpan(writeIndex, first));
            input[first..].CopyTo(_queue);
            _queuedSamples += count;
        }
        finally { Monitor.Exit(_queueLock); }
    }

    // 远端关闭通知在 Rust 工作线程中执行，只发停止请求；显式 Disconnect 再负责 Join。
    public void RequestStop() => _stopRequested = true;

    public void Dispose()
    {
        RequestStop();
        if (_started) _thread.Join();
    }

    private void PlaybackThreadMain()
    {
        try
        {
            if (_stopRequested) return;
            Check(CoInitializeEx(IntPtr.Zero, 0), "初始化播放线程 COM");
            try { RunPlayback(); }
            finally { CoUninitialize(); }
        }
        catch (Exception ex)
        {
            RequestStop();
            _onError($"系统声音播放失败：{ex.Message}");
        }
    }

    private void RunPlayback()
    {
        IMMDeviceEnumerator? enumerator = null;
        IMMDevice? device = null;
        IAudioClient? client = null;
        IAudioRenderClient? render = null;
        bool streaming = false;
        try
        {
            enumerator = (IMMDeviceEnumerator)new MmDeviceEnumeratorComObject();
            Check(enumerator.GetDefaultAudioEndpoint(0, 0, out device), "打开默认播放设备");
            if (device is null) throw new InvalidOperationException("没有默认播放设备，请检查 Windows 声音设置。");

            Guid iid = IidAudioClient;
            Check(device.Activate(ref iid, 0x17, IntPtr.Zero, out IntPtr instance), "激活播放客户端");
            try { client = (IAudioClient)Marshal.GetObjectForIUnknown(instance); }
            finally { Marshal.Release(instance); }

            var format = new WAVEFORMATEX
            {
                wFormatTag = 1,
                nChannels = Channels,
                nSamplesPerSec = SampleRate,
                wBitsPerSample = 16,
                nBlockAlign = Channels * sizeof(short),
                nAvgBytesPerSec = SampleRate * Channels * sizeof(short),
                cbSize = 0,
            };
            // 共享模式由系统音频引擎转换 PCM16 48 kHz 立体声至实际设备混音格式。
            Check(client.Initialize(0, StreamFlagsAutoConvertPcm | StreamFlagsSrcDefaultQuality,
                BufferDuration100Ns, 0, (IntPtr)(&format), IntPtr.Zero), "初始化共享模式播放流");
            Check(client.GetBufferSize(out uint bufferFrames), "读取播放缓冲长度");
            if (bufferFrames == 0) throw new InvalidOperationException("播放设备返回空缓冲。");

            Guid renderIid = IidAudioRenderClient;
            Check(client.GetService(ref renderIid, out IntPtr renderPtr), "获取 IAudioRenderClient");
            try { render = (IAudioRenderClient)Marshal.GetObjectForIUnknown(renderPtr); }
            finally { Marshal.Release(renderPtr); }

            if (_stopRequested) return;
            WriteFrames(render, bufferFrames);
            Check(client.Start(), "启动播放流");
            streaming = true;
            while (!_stopRequested)
            {
                Check(client.GetCurrentPadding(out uint padding), "读取播放缓冲剩余帧数");
                if (padding < bufferFrames) WriteFrames(render, bufferFrames - padding);
                Thread.Sleep(PollIntervalMs);
            }
        }
        finally
        {
            if (streaming && client is not null)
            {
                int hr = client.Stop();
                if (hr < 0) Trace.TraceError($"停止 WASAPI 播放失败：HRESULT 0x{hr:X8}");
            }
            ReleaseCom(render);
            ReleaseCom(client);
            ReleaseCom(device);
            ReleaseCom(enumerator);
        }
    }

    private void WriteFrames(IAudioRenderClient render, uint frames)
    {
        int sampleCount = checked((int)frames * Channels);
        Check(render.GetBuffer(frames, out IntPtr data), "获取播放缓冲");
        uint flags = BufferFlagsSilent;
        try
        {
            if (data == IntPtr.Zero) throw new InvalidOperationException("播放设备返回空数据地址。");
            var output = new Span<short>((void*)data, sampleCount);
            int copied;
            lock (_queueLock)
            {
                copied = Math.Min(sampleCount, _queuedSamples);
                if (copied > 0)
                {
                    int first = Math.Min(copied, QueueSamples - _readIndex);
                    _queue.AsSpan(_readIndex, first).CopyTo(output);
                    _queue.AsSpan(0, copied - first).CopyTo(output[first..]);
                    _readIndex = (_readIndex + copied) % QueueSamples;
                    _queuedSamples -= copied;
                }
            }
            if (copied > 0)
            {
                output[copied..].Clear();
                flags = 0;
            }
        }
        finally { Check(render.ReleaseBuffer(frames, flags), "提交播放缓冲"); }
    }

    private static void Check(int hr, string operation)
    {
        if (hr < 0) throw new COMException($"{operation}失败（HRESULT 0x{hr:X8}）", hr);
    }
}
