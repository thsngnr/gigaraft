// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Collections.ObjectModel;
using System.ComponentModel;
using Microsoft.UI.Xaml;

namespace Gigaraft;

/// <summary>What the button of a download does next.</summary>
public enum NextStep
{
    None,
    Pause,
    Resume,
    Restart,
    NewLink,
    ShowFile,
    SignIn,
    Guide,
}

/// <summary>The parts of the list, in this order.</summary>
public enum Group
{
    Active,
    Failed,
    Waiting,
    Completed,
}

public sealed partial class Section(Group group) : ObservableCollection<DownloadItem>
{
    public string Title { get; } = Text.Get("Group_" + group);

    /// <summary>The newest one is on top.</summary>
    public void Take(DownloadItem item)
    {
        Insert(this.Count(other => other.State.Id > item.State.Id), item);
        Frame();
    }

    public void Drop(DownloadItem item)
    {
        Remove(item);
        Frame();
    }

    /// <summary>Together the rows look like one card.</summary>
    private void Frame()
    {
        for (var at = 0; at < Count; at++)
        {
            this[at].Place(at == 0, at == Count - 1);
        }
    }
}

/// <summary>One row in the list.</summary>
public sealed partial class DownloadItem(DownloadState state) : INotifyPropertyChanged
{
    private bool isFirst;
    private bool isLast;

    public event PropertyChangedEventHandler? PropertyChanged;

    public DownloadState State { get; private set; } = state;

    public string Name => State.Name;

    public bool IsCompleted => State.Status == "completed";

    public bool IsBusy => State.Status is "waiting" or "downloading" or "finalizing";

    public bool HasError => State.Status == "failed";

    /// <summary>A lost connection is tried again by itself, so the row stays where it is.</summary>
    public Group Group => Look switch
    {
        Look.Flow or Look.Check or Look.Offline => Group.Active,
        Look.Problem => Group.Failed,
        Look.Done or Look.Gone => Group.Completed,
        _ => Group.Waiting,
    };

    public Look Look => IsGone ? Look.Gone : LookOf(State.Status, State.Error is not null);

    /// <summary>How many files are no longer where they were.</summary>
    public int Gone
    {
        get;
        set
        {
            if (field != value)
            {
                field = value;
                Changed();
            }
        }
    }

    private bool IsGone => IsCompleted && Gone > 0;

    /// <summary>The size is unknown, but something is happening.</summary>
    public bool IsUncertain => State.Status == "downloading" && State.Total is null or 0;

    public bool HasBar => !IsCompleted && !IsUncertain && (State.Downloaded > 0 || Look is Look.Flow or Look.Check);

    public double Percent =>
        State.Checked is { } done ? done : State.Total is > 0 and var total ? 100.0 * State.Downloaded / total : 0;

    /// <summary>Where the notch is.</summary>
    public double Kept => Look == Look.Flow && State is { Kept: { } kept, Total: > 0 and var total } ? 100.0 * kept / total : 0;

    public string PercentText => HasBar && State.Total is > 0 ? Text.Get("Percent", Math.Floor(Percent)) : "";

    public Thickness Edges => new(1, isFirst ? 1 : 0, 1, 1);

    public CornerRadius Corners => new(isFirst ? 8 : 0, isFirst ? 8 : 0, isLast ? 8 : 0, isLast ? 8 : 0);

    public NextStep Next => State.Status switch
    {
        "downloading" or "waiting" => NextStep.Pause,
        "paused" or "queued" => NextStep.Resume,
        "completed" when IsGone => NextStep.None,
        "completed" => IsModel ? NextStep.Guide : NextStep.ShowFile,
        "failed" => State.Error switch
        {
            // A model has a fixed address for every file. Only links from elsewhere expire for good.
            "link-expired" when State.Files == 1 => NextStep.NewLink,
            "remote-changed" or "hash-mismatch" => NextStep.Restart,
            "login-needed" or "login-refused" => NextStep.SignIn,
            _ => NextStep.Resume,
        },
        _ => NextStep.None,
    };

