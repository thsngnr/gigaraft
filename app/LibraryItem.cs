// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Globalization;

namespace Gigaraft;

/// <summary>A model on this computer, as the engine describes it.</summary>
/// <param name="Branch">Null if it is the version that everybody gets.</param>
/// <param name="Found">It was here already. Gigaraft does not change its files.</param>
/// <param name="Other">Files that only have the name of those on the site.</param>
/// <param name="Size">Of the files that are there.</param>
/// <param name="Arriving">Files that are in the list of downloads.</param>
/// <param name="Away">The disk is not connected.</param>
/// <param name="ToRepair">What would have to be downloaded, in bytes.</param>
/// <param name="CheckedAt">Seconds since 1970.</param>
/// <param name="Check">How far a check is, in percent. Null if there is none.</param>
/// <param name="Queued">Another model is checked first.</param>
/// <param name="Aside">Bytes of old and damaged files that were kept.</param>
public sealed record LibraryModel(
    long Id,
    string Repo,
    string Link,
    string Folder,
    string? Branch,
    bool Found,
    int Other,
    int Files,
    long Size,
    int Missing,
    int Damaged,
    int Unchecked,
    int Arriving,
    bool Away,
    int Unreadable,
    long ToRepair,
    long? CheckedAt,
    int? Check,
    bool Queued,
    Newer? Newer,
    long Aside);

/// <summary>What the publisher has put in place of files of a model.</summary>
public sealed record Newer(int Files, long Size);

public sealed record LibraryFile(string Path, long Size, string Condition);

/// <summary>One row in the library.</summary>
public sealed partial class LibraryItem(LibraryModel model) : INotifyPropertyChanged
{
    public event PropertyChangedEventHandler? PropertyChanged;

    public LibraryModel Model { get; private set; } = model;

    public string Name { get; } = model.Repo[(model.Repo.IndexOf('/') + 1)..] + (model.Branch is null ? "" : $" [{model.Branch}]");

    public bool IsOurs => !Model.Found;

    public string Folder { get; } = model.Folder;

    public string About
    {
        get
        {
            var about = string.Join(" · ", Model.Repo.Split('/')[0], Text.Get("Library_Files", Model.Files), Text.Size(Model.Size));
            return Model.Found ? $"{about} · {Text.Get("Library_Found")}" : about;
        }
    }

    public bool IsChecking => Model.Check is not null || Model.Queued;

    public double Percent => Model.Check ?? 0;

    public bool IsBroken => !IsChecking && !Model.Away && Model.Missing + Model.Damaged + Model.Other > 0;

    /// <summary>Only what Gigaraft has downloaded.</summary>
    public bool IsRepairable => IsBroken && IsOurs;

    public Look Look => Model switch
    {
        { Check: not null } => Look.Check,
        { Queued: true } => Look.Wait,
        { Away: true } => Look.Away,
        _ when IsBroken => Look.Problem,
        { Arriving: > 0 } or { Unchecked: > 0 } => Look.Wait,
        _ => Look.Done,
    };

    public string Status
    {
        get
        {
            if (Model.Check is { } percent)
            {
                return Text.Get("Library_Checking", Text.Get("Percent", percent));
            }

            if (Model.Queued)
            {
                return Text.Get("Library_Queued");
            }

            if (Model.Away)
            {
                return Text.Get("Library_Away", System.IO.Path.GetPathRoot(Folder) ?? Folder);
            }

            var parts = new List<string>();
            if (Model.Missing == Model.Files)
            {
                parts.Add(Text.Get("Library_Gone"));
            }
            else if (Model.Missing > 0)
            {
                parts.Add(Text.Get("Library_Missing", Model.Missing));
            }

            if (Model.Damaged > 0)
            {
                parts.Add(Text.Get("Library_Damaged", Model.Damaged));
            }

            if (Model.Other > 0)
            {
                parts.Add(Text.Get("Library_Other", Model.Other));
            }

            if (IsRepairable)
            {
                parts.Add(Text.Get("Library_ToRepair", Text.Size(Model.ToRepair)));
            }

            if (Model.Arriving > 0)
            {
                parts.Add(Text.Get("Library_Arriving"));
            }

            if (Model.Unchecked > 0)
            {
                parts.Add(Text.Get("Library_Unchecked", Model.Unchecked));
            }

            if (parts.Count == 0 && Model.CheckedAt is { } seconds)
            {
                var day = DateTimeOffset.FromUnixTimeSeconds(seconds).ToLocalTime();
                parts.Add(Text.Get("Library_Good", day.ToString("d", CultureInfo.CurrentCulture)));
            }

            if (Model.Newer is { } newer)
            {
                parts.Add(Text.Get(Model.Found ? "Library_NewerThere" : "Library_Newer", Text.Size(newer.Size)));
            }

            if (Model.Unreadable > 0)
            {
                parts.Add(Text.Get("Library_Unreadable", Model.Unreadable));
            }

            return string.Join(" · ", parts);
        }
    }

