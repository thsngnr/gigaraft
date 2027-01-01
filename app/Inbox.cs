// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
namespace Gigaraft;

/// <summary>
/// Keeps what other starts of the program send until the window exists. Windows delivers it only
/// once, and already while this start is still loading.
/// </summary>
internal sealed class Inbox
{
    private readonly Lock gate = new();
    private readonly Queue<Incoming?> early = new();
    private Action<Incoming?>? reader;

    /// <param name="incoming">Null if the program was started without a link.</param>
    public void Add(Incoming? incoming)
    {
        lock (gate)
        {
            if (reader is null)
            {
                early.Enqueue(incoming);
            }
            else
            {
                reader(incoming);
            }
        }
    }

    public void Open(Action<Incoming?> reader)
    {
        lock (gate)
        {
            while (early.TryDequeue(out var incoming))
            {
                reader(incoming);
            }

            this.reader = reader;
        }
    }
}