    public bool HasNext => Next != NextStep.None;

    /// <summary>The user should notice it, and the picture alone does not say enough.</summary>
    public bool NamesNext => HasError || Next == NextStep.Guide;

    public string NextLabel => Next switch
    {
        NextStep.None => "",
        NextStep.Resume when HasError => Text.Get("Next_Retry"),
        _ => Text.Get("Next_" + Next),
    };

    public string NextGlyph => Next switch
    {
        NextStep.Pause => "\uE769",
        NextStep.Resume when !HasError => "\uE768",
        NextStep.ShowFile => "\uE838",
        NextStep.NewLink => "\uE71B",
        NextStep.SignIn => "\uE192",
        NextStep.Guide => "\uE768",
        _ => "\uE72C",
    };

    public string RemoveLabel => Text.Get(IsCompleted ? "RemoveFromList" : "CancelDownload");

    public string MoreLabel => Text.Get("More", Name);

    public string Line => State.Status switch
    {
        "downloading" when State is { Downloaded: 0, Speed: 0 } => Text.Get("Status_connecting"),
        "downloading" => string.Join(" · ", Progress()),
        "waiting" when State.Error is { } error => $"{Text.Error(error)} {Text.Get("RetriesSoon")}",
        "waiting" => State.Downloaded > 0 ? $"{Turn()} · {Amount()}" : Turn(),
        "failed" => Text.Error(State.Error ?? "internal"),
        "completed" when IsGone => $"{GoneText()} · {FullSize()}",
        "completed" => $"{Text.Get(State.Verifiable ? "Status_intact" : "Status_completed")} · {FullSize()}",
        "finalizing" => $"{Text.Get(State.Verifiable ? "Status_checking" : "Status_finalizing")} · {FullSize()}",
        _ => $"{Text.Get("Status_paused")} · {Amount()}",
    };

    /// <summary>Also while it tries again by itself.</summary>
    public bool HasProblem => State.Error is not null;

    /// <summary>The library has more for it.</summary>
    public bool IsModel => State.Status == "completed" && State.Site is "huggingface.co" or "modelscope.cn";

    public bool CanHurry => State.Status == "waiting";

    public bool CanSwitch => State.CanSwitch && !IsSearching && !IsGated;

    /// <summary>The owner decides who gets the file. Another site is no way around that.</summary>
    private bool IsGated => State.Error is "login-needed" or "login-refused" or "not-admitted";

    /// <summary>The present site does not deliver, so another one is worth a look.</summary>
    public bool OffersSwitch => State.CanSwitch && State.Error is
        "network" or "server" or "access-denied" or "not-found" or "link-expired" or "protocol";

    public string SwitchLabel => Text.Get(IsSearching ? "Switch_Searching" : "Switch_Search");

    /// <summary>Another site is being asked.</summary>
    public bool IsSearching
    {
        get;
        set
        {
            field = value;
            Changed();
        }
    }

    /// <summary>For the tooltip and for support, not for everyday reading.</summary>
    public string Hint => State.Detail is { Length: > 0 } detail && State.Error is not null ? detail : State.Site;

    /// <summary>The user wants to see the files.</summary>
    public bool IsOpen { get; private set; }

    public ObservableCollection<FileItem> Files { get; } = [];

    /// <summary>The list of files is being asked for.</summary>
    public bool IsLoading { get; set; }

    /// <summary>Something has changed since it was last asked for.</summary>
    public bool IsStale { get; set; }

    public string DetailsLabel => Text.Get(IsOpen ? "Details_Hide" : "Details_Show", Name);

    public string DetailsGlyph => IsOpen ? "\uE70E" : "\uE70D";

    public string CheckText => IsGone ? GoneText() : Text.Get(!State.Verifiable ? "Check_None" : IsCompleted ? "Check_Done" : "Check_Later");

