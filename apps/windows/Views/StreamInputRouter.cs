// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Aspect-fit mouse coordinate mapping, pointer capture, and keyboard scancode router for StreamSessionWindow.

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Media;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;
using Windows.Foundation;
using Windows.System;
using Windows.UI.Core;

namespace KenFutRemote.WinUI.Views;

internal sealed class StreamInputRouter
{
    private readonly FrameworkElement _surface;
    private readonly DevicePlatform _targetPlatform;
    private bool _leftHeld, _rightHeld, _middleHeld;
    private readonly Dictionary<ushort, byte> _pressedKeys = new();

    public int RemoteVideoWidth { get; set; } = 1920;
    public int RemoteVideoHeight { get; set; } = 1080;

    public StreamInputRouter(FrameworkElement surface, DevicePlatform targetPlatform)
    {
        _surface = surface;
        _targetPlatform = targetPlatform;
    }

    private bool TryMapPointer(Point pt, bool isDragging, out double normX, out double normY)
    {
        normX = normY = 0;
        double surfW = _surface.ActualWidth, surfH = _surface.ActualHeight;
        if (surfW <= 1 || surfH <= 1) return false;

        double srcAspect = (double)Math.Max(1, RemoteVideoWidth) / Math.Max(1, RemoteVideoHeight);
        double dstAspect = surfW / surfH;
        double vidW, vidH, vidLeft, vidTop;
        if (dstAspect > srcAspect)
        {
            vidH = surfH; vidW = surfH * srcAspect; vidLeft = (surfW - vidW) * 0.5; vidTop = 0;
        }
        else
        {
            vidW = surfW; vidH = surfW / srcAspect; vidLeft = 0; vidTop = (surfH - vidH) * 0.5;
        }

        double rawX = (pt.X - vidLeft) / vidW;
        double rawY = (pt.Y - vidTop) / vidH;
        if (!isDragging && (rawX < 0 || rawX > 1 || rawY < 0 || rawY > 1)) return false;

        double margin = isDragging ? 0.004 : 0.0;
        normX = Math.Clamp(rawX, margin, 1.0 - margin);
        normY = Math.Clamp(rawY, margin, 1.0 - margin);
        return true;
    }

    public void OnPointerMoved(WindowsRemoteMediaClient client, PointerRoutedEventArgs e)
    {
        bool dragging = _leftHeld || _rightHeld || _middleHeld;
        if (TryMapPointer(e.GetCurrentPoint(_surface).Position, dragging, out double nx, out double ny))
            client.SendMouseAbs(nx, ny);
    }

    public void OnPointerPressed(WindowsRemoteMediaClient client, PointerRoutedEventArgs e)
    {
        _surface.Focus(FocusState.Pointer);
        var pt = e.GetCurrentPoint(_surface);
        if (!TryMapPointer(pt.Position, isDragging: false, out double nx, out double ny)) return;

        client.SendMouseAbs(nx, ny);
        _surface.CapturePointer(e.Pointer);
        var props = pt.Properties;
        if (props.IsLeftButtonPressed && !_leftHeld) { _leftHeld = true; client.SendMouseButton(0, true); }
        if (props.IsRightButtonPressed && !_rightHeld) { _rightHeld = true; client.SendMouseButton(1, true); }
        if (props.IsMiddleButtonPressed && !_middleHeld) { _middleHeld = true; client.SendMouseButton(2, true); }
    }

    public void OnPointerReleased(WindowsRemoteMediaClient client, PointerRoutedEventArgs e)
    {
        var pt = e.GetCurrentPoint(_surface);
        if (TryMapPointer(pt.Position, isDragging: true, out double nx, out double ny))
            client.SendMouseAbs(nx, ny);

        switch (pt.Properties.PointerUpdateKind)
        {
            case PointerUpdateKind.LeftButtonReleased when _leftHeld:
                _leftHeld = false; client.SendMouseButton(0, false); break;
            case PointerUpdateKind.RightButtonReleased when _rightHeld:
                _rightHeld = false; client.SendMouseButton(1, false); break;
            case PointerUpdateKind.MiddleButtonReleased when _middleHeld:
                _middleHeld = false; client.SendMouseButton(2, false); break;
        }
        if (!_leftHeld && !_rightHeld && !_middleHeld) _surface.ReleasePointerCapture(e.Pointer);
    }

    public void OnPointerCaptureLost(WindowsRemoteMediaClient client)
    {
        if (_leftHeld) { _leftHeld = false; client.SendMouseButton(0, false); }
        if (_rightHeld) { _rightHeld = false; client.SendMouseButton(1, false); }
        if (_middleHeld) { _middleHeld = false; client.SendMouseButton(2, false); }
    }

    public void OnPointerWheelChanged(WindowsRemoteMediaClient client, PointerRoutedEventArgs e)
    {
        var props = e.GetCurrentPoint(_surface).Properties;
        if (props.IsHorizontalMouseWheel) client.SendMouseWheel(props.MouseWheelDelta, 0);
        else client.SendMouseWheel(0, props.MouseWheelDelta);
    }

    public void OnKey(WindowsRemoteMediaClient client, KeyRoutedEventArgs e, bool pressed)
    {
        ushort sc = Win32KeyboardHook.ResolveSet1Scancode(
            (uint)e.Key,
            e.KeyStatus.ScanCode,
            e.KeyStatus.IsExtendedKey);
        if (sc == 0) return;
        byte mods = 0;
        if (IsDown(VirtualKey.Shift)) mods |= 0x01;
        if (IsDown(VirtualKey.Control)) mods |= 0x02;
        if (IsDown(VirtualKey.Menu)) mods |= 0x04;
        if (IsDown(VirtualKey.LeftWindows) || IsDown(VirtualKey.RightWindows)) mods |= 0x08;
        if (_targetPlatform == DevicePlatform.Macos) mods |= 0x10;
        if (pressed) _pressedKeys[sc] = mods;
        else _pressedKeys.Remove(sc);
        client.SendKey(sc, pressed, mods);
    }

    /// 窗口失焦（Alt-Tab / Win 键切走）或会话关闭时主动释放所有已按下键鼠，避免远端修饰键粘住。
    public void ReleaseAllInputs(WindowsRemoteMediaClient client)
    {
        OnPointerCaptureLost(client);
        if (_pressedKeys.Count == 0) return;
        foreach (var (sc, mods) in _pressedKeys.ToArray())
        {
            client.SendKey(sc, false, mods);
        }
        _pressedKeys.Clear();
    }

    private static bool IsDown(VirtualKey key) =>
        (InputKeyboardSource.GetKeyStateForCurrentThread(key) & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
}
