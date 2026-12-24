using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Rendering;
using KenFutRemote.WinUI.Views;
using Xunit;

namespace KenFutRemote.WinUI.Tests;

public sealed class StreamLivenessAndFormattingTests
{
    private static KfrRdSessionStats Stats(
        double fps = 0,
        double rttMs = 0,
        double bitrateKbps = 0,
        double? actualBitrateMbps = null,
        ulong? lastPeerActivityAgeMs = null) =>
        new(
            Fps: fps,
            RttMs: rttMs,
            RouteTag: "P2P",
            Codec: "H265",
            Width: 2560,
            Height: 1440,
            BitrateKbps: bitrateKbps,
            ActualBitrateMbps: actualBitrateMbps,
            LastPeerActivityAgeMs: lastPeerActivityAgeMs);

    [Fact]
    public void StaticDesktop_WithFreshPeerReplies_StaysInteractivePastFiveSeconds()
    {
        var guard = new StreamLivenessGuard();
        guard.MarkConnected(10_000);

        for (long t = 11_000; t <= 18_000; t += 1_000)
        {
            Assert.False(guard.RecordStats(Stats(fps: 0, rttMs: 12, bitrateKbps: 0, lastPeerActivityAgeMs: 120), t));
            Assert.Equal(LivenessTransition.None, guard.Evaluate(t, enabled: true));
            Assert.False(guard.IsInputPaused);
        }
    }

    [Fact]
    public void CachedRttAlone_DoesNotDefeatFiveSecondTimeout_InStatsOrQualityEvents()
    {
        var guard = new StreamLivenessGuard();
        guard.MarkConnected(10_000);

        for (long t = 11_000; t <= 14_000; t += 1_000)
        {
            Assert.False(guard.RecordStats(Stats(fps: 0, rttMs: 15, bitrateKbps: 0, lastPeerActivityAgeMs: null), t));
            Assert.False(guard.RecordQualityEvent(new KfrRdEvent("quality", RttMs: 15, Fps: 0, BitrateKbps: 0), t));
            Assert.Equal(LivenessTransition.None, guard.Evaluate(t, enabled: true));
            Assert.False(guard.IsInputPaused);
        }

        Assert.False(guard.RecordStats(Stats(fps: 0, rttMs: 15, bitrateKbps: 0, lastPeerActivityAgeMs: null), 15_100));
        Assert.False(guard.RecordQualityEvent(new KfrRdEvent("quality", RttMs: 15, Fps: 0, BitrateKbps: 0), 15_100));
        Assert.Equal(LivenessTransition.Paused, guard.Evaluate(15_100, enabled: true));
        Assert.True(guard.IsInputPaused);
    }

    [Fact]
    public void AgingPeerActivitySnapshots_BackCalculateMonotonicallyAndStillTripAtFiveSeconds()
    {
        var guard = new StreamLivenessGuard();
        guard.MarkConnected(10_000);

        // 远端在 t=10_000 彻底断网，后续每次轮询回报递增的 last_peer_activity_age_ms。
        Assert.False(guard.RecordStats(Stats(lastPeerActivityAgeMs: 1_000), 11_000));
        Assert.Equal(LivenessTransition.None, guard.Evaluate(11_000, enabled: true));

        Assert.False(guard.RecordStats(Stats(lastPeerActivityAgeMs: 2_500), 12_500));
        Assert.Equal(LivenessTransition.None, guard.Evaluate(12_500, enabled: true));

        Assert.False(guard.RecordStats(Stats(lastPeerActivityAgeMs: 4_500), 14_500));
        Assert.Equal(LivenessTransition.None, guard.Evaluate(14_500, enabled: true));

        // 超过 5 秒阈值：age=5200 应被忽略，且不可用旧快照把活跃时刻向后推移。
        Assert.False(guard.RecordStats(Stats(lastPeerActivityAgeMs: 5_200), 15_200));
        Assert.Equal(LivenessTransition.Paused, guard.Evaluate(15_200, enabled: true));
        Assert.True(guard.IsInputPaused);
    }

    [Fact]
    public void FreshFrameOrPeerReply_ImmediatelyResumesInputFromPausedState()
    {
        var guard = new StreamLivenessGuard();
        guard.MarkConnected(10_000);
        Assert.Equal(LivenessTransition.None, guard.Evaluate(12_000, enabled: true));
        Assert.Equal(LivenessTransition.None, guard.Evaluate(14_000, enabled: true));
        Assert.Equal(LivenessTransition.Paused, guard.Evaluate(15_500, enabled: true));
        Assert.True(guard.IsInputPaused);

        // 新的远端响应立即恢复输入。
        Assert.True(guard.RecordPeerActivity(16_000, ageMs: 50));
        Assert.False(guard.IsInputPaused);

        // 再次失联后，新到达的视频帧应标记需切回主线程解除暂停。
        Assert.Equal(LivenessTransition.None, guard.Evaluate(18_500, enabled: true));
        Assert.Equal(LivenessTransition.None, guard.Evaluate(20_500, enabled: true));
        Assert.Equal(LivenessTransition.Paused, guard.Evaluate(21_200, enabled: true));
        Assert.True(guard.RecordVideoFrame(21_500));
        Assert.True(guard.ClearPaused());
        Assert.False(guard.IsInputPaused);
    }