    public void Update(DownloadState state)
    {
        State = state;
        Changed();
    }

    public void Toggle()
    {
        IsOpen = !IsOpen;
        Changed();
    }

    public void Place(bool first, bool last)
    {
        if ((first, last) != (isFirst, isLast))
        {
            (isFirst, isLast) = (first, last);
            Changed();
        }
    }

    public void Show(List<FileState> files)
    {
        if (files.Count != Files.Count)
        {
            Files.Clear();
            files.ForEach(file => Files.Add(new(file, State.Verifiable)));
            return;
        }

        for (var at = 0; at < files.Count; at++)
        {
            Files[at].Update(files[at]);
        }
    }

    /// <summary>Screen readers use this as the name of the row.</summary>
    public override string ToString() => PercentText.Length > 0 ? $"{Name}, {PercentText}, {Line}" : $"{Name}, {Line}";

    internal static Look LookOf(string status, bool hasError) => status switch
    {
        "downloading" => Look.Flow,
        "finalizing" => Look.Check,
        "completed" => Look.Done,
        "failed" => Look.Problem,
        "waiting" => hasError ? Look.Offline : Look.Wait,
        _ => Look.Pause,
    };

    private void Changed() => PropertyChanged?.Invoke(this, new(string.Empty));

    private string Turn() => State.StartsAt is { } minute
        ? Text.Get("Status_hours", Text.Clock(minute))
        : Text.Get("Status_waiting");

    private string GoneText() => Gone < State.Files ? Text.Get("Status_someGone", Gone) : Text.Get("Status_gone");

    private string FullSize() => Text.Size(State.Total ?? State.Downloaded);

    private string Amount() => State.Total is { } total ? Text.Progress(State.Downloaded, total) : Text.Size(State.Downloaded);

    private IEnumerable<string> Progress()
    {
        yield return Amount();
        if (State.Speed > 0)
        {
            yield return Text.Get("PerSecond", Text.Size(State.Speed));
            if (State.Total is { } total)
            {
                yield return Text.Get("Left", Text.Duration((total - State.Downloaded) / (double)State.Speed));
            }
        }
        else
        {
            yield return Text.Get("Connecting");
        }

        if (State.Files > 1)
        {
            yield return Text.Get("FilesDone", State.FilesDone, State.Files);
        }

        if (State.Kept is { } kept)
        {
            yield return Text.Get("Kept", Text.Size(kept));
        }
    }
}

/// <summary>One file of a download, in its details.</summary>
public sealed partial class FileItem(FileState state, bool verifiable) : INotifyPropertyChanged
{
    private FileState state = state;

    public event PropertyChangedEventHandler? PropertyChanged;

    public string Name => state.Name;

    public Look Look => state.Gone ? Look.Gone : DownloadItem.LookOf(state.Status, hasError: false);

    public bool HasBar => state is { Downloaded: > 0, Total: > 0 } && Look is Look.Flow or Look.Wait or Look.Pause;

    public double Percent => state.Total is > 0 and var total ? 100.0 * state.Downloaded / total : 0;

    public string Status => HasBar ? "" : Text.Get(Look switch
    {
        Look.Gone => "File_Gone",
        Look.Done => verifiable ? "File_Intact" : "Status_completed",
        Look.Check => "File_Checking",
        Look.Problem => "File_Problem",
        Look.Pause => "Status_paused",
        Look.Flow => "File_Starting",
        _ => "Status_waiting",
    });

    public string Size => state.Total is { } total ? Text.Size(total) : "";

    public string Spoken => $"{Name}, {(HasBar ? Text.Get("Percent", Math.Floor(Percent)) : Status)}, {Size}";

    public void Update(FileState next)
    {
        if (next != state)
        {
            state = next;
            PropertyChanged?.Invoke(this, new(string.Empty));
        }
    }
}