    /// <summary>What is broken comes first.</summary>
    public bool IsNewer => !IsChecking && !IsBroken && !Model.Away && Model.Arriving == 0 && Model.Newer is not null;

    /// <summary>The button of the row has another purpose at the moment.</summary>
    public bool HasCheckItem => IsRepairable || IsNewer;

    public bool HasAside => Model.Aside > 0 && !Model.Away;

    public string AsideLabel => Text.Get("Library_DeleteAside", Text.Size(Model.Aside));

    public bool HasNext => IsChecking || !Model.Away;

    /// <summary>Something is open. Otherwise the button is there, but does not ask for attention.</summary>
    public bool IsNextUseful => IsRepairable || IsNewer || (!IsChecking && Model.Unchecked > 0);

    public string NextLabel => Text.Get(IsChecking ? "Library_Stop" : IsRepairable ? "Library_Repair" : IsNewer ? Model.Found ? "Library_Page" : "Library_Update" : "Library_Check");

    /// <summary>For screen readers, which meet the same button in every row.</summary>
    public string NextName => $"{NextLabel}: {Name}";

    public string NextGlyph => IsChecking ? "\uE71A" : IsRepairable ? "\uE90F" : IsNewer ? Model.Found ? "\uE8A7" : "\uE896" : "\uEA18";

    /// <summary>All of it is there, as far as anybody knows.</summary>
    public bool IsUsable => !IsChecking && !Model.Queued && !IsBroken && !Model.Away && Model.Arriving == 0;

    public string GuideLabel => Text.Get("Next_Guide");

    public string GuideName => $"{GuideLabel}: {Name}";

    public string GuideTip => Text.Get("GuideTip");

    public string MoreLabel => Text.Get("More", Name);

    /// <summary>The user wants to see the files.</summary>
    public bool IsOpen { get; private set; }

    public ObservableCollection<LibraryFileItem> Files { get; } = [];

    public string DetailsLabel => Text.Get(IsOpen ? "Details_Hide" : "Details_Show", Name);

    public string DetailsGlyph => IsOpen ? "\uE70E" : "\uE70D";

    public void Update(LibraryModel next)
    {
        if (next != Model)
        {
            Model = next;
            Changed();
        }
    }

    public void Toggle()
    {
        IsOpen = !IsOpen;
        Changed();
    }

    public void Show(List<LibraryFile> files)
    {
        if (!files.Select(file => file.Path).SequenceEqual(Files.Select(file => file.Path)))
        {
            Files.Clear();
            files.ForEach(file => Files.Add(new(file)));
            return;
        }

        for (var at = 0; at < files.Count; at++)
        {
            Files[at].Update(files[at]);
        }
    }

    /// <summary>Screen readers use this as the name of the row.</summary>
    public override string ToString() => $"{Name}, {About}, {Status}";

    private void Changed() => PropertyChanged?.Invoke(this, new(string.Empty));
}

/// <summary>One file of a model, in its details.</summary>
public sealed partial class LibraryFileItem(LibraryFile file) : INotifyPropertyChanged
{
    private string condition = file.Condition;

    public event PropertyChangedEventHandler? PropertyChanged;

    public string Path { get; } = file.Path;

    public string Size { get; } = Text.Size(file.Size);

    public string Status => Text.Get("Condition_" + condition);

    public Look Look => condition switch
    {
        "good" => Look.Done,
        "missing" or "damaged" or "other" => Look.Problem,
        "away" => Look.Away,
        _ => Look.Wait,
    };

    public string Spoken => $"{Path}, {Status}, {Size}";

    public void Update(LibraryFile next)
    {
        if (next.Condition != condition)
        {
            condition = next.Condition;
            PropertyChanged?.Invoke(this, new(string.Empty));
        }
    }
}
