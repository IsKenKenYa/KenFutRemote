using System.Text;
using System.Threading.Channels;
using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Views;

internal sealed class RustDeskInput : IStreamInputSink
{
    private const int MaxTextBytes = 1024;
    private const int Capacity = 512;
    private readonly object _queueLock = new();
    private List<QueuedInput> _pending = new(Capacity);
    private readonly Channel<bool> _wake = Channel.CreateBounded<bool>(
        new BoundedChannelOptions(1) { SingleReader = true, FullMode = BoundedChannelFullMode.DropWrite });
    private readonly Task _worker;
    private volatile bool _discardActions;
    private bool _stopping;
    private bool _overflowed;

    private readonly record struct QueuedInput(KfrRdInputEvent Event, string? Text = null)
    {
        public bool IsMove => Text is null &&
            Event.Kind is (uint)KfrRdInputEventKind.MouseMoveAbs or (uint)KfrRdInputEventKind.MouseMoveRel;
        public bool IsRelease => Text is null &&
            (Event.Kind == (uint)KfrRdInputEventKind.ReleaseAll ||
                (Event.Kind is (uint)KfrRdInputEventKind.Key or (uint)KfrRdInputEventKind.MouseButton &&
                 (Event.Flags & 1) == 0));
    }

    internal RustDeskInput(KfrRdBridgeClient bridge, ulong handle, Action<string> onError)
    {
        _worker = Task.Run(async () =>
        {
            var queued = new List<QueuedInput>(Capacity);
            var batch = new KfrRdInputEvent[Capacity];
            bool reported = false;
            bool overflowReported = false;
            await foreach (bool _ in _wake.Reader.ReadAllAsync())
            {
                bool overflowed;
                lock (_queueLock)
                {
                    (_pending, queued) = (queued, _pending);
                    overflowed = _overflowed;
                }
                if (overflowed && !overflowReported)
                {
                    onError("输入队列已满，请重新连接以恢复控制。");
                    overflowReported = true;
                }
                int count = 0;
                foreach (var item in queued)
                {
                    if (_discardActions && !item.IsRelease) continue;
                    if (item.Text is { } text)
                    {
                        SendBatch(count);
                        count = 0;
                        if (!_discardActions) SendTextChunk(text);
                    }
                    else if (item.Event.Kind == (uint)KfrRdInputEventKind.ReleaseAll)
                    {
                        // 较早的输入可能被拒绝，独立发送释放操作。
                        SendBatch(count);
                        batch[0] = item.Event;
                        SendBatch(1);
                        count = 0;
                    }
                    else
                    {
                        AppendInput(batch, ref count, item.Event);
                    }
                }
                SendBatch(count);
                queued.Clear();
            }

            void SendBatch(int count)
            {
                if (count == 0) return;
                if (_discardActions)
                {
                    int kept = 0;
                    for (int i = 0; i < count; i++)
                        if (new QueuedInput(batch[i]).IsRelease) batch[kept++] = batch[i];
                    count = kept;
                }
                if (count == 0) return;
                try { bridge.SendInputEvents(handle, batch.AsSpan(0, count)); reported = false; }
                catch (KfrRdBridgeException error) { ReportError(error); }
            }

            void SendTextChunk(string text)
            {
                try { bridge.SendInput(handle, new { type = "text", text }); reported = false; }
                catch (KfrRdBridgeException error) { ReportError(error); }
            }

            void ReportError(KfrRdBridgeException error)
            {
                if (!reported) onError(error.Message);
                reported = true;
            }
        });
    }

    internal Task StopAsync()
    {
        lock (_queueLock)
        {
            _stopping = true;
            _wake.Writer.TryComplete();
        }
        return _worker;
    }

    internal void DiscardPendingActions() => _discardActions = true;

    public void SendMouseAbs(double x, double y) => Queue(KfrRdInputEventKind.MouseMoveAbs, a: x, b: y);
    public void SendMouseRel(double dx, double dy) => Queue(KfrRdInputEventKind.MouseMoveRel, a: dx, b: dy);
    public void SendMouseButton(int button, bool pressed) =>
        Queue(KfrRdInputEventKind.MouseButton, (uint)button, pressed ? 1u : 0u);
    public void SendMouseWheel(int x, int y) => Queue(KfrRdInputEventKind.MouseWheel,
        a: x / KfrRdBridgeNative.WindowsWheelDeltaPerStep, b: y / KfrRdBridgeNative.WindowsWheelDeltaPerStep);
    public void SendKey(ushort scancode, bool pressed, byte modifiers) =>
        Queue(KfrRdInputEventKind.Key, scancode, (pressed ? 1u : 0u) | ((uint)(modifiers & 0x0F) << 8));
    public void SendReleaseAll() => Queue(KfrRdInputEventKind.ReleaseAll);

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

    private void QueueText(string text) => Enqueue(new QueuedInput(default, text));

    private void Queue(KfrRdInputEventKind kind, uint code = 0, uint flags = 0, double a = 0, double b = 0) =>
        Enqueue(new QueuedInput(new KfrRdInputEvent { Kind = (uint)kind, Code = code, Flags = flags, A = a, B = b }));

    private void Enqueue(QueuedInput input)
    {
        lock (_queueLock)
        {
            if (_stopping || _overflowed || (_discardActions && !input.IsRelease)) return;
            if (input.IsMove && _pending.Count > 0 && _pending[^1].IsMove &&
                _pending[^1].Event.Kind == input.Event.Kind)
            {
                var movement = input.Event;
                if (movement.Kind == (uint)KfrRdInputEventKind.MouseMoveRel)
                {
                    movement.A += _pending[^1].Event.A;
                    movement.B += _pending[^1].Event.B;
                }
                _pending[^1] = new QueuedInput(movement);
                return;
            }
            if (_pending.Count == Capacity)
            {
                // 保留点击前的坐标与按键顺序。无法继续排队时释放已发送的输入。
                _overflowed = _discardActions = true;
                _pending.Clear();
                input = new QueuedInput(new KfrRdInputEvent { Kind = (uint)KfrRdInputEventKind.ReleaseAll });
            }
            _pending.Add(input);
            _wake.Writer.TryWrite(true);
        }
    }

    private static void AppendInput(KfrRdInputEvent[] batch, ref int count, KfrRdInputEvent input)
    {
        if (count > 0 && batch[count - 1].Kind == input.Kind)
        {
            if (input.Kind == (uint)KfrRdInputEventKind.MouseMoveAbs)
            {
                batch[count - 1] = input;
                return;
            }
            if (input.Kind == (uint)KfrRdInputEventKind.MouseMoveRel ||
                (input.Kind == (uint)KfrRdInputEventKind.MouseWheel &&
                Math.Abs(batch[count - 1].A + input.A) < KfrRdBridgeNative.WindowsWheelDeltaPerStep &&
                Math.Abs(batch[count - 1].B + input.B) < KfrRdBridgeNative.WindowsWheelDeltaPerStep))
            {
                batch[count - 1].A += input.A;
                batch[count - 1].B += input.B;
                return;
            }
        }
        batch[count++] = input;
    }
}
