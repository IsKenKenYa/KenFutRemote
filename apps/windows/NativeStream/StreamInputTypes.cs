// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Shared stream input sink, aspect-fit coordinate geometry, key-state tracker, and session handle contract.

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Rendering;
using Windows.Graphics;

namespace KenFutRemote.WinUI.Views;

internal interface ISessionHandle
{
    Task RequestCloseAsync();
    void Activate();
}

public interface IStreamInputSink
{
    void SendMouseAbs(double x, double y);
    void SendMouseRel(double dx, double dy);
    void SendMouseButton(int button, bool pressed);
    void SendMouseWheel(int x, int y);
    void SendKey(ushort scancode, bool pressed, byte modifiers);
    void SendText(string text);
    void SendReleaseAll();
}

internal enum StreamKeyChord
{
    Sas,
    WinOrCmd,
    AltTab,
    LockScreen,
}

internal sealed class StreamPressedKeys
{
    private readonly Dictionary<ushort, ushort> _pressedKeys = [];

    public void Send(IStreamInputSink client, KeyboardMapping mapping, DevicePlatform platform, ushort scancode, bool pressed)
    {
        if (scancode == 0) return;
        ushort mapped;
        if (pressed)
        {
            if (!_pressedKeys.TryGetValue(scancode, out mapped))
            {
                mapped = mapping.Map(scancode, platform);
                bool alreadyHeld = _pressedKeys.ContainsValue(mapped);
                _pressedKeys.Add(scancode, mapped);
                if (alreadyHeld) return;
            }
        }
        else if (!_pressedKeys.Remove(scancode, out mapped) || _pressedKeys.ContainsValue(mapped))
        {
            return;
        }

        byte modifiers = 0;
        foreach (ushort held in _pressedKeys.Values)
            modifiers |= KeyboardMapping.Flag(held);
        client.SendKey(mapped, pressed, modifiers);
    }

    public void Release(IStreamInputSink client)
    {
        foreach (ushort code in _pressedKeys.Values.Distinct())
            client.SendKey(code, false, 0);
        Clear();
    }

    public void Clear() => _pressedKeys.Clear();
}

internal static class StreamPointerGeometry
{
    internal static bool TryMapPointer(
        double x, double y, double surfaceWidth, double surfaceHeight, double videoWidth, double videoHeight,
        bool isDragging, out double normX, out double normY)
    {
        normX = normY = 0;
        if (surfaceWidth <= 1 || surfaceHeight <= 1 || videoWidth <= 0 || videoHeight <= 0) return false;

        double scale = Math.Min(surfaceWidth / videoWidth, surfaceHeight / videoHeight);
        double fittedWidth = videoWidth * scale;
        double fittedHeight = videoHeight * scale;
        double rawX = (x - (surfaceWidth - fittedWidth) * 0.5) / fittedWidth;
        double rawY = (y - (surfaceHeight - fittedHeight) * 0.5) / fittedHeight;
        if (!isDragging && (rawX < 0 || rawX > 1 || rawY < 0 || rawY > 1)) return false;

        normX = Math.Clamp(rawX, 0, 1);
        normY = Math.Clamp(rawY, 0, 1);
        return true;
    }

    internal static bool TryGetVideoClientRect(
        int surfaceWidth, int surfaceHeight, uint videoWidth, uint videoHeight, out RectInt32 rect)
    {
        rect = default;
        if (surfaceWidth <= 1 || surfaceHeight <= 1 || videoWidth == 0 || videoHeight == 0) return false;
        double fit = Math.Min(surfaceWidth / (double)videoWidth, surfaceHeight / (double)videoHeight);
        double fittedWidth = videoWidth * fit;
        double fittedHeight = videoHeight * fit;
        int x = (int)Math.Ceiling((surfaceWidth - fittedWidth) * 0.5);
        int y = (int)Math.Ceiling((surfaceHeight - fittedHeight) * 0.5);
        int right = (int)Math.Floor((surfaceWidth + fittedWidth) * 0.5);
        int bottom = (int)Math.Floor((surfaceHeight + fittedHeight) * 0.5);
        rect = new RectInt32(x, y, right - x, bottom - y);
        return rect.Width > 0 && rect.Height > 0;
    }
}

internal enum LivenessTransition
{
    None,
    Paused,
    Resumed,
}

internal sealed class StreamLivenessGuard
{
    internal const long StaleThresholdMs = 5000;
    internal const long SleepJumpResetThresholdMs = 3000;

    private volatile bool _inputPaused;
    private long _lastVideoFrameTickMs;
    private long _lastPeerActivityTickMs;
    private long _lastCheckTickMs;

    internal bool IsInputPaused => _inputPaused;

    internal void Reset()
    {
        _inputPaused = false;
        Volatile.Write(ref _lastVideoFrameTickMs, 0);
        Volatile.Write(ref _lastPeerActivityTickMs, 0);
        _lastCheckTickMs = 0;
    }

    internal void MarkConnected(long nowMs)
    {
        _inputPaused = false;
        Volatile.Write(ref _lastVideoFrameTickMs, nowMs);
        Volatile.Write(ref _lastPeerActivityTickMs, nowMs);
        _lastCheckTickMs = nowMs;
    }

    internal bool RecordVideoFrame(long nowMs)
    {
        AdvanceMonotonic(ref _lastVideoFrameTickMs, nowMs);
        return _inputPaused;
    }

    internal bool ClearPaused()
    {
        if (!_inputPaused) return false;
        _inputPaused = false;
        return true;
    }