    [Fact]
    public void SleepJump_ResetsHealthySession_WithoutFalselyResumingDeadSession()
    {
        var guard = new StreamLivenessGuard();
        guard.MarkConnected(10_000);
        Assert.Equal(LivenessTransition.None, guard.Evaluate(11_000, enabled: true));

        // 系统休眠 8 秒唤醒：健康会话重置活跃计时，不误触发暂停。
        Assert.Equal(LivenessTransition.None, guard.Evaluate(19_000, enabled: true));
        Assert.False(guard.IsInputPaused);
        Assert.Equal(LivenessTransition.None, guard.Evaluate(20_000, enabled: true));

        // 若会话在休眠前已失联，休眠唤醒后仍保持暂停，不得被假活跃时间戳自动恢复。
        Assert.Equal(LivenessTransition.None, guard.Evaluate(22_500, enabled: true));
        Assert.Equal(LivenessTransition.Paused, guard.Evaluate(24_200, enabled: true));
        Assert.True(guard.IsInputPaused);

        Assert.Equal(LivenessTransition.None, guard.Evaluate(32_000, enabled: true));
        Assert.True(guard.IsInputPaused);
        Assert.Equal(LivenessTransition.None, guard.Evaluate(32_250, enabled: true));
        Assert.True(guard.IsInputPaused);
    }

    [Fact]
    public void MinimizeAndRestore_ClearsStalePauseAndResetsLivenessWindow()
    {
        var guard = new StreamLivenessGuard();
        guard.MarkConnected(10_000);
        Assert.Equal(LivenessTransition.None, guard.Evaluate(12_500, enabled: true));
        Assert.Equal(LivenessTransition.None, guard.Evaluate(14_500, enabled: true));
        Assert.Equal(LivenessTransition.Paused, guard.Evaluate(15_200, enabled: true));

        Assert.True(guard.SetMinimized(true, 16_000));
        Assert.False(guard.IsInputPaused);
        Assert.Equal(LivenessTransition.None, guard.Evaluate(25_000, enabled: false));

        // 恢复窗口后重置 5 秒计时，立即可操作。
        Assert.False(guard.SetMinimized(false, 26_000));
        Assert.Equal(LivenessTransition.None, guard.Evaluate(26_250, enabled: true));
        Assert.False(guard.IsInputPaused);

        // 重连复位清除全部计时状态。
        guard.Reset();
        Assert.False(guard.IsInputPaused);
        Assert.Equal(LivenessTransition.None, guard.Evaluate(40_000, enabled: true));
    }

    [Fact]
    public void StreamFormatting_FormatsStageFpsBitrateTransportsAndDisplays()
    {
        Assert.Equal("收帧 120 / 解码 118 / 渲染 120 FPS", StreamFormatting.FormatFpsLabel(120, 118, 120));
        Assert.Equal("收帧 60 / 渲染 59 FPS", StreamFormatting.FormatFpsLabel(60, null, 59));
        Assert.Equal("收帧 90 / 解码 88 FPS", StreamFormatting.FormatFpsLabel(90, 88, 0));
        Assert.Equal("60 FPS", StreamFormatting.FormatFpsLabel(60, null, 0));

        Assert.Equal("USB 有线", StreamFormatting.TransportLabel("usb_wired"));
        Assert.Equal("局域网直连", StreamFormatting.TransportLabel("lan_direct"));
        Assert.Equal("虚拟网直连", StreamFormatting.TransportLabel("tailscale_vip"));
        Assert.Equal("IPv6 直连", StreamFormatting.TransportLabel("ipv6_direct"));
        Assert.Equal("UDP+FEC", StreamFormatting.TransportLabel("kfr_udp_fec"));
        Assert.Equal("UDP 中继", StreamFormatting.TransportLabel("kfr_udp_relay"));
        Assert.Equal("HTTPS 隧道中继", StreamFormatting.TransportLabel("ws_relay"));
        Assert.Equal("RustDesk 兼容", StreamFormatting.TransportLabel("rustdesk_compat"));
        Assert.Equal("等待连接", StreamFormatting.TransportLabel("  "));

        Assert.Equal("24.5 Mbps", StreamFormatting.FormatBitrate(Stats(bitrateKbps: 12_000, actualBitrateMbps: 24.5)));
        Assert.Equal("850 kbps", StreamFormatting.FormatBitrate(Stats(bitrateKbps: 850)));

        var virtualDisplay = new KfrRdDisplay(1, "Virtual", 2560, 1440, RefreshRateHz: 144, IsVirtual: true);
        Assert.Equal("屏 2 · 2560×1440 144Hz · 虚拟屏", StreamFormatting.FormatDisplayLabel(virtualDisplay));

        var healthy = new LoopbackTelemetry(120, 120, 2.0, 1.5, 0, 1920, 1080, "BGRA", "GPU", "DirectFlip");
        Assert.Equal("healthy", StreamFormatting.ClassifyLoopbackJank(healthy));
        Assert.Equal("frame_loss", StreamFormatting.ClassifyLoopbackJank(healthy with { DroppedFrames = 6 }));
        Assert.Equal("render", StreamFormatting.ClassifyLoopbackJank(healthy with { RenderMs = 9.0 }));
        Assert.Equal("capture", StreamFormatting.ClassifyLoopbackJank(healthy with { CaptureMs = 11.0 }));
    }

