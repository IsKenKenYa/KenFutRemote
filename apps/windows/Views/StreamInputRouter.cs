// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Aspect-fit mouse coordinate mapping, pointer capture, and keyboard scancode router for StreamSessionWindow.

using KenFutRemote.WinUI.Models;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.Foundation;

namespace KenFutRemote.WinUI.Views;

public sealed class StreamVideoInputGrid : Grid
{
    private string? _cursorShape;
    private InputSystemCursor? _systemCursor;
    private bool _cursorVisible = true;

    internal void SetRemoteCursor(string shape, bool visible)
    {
        if (_cursorShape == shape && _cursorVisible == visible) return;
        if (_cursorShape != shape)
        {
            _systemCursor = InputSystemCursor.Create(ToSystemCursorShape(shape));
            _cursorShape = shape;
        }
        _cursorVisible = visible;
        ProtectedCursor = visible ? _systemCursor : null!;
    }

    private static InputSystemCursorShape ToSystemCursorShape(string shape) =>
        shape switch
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

internal sealed class StreamInputRouter
{
    private readonly FrameworkElement _surface;
    private readonly DevicePlatform _targetPlatform;
    private int _heldButtons;
    private readonly StreamPressedKeys _pressedKeys = new();
    private KeyboardMapping _mapping;

    public bool IsViewOnly { get; private set; }
    public bool RelativeMouseLocked { get; set; }
    public int RemoteVideoWidth { get; set; }
    public int RemoteVideoHeight { get; set; }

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
        bool mapped = TryMapPointer(pt.X, pt.Y, _surface.ActualWidth, _surface.ActualHeight,
            RemoteVideoWidth, RemoteVideoHeight, isDragging, out normX, out normY);
        if (mapped && isDragging)
        {
            const double dragMargin = 0.004;
            normX = Math.Clamp(normX, dragMargin, 1 - dragMargin);
            normY = Math.Clamp(normY, dragMargin, 1 - dragMargin);
        }
        return mapped;
    }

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

    public void OnPointerMoved(IStreamInputSink client, PointerRoutedEventArgs e)
    {
        if (IsViewOnly) return;
        var point = e.GetCurrentPoint(_surface);
        bool withinVideo = RelativeMouseLocked;
        if (!RelativeMouseLocked && TryMapPointer(point.Position, _heldButtons != 0, out double nx, out double ny))
        {
            client.SendMouseAbs(nx, ny);
            withinVideo = true;
        }
        // WinUI 将组合按键的中间变化送到 PointerMoved。
        if ((withinVideo || _heldButtons != 0) &&
            point.Properties.PointerUpdateKind != PointerUpdateKind.Other)
            UpdatePointerButtons(client, e, point.Properties);
    }

    public void OnPointerPressed(IStreamInputSink client, PointerRoutedEventArgs e)
    {
        if (IsViewOnly) return;
        var pt = e.GetCurrentPoint(_surface);
        if (!RelativeMouseLocked)
        {
            if (!TryMapPointer(pt.Position, isDragging: false, out double nx, out double ny)) return;
            client.SendMouseAbs(nx, ny);
        }
        UpdatePointerButtons(client, e, pt.Properties);
    }

    public void OnPointerReleased(IStreamInputSink client, PointerRoutedEventArgs e)
    {
        if (IsViewOnly || _heldButtons == 0) return;
        var pt = e.GetCurrentPoint(_surface);
        if (!RelativeMouseLocked && TryMapPointer(pt.Position, isDragging: true, out double nx, out double ny))
            client.SendMouseAbs(nx, ny);
        UpdatePointerButtons(client, e, pt.Properties);
    }

    private void UpdatePointerButtons(IStreamInputSink client, PointerRoutedEventArgs e, PointerPointProperties properties)
    {
        int buttons = (properties.IsLeftButtonPressed ? 1 : 0) |
            (properties.IsRightButtonPressed ? 2 : 0) | (properties.IsMiddleButtonPressed ? 4 : 0) |
            (properties.IsXButton1Pressed ? 8 : 0) | (properties.IsXButton2Pressed ? 16 : 0);
        if (buttons == _heldButtons) return;
        if (_heldButtons == 0 && buttons != 0 && !_surface.CapturePointer(e.Pointer)) return;
        int changed = buttons ^ _heldButtons;
        _heldButtons = buttons;
        for (int button = 0; button < 5; button++)
        {
            int mask = 1 << button;
            if ((changed & mask) != 0) client.SendMouseButton(button, (buttons & mask) != 0);
        }
        if (buttons == 0) _surface.ReleasePointerCapture(e.Pointer);
        e.Handled = true;
    }

    public void OnPointerCaptureLost(IStreamInputSink client)
    {
        int held = _heldButtons;
        _heldButtons = 0;
        for (int button = 0; button < 5; button++)
            if ((held & (1 << button)) != 0) client.SendMouseButton(button, false);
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
        if (!IsViewOnly) _pressedKeys.Send(client, _mapping, _targetPlatform, scancode, pressed);
    }

    public void ReleaseAllInputs(IStreamInputSink client)
    {
        _heldButtons = 0;
        _pressedKeys.Clear();
        _surface.ReleasePointerCaptures();
        client.SendReleaseAll();
    }

    public void ReleaseKeys(IStreamInputSink client) => _pressedKeys.Release(client);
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
