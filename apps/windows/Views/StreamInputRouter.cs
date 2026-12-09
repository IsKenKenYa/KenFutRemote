// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Aspect-fit mouse coordinate mapping, pointer capture, and keyboard scancode router for StreamSessionWindow.

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.Foundation;

namespace KenFutRemote.WinUI.Views;

public sealed class StreamVideoInputGrid : Grid
{
    internal void SetRemoteCursor(string shape)
    {
        var cursor = shape switch
        {
            "ibeam" => InputSystemCursorShape.IBeam,
            "pointingHand" or "hand" => InputSystemCursorShape.Hand,
            "crosshair" => InputSystemCursorShape.Cross,
            "resizeLeftRight" => InputSystemCursorShape.SizeWestEast,
            "resizeUpDown" => InputSystemCursorShape.SizeNorthSouth,
            "openHand" or "closedHand" => InputSystemCursorShape.SizeAll,
            "operationNotAllowed" => InputSystemCursorShape.UniversalNo,
            _ => InputSystemCursorShape.Arrow,
        };
        ProtectedCursor = InputSystemCursor.Create(cursor);
    }
}

public interface IStreamInputSink
{
    void SendMouseAbs(double x, double y);
    void SendMouseButton(int button, bool pressed);
    void SendMouseWheel(int x, int y);
    void SendKey(ushort scancode, bool pressed, byte modifiers);
}

internal sealed class StreamInputRouter
{
    private readonly FrameworkElement _surface;
    private readonly DevicePlatform _targetPlatform;
    private bool _leftHeld, _rightHeld, _middleHeld;
    private readonly Dictionary<ushort, ushort> _pressedKeys = new();
    private KeyboardMapping _mapping;

    public bool IsViewOnly { get; private set; }
    public int RemoteVideoWidth { get; set; } = 1920;
    public int RemoteVideoHeight { get; set; } = 1080;

    public StreamInputRouter(FrameworkElement surface, DevicePlatform targetPlatform, KeyboardMapping mapping, bool isViewOnly)
    {
        _surface = surface;
        _targetPlatform = targetPlatform;
        _mapping = mapping;
        IsViewOnly = isViewOnly;
    }

    public void SetViewOnly(bool value, IStreamInputSink? client)
    {
        if (value == IsViewOnly) return;
        if (client is not null) ReleaseAllInputs(client);
        IsViewOnly = value;
    }

    public void SetMapping(KeyboardMapping mapping, IStreamInputSink? client)
    {
        if (client is not null) ReleaseKeys(client);
        _mapping = mapping;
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

    public void OnPointerMoved(IStreamInputSink client, PointerRoutedEventArgs e)
    {
        if (IsViewOnly) return;
        bool dragging = _leftHeld || _rightHeld || _middleHeld;
        if (TryMapPointer(e.GetCurrentPoint(_surface).Position, dragging, out double nx, out double ny))
            client.SendMouseAbs(nx, ny);
    }

    public void OnPointerPressed(IStreamInputSink client, PointerRoutedEventArgs e)
    {
        if (IsViewOnly) return;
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

    public void OnPointerReleased(IStreamInputSink client, PointerRoutedEventArgs e)
    {
        if (IsViewOnly || !(_leftHeld || _rightHeld || _middleHeld)) return;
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

    public void OnPointerCaptureLost(IStreamInputSink client)
    {
        if (IsViewOnly) return;
        if (_leftHeld) { _leftHeld = false; client.SendMouseButton(0, false); }
        if (_rightHeld) { _rightHeld = false; client.SendMouseButton(1, false); }
        if (_middleHeld) { _middleHeld = false; client.SendMouseButton(2, false); }
    }

    public void OnPointerWheelChanged(IStreamInputSink client, PointerRoutedEventArgs e)
    {
        if (IsViewOnly) return;
        var props = e.GetCurrentPoint(_surface).Properties;
        if (props.IsHorizontalMouseWheel) client.SendMouseWheel(props.MouseWheelDelta, 0);
        else client.SendMouseWheel(0, props.MouseWheelDelta);
    }

    public void OnKey(IStreamInputSink client, KeyRoutedEventArgs e, bool pressed)
    {
        ushort sc = Win32KeyboardHook.ResolveSet1Scancode(
            (uint)e.Key,
            e.KeyStatus.ScanCode,
            e.KeyStatus.IsExtendedKey);
        OnKey(client, sc, pressed);
    }

    public void OnKey(IStreamInputSink client, ushort scancode, bool pressed)
    {
        if (IsViewOnly || scancode == 0) return;
        ushort mapped;
        if (pressed)
        {
            mapped = _mapping.Map(scancode, _targetPlatform);
            if (_pressedKeys.TryAdd(scancode, mapped) &&
                KeyboardMapping.Flag(mapped) != 0 &&
                _pressedKeys.Values.Count(code => code == mapped) > 1) return;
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

    /// 窗口失焦（Alt-Tab / Win 键切走）或会话关闭时主动释放所有已按下键鼠，避免远端修饰键粘住。
    public void ReleaseAllInputs(IStreamInputSink client)
    {
        OnPointerCaptureLost(client);
        _surface.ReleasePointerCaptures();
        ReleaseKeys(client);
    }

    private void ReleaseKeys(IStreamInputSink client)
    {
        foreach (ushort code in _pressedKeys.Values.Distinct())
            client.SendKey(code, false, 0);
        _pressedKeys.Clear();
    }
}
