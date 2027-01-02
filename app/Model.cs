// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.ComponentModel;
using System.Globalization;

namespace Gigaraft;

/// <summary>A model in the list of new ones, or one that was found.</summary>
public sealed record ModelEntry(
    string Repo,
    string? Released,
    string? Created,
    string? Task,
    long Downloads,
    long Likes,
    bool NeedsLogin,
    bool Pick,
    ModelSize? Measured = null,
    string? Link = null);

/// <summary>What a repository offers, as the engine describes it.</summary>
public sealed record ModelOffer(
    string Name,
    string Link,
    string Commit,
    string? Branch,
    string? License,
    string? Obstacle,
    bool Admitted,
    string Way,
    IReadOnlyList<int>? Needed,
    bool ByHand,
    string Folder,
    long? Free,
    IReadOnlyList<ModelChoice> Choices,
    int? Suggested,
    int? SuggestedVision,
    IReadOnlyList<ModelFile> Files,
    Machine Machine);

public sealed record ModelChoice(
    string Kind,
    string Model,
    string? Label,
    int? Bits,
    string Folder,
    IReadOnlyList<int> Files,
    long Size,
    bool Complete,
    bool Present,
    bool Unverified,
    string? Elsewhere,
    string? Fit);

/// <summary>What this computer has for running models.</summary>
public sealed record Machine(Card? Card, long Installed)
{
    /// <summary>In the unit that Windows and the makers of cards use, which is not that of the files.</summary>
    public string Describe() => Card is null
        ? Text.Get("Machine_NoCard", Round(Installed))
        : Text.Get("Machine_Card", Card.Name, Round(Card.Memory), Round(Installed));

    /// <summary>For example <c>RTX 5090, 32 GB</c>.</summary>
    public string Short() => Card is null
        ? Text.Get("Machine_NoCardShort")
        : $"{Card.Name.Replace("NVIDIA ", "").Replace("GeForce ", "").Replace("AMD ", "")}, {Round(Card.Memory)}";

    private static string Round(long bytes) => Text.Get("Machine_Size", Math.Ceiling(bytes / (double)(1 << 30)));
}

public sealed record Card(string Name, long Memory);

/// <summary>How large a model is, and whether there is room for it.</summary>
/// <param name="Size">Of the choice with this label. Of the smallest one if they are different models.</param>
/// <param name="Fit"><c>card</c>, <c>memory</c> or <c>no</c>. Null if nobody can say.</param>
public sealed record ModelSize(long? Size, long? Largest, string? Label, string? Fit);

/// <param name="Missing">What still has to arrive. Less than the size if a download was started before.</param>
public sealed record ModelFile(string Path, long Size, bool Present, long Missing, bool Elsewhere);

/// <summary>One row in the list of models.</summary>
public sealed partial class ModelRow : INotifyPropertyChanged
{
    private bool isUnknown;

