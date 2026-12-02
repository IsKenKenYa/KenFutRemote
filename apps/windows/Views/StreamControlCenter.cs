// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// macOS-aligned remote session "控制中心" (Control Center) MenuFlyout builder,
// remote SessionControlMsg JSON parser, and WinUI 3 native cursor shape helper.

using System.Text.Json;
using KenFutRemote.WinUI.Media;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

/// <summary>
/// Thin Grid exposing `UIElement.ProtectedCursor` so remote semantic cursor shapes render natively without flicker.
/// </summary>
public sealed class CursorSurfaceGrid : Grid
{
    public InputCursor? SurfaceCursor
    {
        get => ProtectedCursor;
        set => ProtectedCursor = value;
    }
}

internal sealed class ControlCenterState
{
    public List<RemoteDisplayInfo> Displays { get; set; } = [];
    public uint ActiveDisplayIndex { get; set; }
    public uint ActiveBitrateKbps { get; set; } = 30_000;
    public ushort ActiveTargetFps { get; set; } = 120;
    public bool RemoteAudioEnabled { get; set; } = true;
    public bool LocalAudioMuted { get; set; }
    public string? AudioError { get; set; }
    public bool AllowClipboardSync { get; set; } = true;
    public bool ClipboardSyncEnabled { get; set; } = true;
    public bool SwapCtrlCmd { get; set; }
    public bool SyncRemoteCursorShape { get; set; } = true;
    public string LastRemoteCursorShape { get; set; } = "arrow";
    public bool SupportsRemotePrivacy { get; set; }
    public bool RemotePrivacyEnabled { get; set; }
    public bool ShowTelemetryOsd { get; set; }
    public bool IsFullScreen { get; set; }
    public int CaptureWidth { get; set; }
    public int CaptureHeight { get; set; }
}

internal static class StreamControlCenter
{
    public static MenuFlyout BuildFlyout(
        ControlCenterState st,
        Action<uint?, ushort?, uint?> onReconfigure,
        Action onToggleRemoteAudio,
        Action onToggleLocalMute,
        Action onToggleClipboard,
        Action onToggleSwapCtrlCmd,
        Action onToggleCursorShape,
        Action onTogglePrivacy,
        Action onToggleOsd,
        Action onRequestKeyframe,
        Action onToggleFullScreen,
        Action onDisconnect)
    {
        var menu = new MenuFlyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedRight };

        // 1. Displays
        if (st.Displays.Count == 0)
        {
            string res = st.CaptureWidth > 0 ? $"{st.CaptureWidth}×{st.CaptureHeight}" : "主屏幕";
            menu.Items.Add(new MenuFlyoutItem { Text = $"显示屏 1（{res}）", IsEnabled = false });
        }
        else
        {
            foreach (var disp in st.Displays)
            {
                uint idx = disp.Index;
                var item = new ToggleMenuFlyoutItem { Text = disp.Label, IsChecked = idx == st.ActiveDisplayIndex };
                item.Click += (_, _) => onReconfigure(idx, null, null);
                menu.Items.Add(item);
            }
            if (st.Displays.Count > 1)
            {
                var nextItem = new MenuFlyoutItem { Text = "切换下一个屏幕" };
                nextItem.Click += (_, _) =>
                {
                    int next = ((int)st.ActiveDisplayIndex + 1) % st.Displays.Count;
                    onReconfigure(st.Displays[next].Index, null, null);
                };
                menu.Items.Add(nextItem);
            }
        }
        menu.Items.Add(new MenuFlyoutSeparator());

        // 2. 画质（码率 + 帧率）
        var qualitySub = new MenuFlyoutSubItem { Text = "画质" };
        (string Label, uint Kbps)[] bitrates =
        [
            ("自动（原画 30M）", 30_000u),
            ("极致 60M", 60_000u),
            ("原画 30M", 30_000u),
            ("超清 14M", 14_000u),
            ("高清 8M", 8_000u),
        ];
        foreach (var (label, kbps) in bitrates)
        {
            var bi = new ToggleMenuFlyoutItem { Text = label, IsChecked = st.ActiveBitrateKbps == kbps && label != "自动（原画 30M）" };
            bi.Click += (_, _) => onReconfigure(null, null, kbps);
            qualitySub.Items.Add(bi);
        }
        qualitySub.Items.Add(new MenuFlyoutSeparator());
        foreach (ushort fps in new ushort[] { 144, 120, 90, 60, 30 })
        {
            ushort f = fps;
            var fi = new ToggleMenuFlyoutItem { Text = $"{f} 帧", IsChecked = st.ActiveTargetFps == f };
            fi.Click += (_, _) => onReconfigure(null, f, null);
            qualitySub.Items.Add(fi);
        }
        menu.Items.Add(qualitySub);

        // 3. 声音
        var audioSub = new MenuFlyoutSubItem { Text = "声音" };
        if (!string.IsNullOrWhiteSpace(st.AudioError))
            audioSub.Items.Add(new MenuFlyoutItem { Text = $"⚠ {st.AudioError}", IsEnabled = false });
        var remoteAudioItem = new ToggleMenuFlyoutItem { Text = "开启远端系统声音", IsChecked = st.RemoteAudioEnabled };
        remoteAudioItem.Click += (_, _) => onToggleRemoteAudio();
        var muteItem = new ToggleMenuFlyoutItem { Text = st.LocalAudioMuted ? "取消本地静音" : "本地静音", IsChecked = st.LocalAudioMuted };
        muteItem.Click += (_, _) => onToggleLocalMute();
        audioSub.Items.Add(remoteAudioItem);
        audioSub.Items.Add(muteItem);
        menu.Items.Add(audioSub);

