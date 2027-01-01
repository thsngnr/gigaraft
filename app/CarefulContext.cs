// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using Microsoft.UI.Dispatching;

namespace Gigaraft;

/// <summary>
/// Continues async methods on the UI thread, like the context that WinUI provides. That one ends
/// the program without raising any event when a method fails, so nobody could say what happened.
/// </summary>
internal sealed class CarefulContext(DispatcherQueue queue) : SynchronizationContext
{
    public override void Post(SendOrPostCallback callback, object? state) => queue.TryEnqueue(() =>
    {
        try
        {
            callback(state);
        }
        catch (Exception error)
        {
            App.WriteDown(error);
            throw;
        }
    });

    public override void Send(SendOrPostCallback callback, object? state) => throw new NotSupportedException();

    public override SynchronizationContext CreateCopy() => new CarefulContext(queue);
}