    private ModelRow(ModelEntry entry, string repo, string? date, string note, bool isGguf)
    {
        Name = entry.Repo[(entry.Repo.IndexOf('/') + 1)..];
        Repo = repo;
        var kind = entry.Task is { } task ? Text.Find("Task_" + task) ?? task : "";
        By = string.Join(" · ", new[] { Owner(entry.Repo), kind, note }.Where(part => part.Length > 0));
        Downloads = Text.Count(entry.Downloads);
        Likes = Text.Count(entry.Likes);
        Category = CategoryOf(entry.Task);
        IsGguf = isGguf;
        Entry = entry;
        Measured = entry.Measured;
        if (DateTime.TryParse(date, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal, out var day))
        {
            Day = day;

            // The year only matters when it is not obvious.
            Date = day.ToString(DateTime.UtcNow - day < TimeSpan.FromDays(300) ? "M" : "Y", CultureInfo.CurrentCulture);
        }

        string[] parts = [By, Date, Text.Get(entry.Link is null ? "Model_Downloads" : "Model_DownloadsEver", Downloads), Text.Get("Model_Likes", Likes)];
        Line = string.Join(" · ", parts.Where(part => part.Length > 0));
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public string Name { get; }

    /// <summary>What to open: the version for ordinary computers if there is one.</summary>
    public string Repo { get; }

    /// <summary>Who made it, what it is for, and what is special about it.</summary>
    public string By { get; }

    public string Date { get; } = "";

    /// <summary>The numbers behind the texts.</summary>
    public ModelEntry Entry { get; }

    public DateTime Day { get; }

    public string Downloads { get; }

    public string Likes { get; }

    /// <summary>All of it, for narrow windows and screen readers.</summary>
    public string Line { get; }

    public string Category { get; }

    public bool IsGguf { get; }

    /// <summary>Null as long as nobody has asked for it.</summary>
    public ModelSize? Measured { get; private set; }

    /// <summary>For example <c>16,6 GB · Q4_K_M</c>.</summary>
    public string Size => Measured switch
    {
        null => isUnknown ? Text.Get("Size_Unknown") : "",
        { Size: null } => Text.Get("Size_Unknown"),
        { Largest: { } largest, Size: { } size } when largest > size => $"{Text.Size(size)} – {Text.Size(largest)}",
        { Label: { } label, Size: { } size } => $"{Text.Size(size)} · {label}",
        { Size: { } size } => Text.Size(size),
    };

    public string FitText => Measured?.Fit is { } fit ? Text.Get("Fit_" + fit) : "";

    public bool HasFit => Measured?.Fit is not null;

    public Look FitLook => Fits.LookOf(Measured?.Fit);

    /// <summary>Both in one line, for narrow windows.</summary>
    public string SizeLine => HasFit ? $"{Size} · {FitText}" : Size;

    public bool HasSize => Size.Length > 0;

    /// <param name="size">Null if it could not be read.</param>
    public void Measure(ModelSize? size)
    {
        (Measured, isUnknown) = (size, size is null);
        PropertyChanged?.Invoke(this, new(string.Empty));
    }

    public static ModelRow FromCatalog(ModelEntry entry, string? gguf)
    {
        var note = entry.Pick ? Text.Get("Model_Pick")
            : gguf is not null && Owner(gguf) != Owner(entry.Repo) ? Text.Get("Model_GgufFrom", Owner(gguf))
            : "";
        return new(entry, gguf ?? entry.Repo, entry.Released, note, gguf is not null);
    }

    public static ModelRow FromSearch(ModelEntry entry, bool gguf) =>
        new(entry, entry.Link ?? entry.Repo, entry.Created, entry.NeedsLogin ? Text.Get("Model_Login") : "", gguf);

    public override string ToString() => HasSize ? $"{Name}, {SizeLine}, {Line}" : $"{Name}, {Line}";

    private static string Owner(string repo) => repo.Split('/')[0];

    private static string CategoryOf(string? task) => task switch
    {
        null => "other",
        _ when task.Contains("video") => "video",
        _ when task.Contains("speech") || task.Contains("audio") || task.Contains("voice") => "audio",
        "text-to-image" or "image-to-image" or "unconditional-image-generation" or "image-to-3d" or "text-to-3d" => "image",
        "text-generation" or "image-text-to-text" or "any-to-any" or "image-to-text" => "text",
        _ => "other",
    };
}

public static class Fits
{
    public static Look LookOf(string? fit) => fit switch
    {
        "card" => Look.Done,
        "memory" => Look.Slow,
        _ => Look.Problem,
    };
}

/// <summary>One way to download a model.</summary>
public sealed partial class ChoiceRow(ModelChoice choice, string title, long largest) : INotifyPropertyChanged
{
    public event PropertyChangedEventHandler? PropertyChanged;

    public ModelChoice Choice { get; } = choice;

    public string Title { get; } = title;

    public string Size { get; } = Text.Size(choice.Size);

    /// <summary>Compared with the largest one.</summary>
    public double Share { get; } = 100.0 * choice.Size / Math.Max(1, largest);

    public string Line { get; } = Describe(choice);

    /// <summary>Where the same files are already, in another program.</summary>
    public string? Place { get; } = choice.Elsewhere;

    public bool IsChosen { get; private set; }

    public bool HasFit => Choice.Fit is not null;

    public string FitText => Choice.Fit is { } fit ? Text.Get("Fit_" + fit) : "";

    public Look FitLook => Fits.LookOf(Choice.Fit);

    public Look Look => IsChosen ? Look.PlankChosen : Look.Plank;

    public void Choose(bool chosen)
    {
        if (chosen != IsChosen)
        {
            IsChosen = chosen;
            PropertyChanged?.Invoke(this, new(string.Empty));
        }
    }

    public override string ToString() => string.Join(", ", new[] { Title, Size, FitText, Line }.Where(part => part.Length > 0));

    private static string Describe(ModelChoice choice)
    {
        var parts = new List<string>();
        if (!choice.Complete)
        {
            parts.Add(Text.Get("Choice_Incomplete"));
        }
        else if (choice.Present)
        {
            parts.Add(Text.Get("Choice_Present"));
        }
        else if (choice.Unverified)
        {
            parts.Add(Text.Get("Choice_Unverified"));
        }
        else if (choice.Elsewhere is not null)
        {
            parts.Add(Text.Get("Choice_Elsewhere"));
        }

        parts.Add(choice.Bits switch
        {
            null => "",
            <= 2 => Text.Get("Quality_2"),
            3 => Text.Get("Quality_3"),
            4 => Text.Get("Quality_4"),
            <= 7 => Text.Get("Quality_5"),
            8 => Text.Get("Quality_8"),
            _ => Text.Get("Quality_16"),
        });
        if (choice.Files.Count > 1)
        {
            parts.Add(Text.Get("Choice_Parts", choice.Files.Count));
        }

        return string.Join(" · ", parts.Where(part => part.Length > 0));
    }
}

/// <summary>One file of a repository.</summary>
public sealed class FileRow(int position, ModelFile file)
{
    public int Position { get; } = position;

    public ModelFile File { get; } = file;

    public string Path => File.Path;

    public string Size { get; } = file.Present ? $"{Text.Get("Choice_Present")} · {Text.Size(file.Size)}" : Text.Size(file.Size);

    public override string ToString() => $"{Path}, {Size}";
}