    internal bool RecordPeerActivity(long nowMs, long? ageMs = null)
    {
        long observed;
        if (ageMs is { } age)
        {
            if (age < 0 || age > StaleThresholdMs) return false;
            observed = Math.Max(1, nowMs - age);
        }
        else
        {
            observed = nowMs;
        }

        // 仅允许单调推进活跃时刻，防止周期轮询的陈旧快照反向覆盖或不断推迟 5 秒超时判定。
        AdvanceMonotonic(ref _lastPeerActivityTickMs, observed);

        if (_inputPaused &&
            nowMs - Volatile.Read(ref _lastPeerActivityTickMs) <= StaleThresholdMs)
        {
            _inputPaused = false;
            return true;
        }
        return false;
    }

    internal bool RecordStats(KfrRdSessionStats stats, long nowMs)
    {
        if (stats.LastPeerActivityAgeMs is { } peerAge)
            return RecordPeerActivity(nowMs, peerAge > (ulong)long.MaxValue ? long.MaxValue : (long)peerAge);
        if (stats.Fps > 0 || stats.BitrateKbps > 0)
            return RecordPeerActivity(nowMs);
        return false;
    }

    internal bool RecordQualityEvent(KfrRdEvent message, long nowMs)
    {
        if (message.LastPeerActivityAgeMs is { } eventPeerAge)
            return RecordPeerActivity(nowMs, eventPeerAge > (ulong)long.MaxValue ? long.MaxValue : (long)eventPeerAge);
        if ((message.Fps ?? 0) > 0 || (message.BitrateKbps ?? 0) > 0)
            return RecordPeerActivity(nowMs);
        return false;
    }

    internal bool SetMinimized(bool minimized, long nowMs)
    {
        if (minimized)
        {
            _lastCheckTickMs = 0;
            return ClearPaused();
        }

        // 从最小化恢复时重置活跃时间戳，避免刚恢复就误触发 5 秒保护。
        Volatile.Write(ref _lastVideoFrameTickMs, nowMs);
        Volatile.Write(ref _lastPeerActivityTickMs, nowMs);
        _lastCheckTickMs = nowMs;
        return ClearPaused();
    }

    internal LivenessTransition Evaluate(long nowMs, bool enabled)
    {
        if (!enabled) return LivenessTransition.None;
        if (_lastCheckTickMs > 0 && nowMs - _lastCheckTickMs > SleepJumpResetThresholdMs)
        {
            // 系统休眠唤醒或界面短暂停顿后仅在健康状态下重置活跃计时，避免误判失联或误放行已失联会话。
            if (!_inputPaused) Volatile.Write(ref _lastPeerActivityTickMs, nowMs);
            _lastCheckTickMs = nowMs;
            return LivenessTransition.None;
        }
        _lastCheckTickMs = nowMs;

        long lastAlive = Math.Max(
            Volatile.Read(ref _lastVideoFrameTickMs),
            Volatile.Read(ref _lastPeerActivityTickMs));
        if (lastAlive <= 0) return LivenessTransition.None;

        if (nowMs - lastAlive > StaleThresholdMs)
        {
            if (!_inputPaused)
            {
                _inputPaused = true;
                return LivenessTransition.Paused;
            }
            return LivenessTransition.None;
        }

        if (_inputPaused)
        {
            _inputPaused = false;
            return LivenessTransition.Resumed;
        }
        return LivenessTransition.None;
    }

    private static void AdvanceMonotonic(ref long target, long observed)
    {
        long current = Volatile.Read(ref target);
        while (observed > current)
        {
            long prior = Interlocked.CompareExchange(ref target, observed, current);
            if (prior == current) break;
            current = prior;
        }
    }
}

internal static class StreamFormatting
{
    internal static string FormatFpsLabel(double rxFps, int? decodeFps, double renderedFps) =>
        renderedFps > 0
            ? (decodeFps is int dec
                ? $"收帧 {rxFps:F0} / 解码 {dec} / 渲染 {renderedFps:F0} FPS"
                : $"收帧 {rxFps:F0} / 渲染 {renderedFps:F0} FPS")
            : (decodeFps is int decOnly
                ? $"收帧 {rxFps:F0} / 解码 {decOnly} FPS"
                : $"{rxFps:F0} FPS");

    internal static string TransportLabel(string? tagOrTier) => tagOrTier?.Trim() switch
    {
        null or "" => "等待连接",
        "usb_wired" => "USB 有线",
        "lan_direct" => "局域网直连",
        "tailscale_vip" => "虚拟网直连",
        "ipv6_direct" => "IPv6 直连",
        "kfr_udp_fec" => "UDP+FEC",
        "kfr_udp_relay" => "UDP 中继",
        "ws_relay" => "HTTPS 隧道中继",
        "rustdesk_compat" => "RustDesk 兼容",
        "P2P" or "Direct" or "p2p" => "直连",
        "Relay" or "relay" => "中继",
        var other => other,
    };

    internal static string FormatBitrate(KfrRdSessionStats stats)
    {
        double mbps = stats.ActualBitrateMbps ?? (stats.BitrateKbps / 1000.0);
        return mbps >= 1.0 ? $"{mbps:F1} Mbps" : $"{Math.Max(0, stats.BitrateKbps):F0} kbps";
    }

    internal static string FormatDisplayLabel(KfrRdDisplay display)
    {
        string kind = display.IsVirtual ? " · 虚拟屏" : "";
        string hz = display.RefreshRateHz > 0 ? $" {display.RefreshRateHz}Hz" : "";
        return $"屏 {display.Index + 1} · {display.Width}×{display.Height}{hz}{kind}";
    }

    internal static string ClassifyLoopbackJank(LoopbackTelemetry sample)
    {
        if (sample.DroppedFrames == 0 && sample.RenderMs <= 4.5 && sample.CaptureMs <= 8.0) return "healthy";
        return sample.DroppedFrames > 4 ? "frame_loss" : (sample.RenderMs > 6.5 ? "render" : "capture");
    }
}
