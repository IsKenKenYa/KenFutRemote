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

internal static class StreamFormatting
{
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
