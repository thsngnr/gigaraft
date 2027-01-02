// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Diagnostics;
using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Gigaraft;

/// <summary>A download as the engine describes it.</summary>
/// <param name="Kept">What was already there when an interrupted download went on.</param>
/// <param name="Checked">Percent of the file compared with its checksum, while that happens.</param>
/// <param name="StartsAt">The queue waits for this time of day, in minutes after midnight.</param>
/// <param name="CanSwitch">Another site may have the same content.</param>
/// <param name="Verifiable">The site published checksums for all files.</param>
public sealed record DownloadState(
    long Id,
    string Name,
    string Site,
    string Status,
    string? Error,
    string? Detail,
    string Folder,
    string? Path,
    long? Total,
    long Downloaded,
    long Speed,
    bool Resumable,
    int Files,
    int FilesDone,
    long? Kept,
    int? Checked,
    int? StartsAt,
    bool CanSwitch,
    bool Verifiable);

/// <summary>One file of a download.</summary>
/// <param name="Gone">It was finished, but is no longer in its folder.</param>
public sealed record FileState(string Name, string Status, long? Total, long Downloaded, bool Gone);

/// <summary>How many files of a finished download are no longer in their folder.</summary>
public sealed record GoneFiles(long Download, int Files);

/// <summary>The engine refused a request, or cannot be reached.</summary>
public sealed class EngineException(string kind, string detail) : Exception(detail)
{
    public const string Disconnected = "disconnected";

    public string Kind { get; } = kind;
}

/// <summary>
/// Talks to the engine, which runs as a separate process, and starts it when needed.
/// Use it from the UI thread only; the events arrive there too.
/// </summary>
public sealed class EngineClient
{
    private const int Protocol = 15;

