using System.Text;
using System.Threading.Channels;
using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Views;

internal sealed class RustDeskInput : IStreamInputSink
{
    private const int MaxTextBytes = 1024;
    private readonly Channel<(object Payload, bool Release)> _events =
        Channel.CreateUnbounded<(object, bool)>(new() { SingleReader = true });
    private readonly Task _worker;
    private volatile bool _discardActions;

    internal RustDeskInput(KfrRdBridgeClient bridge, ulong handle, Action<string> onError)
    {
        _worker = Task.Run(async () =>
        {
            bool reported = false;
            await foreach (var (payload, release) in _events.Reader.ReadAllAsync())
            {
                if (_discardActions && !release) continue;
                try { bridge.SendInput(handle, payload); reported = false; }
                catch (KfrRdBridgeException error)
                {
                    if (!reported) onError(error.Message);
                    reported = true;
                }
            }
        });
    }

    internal Task StopAsync()
    {
        _events.Writer.TryComplete();
        return _worker;
    }

    internal void DiscardPendingActions() => _discardActions = true;

    public void SendMouseAbs(double x, double y) => _events.Writer.TryWrite((new { type = "mouse_move", x, y }, false));
    public void SendMouseButton(int button, bool pressed) => _events.Writer.TryWrite((new { type = "mouse_button", button, pressed }, !pressed));
    public void SendMouseWheel(int x, int y) => _events.Writer.TryWrite((new { type = "mouse_wheel", x, y }, false));
    public void SendKey(ushort scancode, bool pressed, byte modifiers) =>
        _events.Writer.TryWrite((new { type = "key", scancode, pressed, modifiers }, !pressed));

    public void SendText(string text)
    {
        if (text.Length == 0) return;
        if (Encoding.UTF8.GetByteCount(text) <= MaxTextBytes)
        {
            QueueText(text);
            return;
        }

        var chunk = new StringBuilder(MaxTextBytes);
        int bytes = 0;
        Span<char> utf16 = stackalloc char[2];
        foreach (var rune in text.EnumerateRunes())
        {
            if (bytes + rune.Utf8SequenceLength > MaxTextBytes)
            {
                QueueText(chunk.ToString());
                chunk.Clear();
                bytes = 0;
            }
            chunk.Append(utf16[..rune.EncodeToUtf16(utf16)]);
            bytes += rune.Utf8SequenceLength;
        }
        if (chunk.Length > 0) QueueText(chunk.ToString());
    }

    private void QueueText(string text) => _events.Writer.TryWrite((new { type = "text", text }, false));
}