    [Fact]
    public void PointerGeometry_RespectsAspectFitLetterboxAndDraggingClamp()
    {
        // 1920x1080 画面嵌入 1920x1200 窗口：上下各留 60px 黑边。
        Assert.False(StreamPointerGeometry.TryMapPointer(960, 20, 1920, 1200, 1920, 1080, isDragging: false, out _, out _));
        Assert.True(StreamPointerGeometry.TryMapPointer(960, 20, 1920, 1200, 1920, 1080, isDragging: true, out double nx, out double ny));
        Assert.Equal(0.5, nx, precision: 3);
        Assert.Equal(0.0, ny, precision: 3);

        Assert.True(StreamPointerGeometry.TryMapPointer(960, 600, 1920, 1200, 1920, 1080, isDragging: false, out nx, out ny));
        Assert.Equal(0.5, nx, precision: 3);
        Assert.Equal(0.5, ny, precision: 3);

        Assert.True(StreamPointerGeometry.TryGetVideoClientRect(1920, 1200, 1920, 1080, out var rect));
        Assert.Equal(0, rect.X);
        Assert.Equal(60, rect.Y);
        Assert.Equal(1920, rect.Width);
        Assert.Equal(1080, rect.Height);
    }

    [Fact]
    public void KeyboardMappingAndPressedKeys_PreserveRightModifiersAndCleanRelease()
    {
        var smart = new KeyboardMapping(SmartMatch: true);
        // SmartMatch 控 macOS 时互换 Ctrl 与 Cmd，且保持左右键位一致。
        Assert.Equal((ushort)0xE05B, smart.Map(0x001D, DevicePlatform.Macos));
        Assert.Equal((ushort)0xE05C, smart.Map(0xE01D, DevicePlatform.Macos));
        Assert.Equal((ushort)0x001D, smart.Map(0xE05B, DevicePlatform.Macos));
        Assert.Equal((ushort)0xE01D, smart.Map(0xE05C, DevicePlatform.Macos));
        // 控 Windows 保持原键。
        Assert.Equal((ushort)0x001D, smart.Map(0x001D, DevicePlatform.Windows));
        // 右 Shift (0x0036) 与左 Shift (0x002A) 均产出 Shift 修饰位 0x01。
        Assert.Equal((byte)0x01, KeyboardMapping.Flag(0x002A));
        Assert.Equal((byte)0x01, KeyboardMapping.Flag(0x0036));

        var sink = new RecordingInputSink();
        var tracker = new StreamPressedKeys();
        tracker.Send(sink, smart, DevicePlatform.Macos, 0x0036, pressed: true);
        tracker.Send(sink, smart, DevicePlatform.Macos, 0x0035, pressed: true); // '/' -> '?'
        Assert.Equal(2, sink.Keys.Count);
        Assert.Equal(((ushort)0x0035, true, (byte)0x01), sink.Keys[1]);

        tracker.Release(sink);
        Assert.Equal(4, sink.Keys.Count);
        Assert.Contains(((ushort)0x0036, false, (byte)0x00), sink.Keys);
        Assert.Contains(((ushort)0x0035, false, (byte)0x00), sink.Keys);
    }

    private sealed class RecordingInputSink : IStreamInputSink
    {
        public List<(ushort Scancode, bool Pressed, byte Modifiers)> Keys { get; } = [];
        public void SendMouseAbs(double x, double y) { }
        public void SendMouseRel(double dx, double dy) { }
        public void SendMouseButton(int button, bool pressed) { }
        public void SendMouseWheel(int x, int y) { }
        public void SendKey(ushort scancode, bool pressed, byte modifiers) => Keys.Add((scancode, pressed, modifiers));
        public void SendText(string text) { }
        public void SendReleaseAll() { }
    }
}
