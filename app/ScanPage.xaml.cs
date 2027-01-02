// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Gigaraft;

/// <summary>What was found in a folder, as the engine describes it.</summary>
public sealed record ScanReport(
    string Folder,
    int Files,
    int Known,
    IReadOnlyList<ScanMatch> Matches,
    IReadOnlyList<ScanOther> Different,
    IReadOnlyList<ScanOther> Unknown,
    IReadOnlyList<ScanTwins> Twins,
    int Skipped,
    int Unasked,
    string? Problem);

/// <param name="Missing">Parts of the model that are not there.</param>
/// <param name="Taken">The library has it already.</param>
public sealed record ScanMatch(string Repo, string Link, string Root, long Size, IReadOnlyList<ScanFile> Files, int Missing, long? Taken);

public sealed record ScanFile(string Path, string Place, long Size);

/// <param name="Expected">The size of the file on the site.</param>
public sealed record ScanOther(string Path, long Size, long Expected, string? Repo, string? Link);

public sealed record ScanTwins(long Size, IReadOnlyList<string> Paths);

/// <summary>Finds models that are already on this computer. Only looks, until the user adds something to the library.</summary>
public sealed partial class ScanPage : UserControl
{
    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web);

    /// <summary>More rows would take long to show, and nobody reads them.</summary>
    private const int MostRows = 100;

    private readonly DispatcherTimer timer = new() { Interval = TimeSpan.FromMilliseconds(500) };
    private readonly List<CheckBox> boxes = [];
    private EngineClient? engine;
    private ScanReport? report;
    private List<long> taken = [];
    private ulong scan;
    private bool isAsking;
    private bool isStopped;

    public ScanPage()
    {
        InitializeComponent();
        timer.Tick += async (_, _) => await LookAsync();
    }

    public event Action? Left;

    /// <summary>The user wants to see the page of this repository.</summary>
    public event Action<string>? Chosen;

    public Func<Task<string?>>? PickFolder { get; set; }

    public void Start(EngineClient client) => engine = client;

    /// <summary>Called whenever the page becomes visible. A search that is still running goes on.</summary>
    public async void Enter()
    {
        BackButton.Focus(FocusState.Programmatic);
        if (report is null && !timer.IsEnabled)
        {
            await BeginAsync();
        }
    }

    private static Style StyleOf(string key) => (Style)Application.Current.Resources[key];

    private void Turn(FrameworkElement part)
    {
        foreach (var other in (FrameworkElement[])[Setup, Running, Results])
        {
            other.Visibility = other == part ? Visibility.Visible : Visibility.Collapsed;
        }

        Bottom.Visibility = Results.Visibility;
    }

    private void Say(InfoBarSeverity severity, string text, bool canCheck = false)
    {
        CheckButton.Visibility = canCheck ? Visibility.Visible : Visibility.Collapsed;
        Message.Severity = severity;
        Message.Message = text;
        Message.IsOpen = true;
    }

    private async Task BeginAsync()
    {
        report = null;
        Message.IsOpen = false;
        Turn(Setup);
        Folders.Children.Clear();
        try
        {
            var places = (await engine!.SendAsync("places"))!;
            foreach (var app in new[] { "lmstudio", "comfyui", "cache" })
            {
                if ((string?)places[app] is { } folder && Directory.Exists(folder))
                {
                    AddFolder(Text.Get(app == "cache" ? "Scan_Cache" : "App_" + app), folder);
                }
            }
        }
        catch (EngineException)
        {
            // Then the user chooses the folder.
        }

        AddFolder(Text.Get("Scan_Other"), null);
    }

    /// <param name="folder">Null if the user still has to choose it.</param>
    private void AddFolder(string title, string? folder)
    {
        var hint = folder ?? Text.Get("Scan_OtherHint");
        var label = Text.Get(folder is null ? "Scan_Choose" : "Scan_Start");
        var button = new Button { Content = label, VerticalAlignment = VerticalAlignment.Center };
        AutomationProperties.SetName(button, $"{label}: {title}");
        button.Click += async (_, _) =>
        {
            if ((folder ?? (PickFolder is null ? null : await PickFolder())) is { } chosen)
            {
                await ScanAsync(chosen);
            }
        };
        Folders.Children.Add(Row(null, title, hint, button, Folders.Children.Count == 0));
    }

    private Grid Row(UIElement? start, string title, string hint, UIElement? end, bool isFirst)
    {
        var row = new Grid { Style = (Style)Resources["LineStyle"], BorderThickness = new(0, isFirst ? 0 : 1, 0, 0) };
        row.ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        var texts = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        texts.Children.Add(new TextBlock { Text = title, Style = StyleOf("NameStyle") });
        texts.Children.Add(new TextBlock { Text = hint, Style = StyleOf("InfoStyle"), IsTextSelectionEnabled = true });
        Grid.SetColumn(texts, 1);
        row.Children.Add(texts);
        if (start is not null)
        {
            row.Children.Add(start);
        }
        else
        {
            // Without a box the text begins at the edge.
            row.ColumnSpacing = 0;
        }

        if (end is FrameworkElement last)
        {
            last.Margin = new(16, 0, 0, 0);
            Grid.SetColumn(last, 2);
            row.Children.Add(last);
        }

        return row;
    }

    private async Task ScanAsync(string folder)
    {
        Message.IsOpen = false;
        isStopped = false;
        try
        {
            await engine!.SendAsync("scan", new() { ["folder"] = folder });
            PhaseText.Text = Text.Get("Scan_looking");
            CountText.Text = "";
            Progress.IsIndeterminate = true;
            Turn(Running);
            timer.Start();
        }
        catch (EngineException error)
        {
            Say(InfoBarSeverity.Error, Text.Error(error.Kind));
        }
    }

    private async Task LookAsync()
    {
        if (isAsking)
        {
            return;
        }

        isAsking = true;
        try
        {
            var state = (await engine!.SendAsync("scan-state"))!;
            if (state["running"] is { } now)
            {
                ShowProgress(now);
                return;
            }

            timer.Stop();
            scan = (ulong)state["scan"]!;
            if (state["report"] is null)
            {
                // The engine has been started again in the meantime.
                await BeginAsync();
                Say(InfoBarSeverity.Warning, Text.Get("Scan_Lost"));
                return;
            }

            Show(state["report"].Deserialize<ScanReport>(Format)!);
        }
        catch (EngineException)
        {
            // The window says it when the connection is lost, and the next round asks again.
        }
        finally
        {
            isAsking = false;
        }
    }

    private void ShowProgress(JsonNode now)
    {
        var (phase, done, total, wait) = ((string)now["phase"]!, (int)now["done"]!, (int)now["total"]!, (int)now["wait"]!);
        PhaseText.Text = Text.Get("Scan_" + phase);
        CountText.Text = wait > 5 ? Text.Get("Scan_Wait", Text.Duration(wait))
            : phase == "looking" ? Text.Get("Scan_Found", done)
            : Text.Get("Scan_Of", done, total);
        Progress.IsIndeterminate = phase == "looking" || total == 0;
        Progress.Maximum = Math.Max(1, total);
        Progress.Value = done;
    }

    private async void OnStop(object sender, RoutedEventArgs e)
    {
        isStopped = true;
        try
        {
            await engine!.SendAsync("stop-scan");
        }
        catch (EngineException)
        {
            // Then it has ended anyway.
        }
    }

    private void Show(ScanReport found)
    {
        report = found;
        boxes.Clear();
        Sections.Children.Clear();
        Turn(Results);
        Sections.Children.Add(new TextBlock
        {
            Text = found.Files == 0 ? Text.Get("Scan_Nothing") : Text.Get("Scan_Summary", found.Files, found.Known, found.Folder),
            Style = StyleOf("InfoStyle"),
            FontSize = 14,
        });
        AddSection("Scan_Matches", found.Matches.Select((match, at) => MatchRow(match, at)).ToList(), found.Matches.Count);
        AddSection("Scan_Different", OtherRows(found.Different), found.Different.Count);
        AddSection("Scan_Unknown", OtherRows(found.Unknown), found.Unknown.Count);
        AddSection("Scan_Twins", found.Twins.Take(MostRows).Select(twins => (Func<bool, Grid>)(isFirst => Row(
            null, Text.Get("Scan_TwinsLine", twins.Paths.Count, Text.Size(twins.Size)), string.Join("\n", twins.Paths), null, isFirst))).ToList(), found.Twins.Count);
        var problem = isStopped ? Text.Get("Scan_Stopped")
            : found.Problem is { } kind ? $"{Text.Error(kind)} {Text.Get("Scan_Unasked", found.Unasked)}"
            : found.Skipped > 0 ? Text.Get("Scan_Skipped", found.Skipped) : null;
        if (problem is not null)
        {
            Say(InfoBarSeverity.Warning, problem);
        }

        TakeButton.Visibility = found.Matches.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        Results.ChangeView(null, 0, null, disableAnimation: true);
        Count();
    }

    private void AddSection(string key, List<Func<bool, Grid>> rows, int all)
    {
        if (rows.Count == 0)
        {
            return;
        }

        var lines = new StackPanel();
        foreach (var row in rows)
        {
            lines.Children.Add(row(lines.Children.Count == 0));
        }

        Sections.Children.Add(new TextBlock { Text = $"{Text.Get(key)} ({all})", Style = (Style)Resources["HeadingStyle"] });
        Sections.Children.Add(new TextBlock { Text = Text.Get(key + "Hint"), Style = StyleOf("InfoStyle"), Margin = new(0, 0, 0, 8), MaxWidth = 720, HorizontalAlignment = HorizontalAlignment.Left });
        Sections.Children.Add(new Border { Style = StyleOf("CardStyle"), Child = lines });
        if (all > rows.Count)
        {
            Sections.Children.Add(new TextBlock { Text = Text.Get("Scan_More", all - rows.Count), Style = StyleOf("InfoStyle"), Margin = new(0, 8, 0, 0) });
        }
    }

    private Func<bool, Grid> MatchRow(ScanMatch match, int at) => isFirst =>
    {
        // A model without all of its parts is of no use, so the user has to want it.
        var box = new CheckBox { Tag = at, MinWidth = 0, IsChecked = match.Missing == 0, VerticalAlignment = VerticalAlignment.Center };
        AutomationProperties.SetName(box, $"{match.Repo}, {match.Root}");
        box.Click += (_, _) => Count();
        boxes.Add(box);
        var names = match.Files.Count == 1 ? match.Files[0].Place : Text.Get("Library_Files", match.Files.Count);
        var about = new List<string> { names, Text.Size(match.Size) };
        if (match.Missing > 0)
        {
            about.Add(Text.Get("Scan_Parts", match.Missing));
        }

        var open = new HyperlinkButton { Content = new TextBlock { Text = Text.Get("LibraryPageItem/Text"), TextDecorations = Windows.UI.Text.TextDecorations.Underline }, VerticalAlignment = VerticalAlignment.Center };
        AutomationProperties.SetName(open, $"{Text.Get("LibraryPageItem/Text")}: {match.Repo}");
        open.Click += (_, _) => Chosen?.Invoke(match.Link);
        return Row(box, match.Repo, $"{string.Join(" · ", about)}\n{match.Root}", open, isFirst);
    };

    private List<Func<bool, Grid>> OtherRows(IReadOnlyList<ScanOther> files) => [.. files.Take(MostRows).Select(file => (Func<bool, Grid>)(isFirst =>
    {
        var line = file.Repo is null ? Text.Size(file.Size) : Text.Get("Scan_Sizes", file.Repo, Text.Size(file.Size), Text.Size(file.Expected));
        return Row(null, Path.GetFileName(file.Path), $"{line}\n{Path.GetDirectoryName(file.Path)}", null, isFirst);
    }))];

    private List<int> Wanted() => [.. boxes.Where(box => box.IsEnabled && box.IsChecked == true).Select(box => (int)box.Tag)];

    private void Count()
    {
        var wanted = Wanted();
        TakeButton.IsEnabled = wanted.Count > 0;
        Selected.Text = report!.Matches.Count == 0 ? Text.Get("Scan_NoMatch") : Text.Get("Scan_Selected", wanted.Count, Text.Size(wanted.Sum(at => report.Matches[at].Size)));
    }

    private async void OnTake(object sender, RoutedEventArgs e)
    {
        var wanted = Wanted();
        TakeButton.IsEnabled = false;
        try
        {
            var request = new JsonObject { ["scan"] = scan, ["matches"] = new JsonArray([.. wanted.Select(at => (JsonNode)at)]) };
            var answer = (await engine!.SendAsync("take", request))!;
            taken = answer["models"].Deserialize<List<long>>(Format)!;
            foreach (var box in boxes.Where(box => wanted.Contains((int)box.Tag)))
            {
                box.IsEnabled = false;
            }

            Say(InfoBarSeverity.Success, Text.Get("Scan_Taken"), canCheck: true);
        }
        catch (EngineException error)
        {
            Say(InfoBarSeverity.Error, Text.Error(error.Kind));
        }

        Count();
    }

    private async void OnCheck(object sender, RoutedEventArgs e)
    {
        Message.IsOpen = false;
        try
        {
            foreach (var model in taken)
            {
                await engine!.SendAsync("check", new() { ["model"] = model });
            }

            report = null;
            Left?.Invoke();
        }
        catch (EngineException error)
        {
            Say(InfoBarSeverity.Error, Text.Error(error.Kind));
        }
    }

    private async void OnAgain(object sender, RoutedEventArgs e) => await BeginAsync();

    private void OnBack(object sender, RoutedEventArgs e) => Left?.Invoke();
}
