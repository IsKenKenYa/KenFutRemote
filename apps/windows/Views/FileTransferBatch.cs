using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Views;

internal sealed class FileTransferBatch(KfrRdBridgeClient bridge, ulong session, Action updateControls)
{
    internal sealed record Item(string Name, string Source, string Target);

    private readonly List<KfrRdEvent> _earlyEvents = [];
    private TaskCompletionSource<string?>? _jobFinished;
    private bool _cancelPending;
    private bool _stopping;

    internal int? JobId { get; private set; }
    internal bool IsRunning => _jobFinished is not null || _cancelPending;
    internal bool CanCancel => JobId.HasValue && _jobFinished?.Task.IsCompleted == false && !_cancelPending;
    internal event Action<KfrRdEvent>? JobEvent;

    internal async Task RunAsync(IReadOnlyList<Item> items, bool upload, Action<Item, int> starting)
    {
        if (IsRunning) return;
        _stopping = false;
        try
        {
            for (int index = 0; index < items.Count; index++)
            {
                var item = items[index];
                var finished = new TaskCompletionSource<string?>(TaskCreationOptions.RunContinuationsAsynchronously);
                _jobFinished = finished;
                JobId = null;
                starting(item, index);
                updateControls();

                var reply = await CallAsync(upload ? "upload" : "download",
                    new { path = item.Source, to = item.Target });
                if (reply.JobId is not > 0)
                    throw new KfrRdBridgeException("连接组件未返回传输任务编号。");
                JobId = reply.JobId;
                updateControls();
                foreach (var message in _earlyEvents) ApplyEvent(message);
                _earlyEvents.Clear();
                if (await finished.Task is { } error) throw new KfrRdBridgeException(error);
                if (_stopping) throw new OperationCanceledException();
            }
        }
        finally
        {
            JobId = null;
            _jobFinished = null;
            _earlyEvents.Clear();
            updateControls();
        }
    }

    internal async Task CancelAsync()
    {
        if (!CanCancel || JobId is not { } id) return;
        var finished = _jobFinished;
        _cancelPending = _stopping = true;
        updateControls();
        try
        {
            await CallAsync("cancel", new { job_id = id });
            finished?.TrySetCanceled();
        }
        catch
        {
            _stopping = false;
            throw;
        }
        finally
        {
            _cancelPending = false;
            updateControls();
        }
    }

    internal void ConnectionLost()
    {
        _jobFinished?.TrySetResult("远端连接已断开，请重新连接后再传输。");
    }

    internal Task ConfirmOverwriteAsync(int jobId, int fileNumber, bool overwrite, bool upload) =>
        CallAsync("confirm_override", new
        {
            job_id = jobId, file_num = fileNumber, need_override = overwrite, is_upload = upload,
        });

    internal void ApplyEvent(KfrRdEvent message)
    {
        if (message.Handle != session || _jobFinished is not { } finished || finished.Task.IsCompleted || message.JobId is null ||
            message.Type is not ("fs_job_progress" or "fs_override_confirm")) return;
        if (JobId is null)
        {
            _earlyEvents.Add(message);
            return;
        }
        if (message.JobId != JobId) return;
        if (!string.IsNullOrEmpty(message.Error))
            finished.TrySetResult("传输未完成，请检查文件和目标目录权限。");
        else if (message.Done == true)
            finished.TrySetResult(null);
        else
            JobEvent?.Invoke(message);
    }

    private async Task<KfrRdFileReply> CallAsync(string operation, object parameters)
    {
        var result = await Task.Run(() => bridge.FileCall(session, operation, parameters));
        return result.Ok ? result : throw new KfrRdBridgeException("文件操作未完成，请检查连接和权限。");
    }
}