    /// <summary>Every request is answered within moments, except on a very busy disk.</summary>
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(20);

    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web);

    private readonly Dictionary<long, TaskCompletionSource<JsonNode?>> pending = [];
    private StreamWriter? writer;
    private Task writing = Task.CompletedTask;
    private long lastRequest;
    private bool connected;
    private bool leaving;

    /// <summary>The bool is true when the list is complete and replaces everything known before.</summary>
    public event Action<IReadOnlyList<DownloadState>, IReadOnlyList<long>, bool>? Updated;

    /// <summary>
    /// Whether the computer turns off after the last download, and the seconds left once that has ended.
    /// </summary>
    public event Action<bool, int?>? EndingChanged;

    /// <summary>The user has stopped everything from the icon next to the clock.</summary>
    public event Action? Left;

    /// <summary>Null when connected, otherwise the reason why not.</summary>
    public event Action<string?>? ConnectionChanged;

    /// <summary>Keeps the connection alive until <see cref="QuitAsync"/>.</summary>
    public async Task RunAsync()
    {
        while (!leaving)
        {
            var reason = EngineException.Disconnected;
            try
            {
                await using var pipe = await ConnectAsync();
                await TalkAsync(pipe);
            }
            catch (EngineException error)
            {
                reason = error.Kind;
            }
            catch (Exception error)
            {
                // Whatever it was, a new connection is the only cure.
                Debug.WriteLine(error);
            }

            writer = null;
            connected = false;
            foreach (var waiting in pending.Values)
            {
                waiting.TrySetException(new EngineException(EngineException.Disconnected, "the connection was lost"));
            }

            pending.Clear();
            if (!leaving)
            {
                ConnectionChanged?.Invoke(reason);
                await Task.Delay(1000);
            }
        }
    }

    /// <param name="patience">For requests that wait for a site on the internet.</param>
    public async Task<JsonNode?> SendAsync(string action, JsonObject? request = null, TimeSpan? patience = null)
    {
        if (writer is null)
        {
            throw new EngineException(EngineException.Disconnected, "not connected");
        }

        request ??= [];
        var id = ++lastRequest;
        request["id"] = id;
        request["action"] = action;
        var reply = new TaskCompletionSource<JsonNode?>(TaskCreationOptions.RunContinuationsAsynchronously);
        pending[id] = reply;
        writing = WriteAsync(writing, writer, request.ToJsonString());
        try
        {
            return await reply.Task.WaitAsync(patience ?? Patience);
        }
        catch (TimeoutException)
        {
            pending.Remove(id);
            throw new EngineException(EngineException.Disconnected, "no answer");
        }
    }

    /// <summary>Stops all downloads and the engine. The next start continues them.</summary>
    /// <returns>False if the engine may still be downloading.</returns>
    public async Task<bool> QuitAsync()
    {
        // It may be starting again at this moment, and would then continue the downloads.
        for (var waited = 0; !connected && waited < 100; waited++)
        {
            await Task.Delay(100);
        }

        if (!connected)
        {
            return false;
        }

        leaving = true;
        try
        {
            await SendAsync("quit");
        }
        catch (EngineException) when (!connected)
        {
            // The engine ended before its answer arrived.
        }
        catch (EngineException)
        {
            leaving = false;
        }

        return leaving;
    }

    private static async Task<NamedPipeClientStream> ConnectAsync()
    {
        var started = false;
        var patience = Stopwatch.StartNew();
        while (true)
        {
            var pipe = new NamedPipeClientStream(
                ".", Settings.PipeName, PipeDirection.InOut, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
            try
            {
                await pipe.ConnectAsync(200);
                return pipe;
            }
            catch (TimeoutException) when (patience.Elapsed < TimeSpan.FromSeconds(10))
            {
                await pipe.DisposeAsync();
            }
            catch
            {
                await pipe.DisposeAsync();
                throw;
            }

            if (!started)
            {
                started = true;
                var service = new ProcessStartInfo(Path.Combine(AppContext.BaseDirectory, "gigaraft-service.exe"))
                {
                    UseShellExecute = false,
                    WorkingDirectory = AppContext.BaseDirectory,
                };
                foreach (var argument in (string[])["--pipe", Settings.PipeName, "--data", Settings.DataFolder])
                {
                    service.ArgumentList.Add(argument);
                }

                Process.Start(service)?.Dispose();
            }
        }
    }

    private async Task TalkAsync(NamedPipeClientStream pipe)
    {
        using var reader = new StreamReader(pipe, Encoding.UTF8, false, 4096, leaveOpen: true);
        writer = new StreamWriter(pipe, new UTF8Encoding(false), 4096, leaveOpen: true) { AutoFlush = true };
        writing = Task.CompletedTask;
        var hello = SendAsync("hello", new() { ["protocol"] = Protocol });
        var greeting = lastRequest;
        // Without an answer to this, closing the pipe ends the wait below and starts a new attempt.
        _ = hello.ContinueWith(
            _ => pipe.Dispose(),
            CancellationToken.None,
            TaskContinuationOptions.OnlyOnFaulted,
            TaskScheduler.Default);
        var first = true;
        while (await reader.ReadLineAsync() is { } line)
        {
            var message = JsonNode.Parse(line)!;
            if (message["leaves"] is not null)
            {
                leaving = true;
                Left?.Invoke();
            }
            else if (message["changed"] is { } changed)
            {
                Updated?.Invoke(
                    changed.Deserialize<List<DownloadState>>(Format)!,
                    message["removed"].Deserialize<List<long>>(Format)!,
                    first);
                first = false;
                EndingChanged?.Invoke((bool)message["turnsOff"]!, (int?)message["secondsLeft"]);
            }
            else if ((long)message["id"]! is var id && pending.Remove(id, out var reply))
            {
                if (message["error"] is { } error)
                {
                    reply.SetException(new EngineException((string)error["kind"]!, (string)error["detail"]!));
                }
                else
                {
                    reply.SetResult(message["result"]);
                }

                if (id == greeting)
                {
                    await hello;
                    connected = true;
                    ConnectionChanged?.Invoke(null);
                }
            }
        }
    }

    private static async Task WriteAsync(Task previous, StreamWriter writer, string line)
    {
        await previous;
        try
        {
            await writer.WriteAsync(line + "\n");
        }
        catch (Exception error) when (error is IOException or ObjectDisposedException)
        {
            // The reader notices the lost connection too and informs everybody who waits.
        }
    }
}