        // 4. 外设
        var periphSub = new MenuFlyoutSubItem { Text = "外设" };
        var clipItem = new ToggleMenuFlyoutItem
        {
            Text = st.AllowClipboardSync ? "双向剪贴板自动同步" : "双向剪贴板同步（观看模式已禁用）",
            IsChecked = st.AllowClipboardSync && st.ClipboardSyncEnabled,
            IsEnabled = st.AllowClipboardSync,
        };
        clipItem.Click += (_, _) => onToggleClipboard();
        var swapItem = new ToggleMenuFlyoutItem { Text = "Ctrl ↔ Cmd 跨平台互换", IsChecked = st.SwapCtrlCmd };
        swapItem.Click += (_, _) => onToggleSwapCtrlCmd();
        var cursorItem = new ToggleMenuFlyoutItem { Text = "智能鼠标（同步远端光标形态）", IsChecked = st.SyncRemoteCursorShape };
        cursorItem.Click += (_, _) => onToggleCursorShape();
        periphSub.Items.Add(clipItem);
        periphSub.Items.Add(swapItem);
        periphSub.Items.Add(cursorItem);
        menu.Items.Add(periphSub);

        // 5. 安全
        var secSub = new MenuFlyoutSubItem { Text = "安全" };
        var privItem = new ToggleMenuFlyoutItem
        {
            Text = !st.SupportsRemotePrivacy
                ? "被控端隐私遮罩（当前仅支持 macOS 被控端）"
                : (st.RemotePrivacyEnabled ? "关闭被控端隐私遮罩" : "开启被控端隐私遮罩"),
            IsChecked = st.SupportsRemotePrivacy && st.RemotePrivacyEnabled,
            IsEnabled = st.SupportsRemotePrivacy,
        };
        privItem.Click += (_, _) => onTogglePrivacy();
        secSub.Items.Add(privItem);
        menu.Items.Add(secSub);

        // 6. 工具
        var toolsSub = new MenuFlyoutSubItem { Text = "工具" };
        var osdItem = new ToggleMenuFlyoutItem { Text = st.ShowTelemetryOsd ? "隐藏性能 OSD" : "显示性能 OSD", IsChecked = st.ShowTelemetryOsd };
        osdItem.Click += (_, _) => onToggleOsd();
        var pliItem = new MenuFlyoutItem { Text = "立即刷新画面 (发送 PLI 关键帧)" };
        pliItem.Click += (_, _) => onRequestKeyframe();
        toolsSub.Items.Add(osdItem);
        toolsSub.Items.Add(pliItem);
        menu.Items.Add(toolsSub);

        menu.Items.Add(new MenuFlyoutSeparator());

        var fsItem = new MenuFlyoutItem { Text = st.IsFullScreen ? "退出全屏幕" : "进入全屏幕" };
        fsItem.Click += (_, _) => onToggleFullScreen();
        menu.Items.Add(fsItem);

        var exitItem = new MenuFlyoutItem { Text = "退出远控" };
        exitItem.Click += (_, _) => onDisconnect();
        menu.Items.Add(exitItem);

        return menu;
    }

    public static void HandleIncomingControlJson(
        string json,
        Action<List<RemoteDisplayInfo>, uint> onDisplayList,
        Action<string> onCursorShape,
        Action<string> onClipboardText)
    {
        try
        {
            using var doc = JsonDocument.Parse(json);
            if (!doc.RootElement.TryGetProperty("type", out var tp)) return;
            switch (tp.GetString())
            {
                case "display_list":
                    uint active = doc.RootElement.TryGetProperty("active_index", out var ai) ? ai.GetUInt32() : 0;
                    var list = new List<RemoteDisplayInfo>();
                    if (doc.RootElement.TryGetProperty("displays", out var arr) && arr.ValueKind == JsonValueKind.Array)
                    {
                        foreach (var el in arr.EnumerateArray())
                        {
                            uint idx = el.TryGetProperty("index", out var ip) ? ip.GetUInt32() : (uint)list.Count;
                            string name = el.TryGetProperty("name", out var np) ? (np.GetString() ?? $"显示器 {idx + 1}") : $"显示器 {idx + 1}";
                            uint w = el.TryGetProperty("width", out var wp) ? wp.GetUInt32() : 1920;
                            uint h = el.TryGetProperty("height", out var hp) ? hp.GetUInt32() : 1080;
                            ushort hz = el.TryGetProperty("refresh_hz", out var hzP) ? hzP.GetUInt16() : (ushort)60;
                            bool prim = el.TryGetProperty("is_primary", out var pp) && pp.GetBoolean();
                            list.Add(new RemoteDisplayInfo(idx, name, w, h, hz, prim));
                        }
                    }
                    onDisplayList(list, active);
                    break;
                case "cursor_shape":
                    if (doc.RootElement.TryGetProperty("shape", out var sp) && sp.GetString() is string shape)
                        onCursorShape(shape);
                    break;
                case "clipboard_text":
                    if (doc.RootElement.TryGetProperty("text", out var txt) && txt.GetString() is string text)
                        onClipboardText(text);
                    break;
            }
        }
        catch { }
    }

    public static InputCursor CreateCursorForShape(string shape) => InputSystemCursor.Create(shape switch
    {
        "i_beam" => InputSystemCursorShape.IBeam,
        "pointing_hand" or "open_hand" or "closed_hand" => InputSystemCursorShape.Hand,
        "crosshair" => InputSystemCursorShape.Cross,
        "resize_left_right" => InputSystemCursorShape.SizeWestEast,
        "resize_up_down" => InputSystemCursorShape.SizeNorthSouth,
        "not_allowed" => InputSystemCursorShape.UniversalNo,
        "wait" => InputSystemCursorShape.Wait,
        _ => InputSystemCursorShape.Arrow,
    });
}
