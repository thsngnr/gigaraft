// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Globalization;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;

namespace Gigaraft;

public sealed record CardFacts(
    string? Driver, string? Architecture, int? Cores, int? Bus, string? Cuda, string? Firmware,
    int? Fastest, int? FastestMemory, int? Lanes, int? Generation);

/// <summary>What the card does not tell is null.</summary>
public sealed record CardLive(
    double? Load, long? Used, long? Shared, long? Total, double? Temperature, double? Power, double? PowerLimit, double? PowerShare,
    int? Clock, int? MemoryClock, int? Fan, int? Turns, int? Lanes, int? Generation, string? HeldBack);

public sealed record CardProgram(string Name, long Memory);

public sealed record CardState(
    string Id, string Name, string? Maker, long Memory, CardFacts Facts, CardLive Live, IReadOnlyList<CardProgram> Programs, long? Room);

/// <summary>A line with a name and a value that can change.</summary>
public sealed partial class Fact(string name, bool isFirst) : INotifyPropertyChanged
{
    public event PropertyChangedEventHandler? PropertyChanged;

    public string Name { get; } = name;

    public Thickness Edge { get; } = new(0, isFirst ? 0 : 1, 0, 0);

    public string Value
    {
        get;
        set
        {
            if (field != value)
            {
                field = value;
                PropertyChanged?.Invoke(this, new(nameof(Value)));
            }
        }
    } = "";
}

/// <summary>What the graphics card is and what it is doing. It is only watched while this page can be seen.</summary>
public sealed partial class CardPage : UserControl
{
    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web);

    private static readonly TimeSpan Pace = TimeSpan.FromSeconds(1);

    /// <summary>After a longer break the curves start again, because they have no gaps.</summary>
    private static readonly TimeSpan Break = TimeSpan.FromSeconds(5);

    /// <summary>A reason that comes and goes is shown until it has been gone for so many seconds.</summary>
    private const int Calm = 5;

    private const long Spilled = 3L << 29;

    private readonly DispatcherTimer timer = new() { Interval = Pace };
    private readonly ObservableCollection<Fact> facts = [];
    private readonly ObservableCollection<Fact> programs = [];

    private EngineClient? engine;
    private IReadOnlyList<CardState> cards = [];
    private string? chosen;
    private DateTime last;
    private string shownNames = "";
    private bool isShown;
    private bool isAsking;
    private bool isFilling;
    private string? heldBack;
    private int calmFor;

    public CardPage()
    {
        InitializeComponent();
        FactList.ItemsSource = facts;
        ProgramList.ItemsSource = programs;
        timer.Tick += async (_, _) => await LookAsync();
    }

    public void Start(EngineClient client) => engine = client;

    /// <summary>The page is in front of the person, or no longer.</summary>
    public async void Watch(bool isVisible)
    {
        if (isShown == isVisible)
        {
            return;
        }

        isShown = isVisible;
        if (isVisible)
        {
            CopyText.Text = Text.Get("CardCopy/Text");
            timer.Start();
            await LookAsync();
        }
        else
        {
            timer.Stop();
        }
    }

    private static string Percent(double value) => Text.Get("Card_Percent", Math.Round(value));

    private static string Number(double value) => value.ToString("0.0", CultureInfo.CurrentCulture);

    /// <summary>In the units of Windows and of the box, unlike the size of files.</summary>
    private static double Gigabytes(long bytes) => bytes / (double)(1 << 30);

    private static string Amount(long bytes) =>
        bytes >= 1 << 30 ? $"{Number(Gigabytes(bytes))} GB" : $"{bytes >> 20} MB";

    private async Task LookAsync()
    {
        if (isAsking || engine is null)
        {
            return;
        }

        isAsking = true;
        Busy.IsActive = cards.Count == 0 && !Problem.IsOpen && NothingText.Visibility == Visibility.Collapsed;
        try
        {
            var answer = await engine.SendAsync("cards");
            cards = answer!["cards"].Deserialize<CardState[]>(Format)!.OrderByDescending(card => card.Memory).ToList();
            Problem.IsOpen = false;
            Fill();
        }
        catch (EngineException error)
        {
            Problem.Message = Text.Error(error.Kind);
            Problem.IsOpen = true;
        }
        finally
        {
            Busy.IsActive = isAsking = false;
        }
    }

    private void Fill()
    {
        NothingText.Visibility = cards.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        Body.Visibility = cards.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        if (cards.Count == 0)
        {
            return;
        }

        var names = cards.Select((card, at) => cards.Take(at).Any(other => other.Name == card.Name) ? $"{card.Name} ({at + 1})" : card.Name).ToList();
        var at = Math.Max(cards.ToList().FindIndex(card => card.Id == chosen), 0);
        var shown = string.Join('|', cards.Zip(names, (card, name) => card.Id + name));
        if (shown != shownNames)
        {
            shownNames = shown;
            isFilling = true;
            CardBox.ItemsSource = names;
            CardBox.SelectedIndex = at;
            isFilling = false;
            CardBox.Visibility = names.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
        }

        var now = DateTime.UtcNow;
        if (chosen != cards[at].Id || now - last > Break)
        {
            chosen = cards[at].Id;
            Forget();
        }

        last = now;
        Show(cards[at]);
    }

    private void OnCardChosen(object sender, SelectionChangedEventArgs e)
    {
        if (!isFilling && CardBox.SelectedIndex is >= 0 and var at && at < cards.Count)
        {
            chosen = cards[at].Id;
            Forget();
            Fill();
        }
    }

    private void Forget()
    {
        foreach (var graph in (Graph[])[LoadGraph, MemoryGraph, HeatGraph, PowerGraph])
        {
            graph.Clear();
        }

        foreach (var tile in (Border[])[LoadTile, MemoryTile, HeatTile, PowerTile])
        {
            tile.Visibility = Visibility.Collapsed;
        }

        heldBack = null;
        facts.Clear();
        programs.Clear();
    }

    private void Show(CardState card)
    {
        var (live, total) = (card.Live, card.Live.Total ?? card.Memory);
        NameText.Text = card.Name;
        AboutText.Text = string.Join(" · ", ((string?[])
        [
            card.Maker,
            Text.Get("Card_Size", Math.Ceiling(Gigabytes(total))),
            card.Facts.Driver is { } driver ? Text.Get("Card_Driver", driver) : null,
        ]).OfType<string>());

        Tell(LoadTile, LoadText, LoadMore, LoadGraph, live.Load / 100, live.Load is { } load ? Percent(load) : null,
            live.Clock is { } clock ? $"{clock} MHz" : "");
        Tell(MemoryTile, MemoryText, MemoryMore, MemoryGraph, live.Used / (double)Math.Max(total, 1),
            live.Used is { } used ? $"{Number(Gigabytes(used))} GB" : null, Text.Get("Card_Of", Number(Gigabytes(total))));
        // The curve ends where every card has long begun to slow down.
        Tell(HeatTile, HeatText, HeatMore, HeatGraph, live.Temperature / 100,
            live.Temperature is { } heat ? $"{Math.Round(heat)} °C" : null,
            live.Turns is { } turns ? Text.Get("Card_Turns", turns)
            : live.Fan is { } fan ? fan == 0 ? Text.Get("Card_FanOff") : Text.Get("Card_Fan", Percent(fan)) : "");
        var limit = live.PowerLimit is > 0 ? live.PowerLimit : null;
        Tell(PowerTile, PowerText, PowerMore, PowerGraph, limit is null ? live.PowerShare / 100 : live.Power / limit,
            live.Power is { } power ? $"{Math.Round(power)} W" : live.PowerShare is { } share ? Percent(share) : null,
            live.Power is null ? Text.Get("Card_PowerShare") : limit is { } most ? Text.Get("Card_Most", Math.Round(most)) : "");
        ArrangeTiles();

        ShowSlow(live, total);
        RoomCard.Visibility = card.Room is null ? Visibility.Collapsed : Visibility.Visible;
        if (card.Room is { } room)
        {
            RoomText.Text = room < 300_000_000 ? Text.Get("Card_RoomNone") : Text.Get("Card_Room", Text.Size(room));
        }

        Put(facts, Describe(card));
        Put(programs, card.Programs.Select(program => (program.Name, Amount(program.Memory))));
        ProgramsPart.Visibility = programs.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        ArrangeLists();
    }

    /// <summary>A tile stays once the card has answered, so that the page does not jump.</summary>
    private static void Tell(Border tile, TextBlock main, TextBlock more, Graph graph, double? share, string? text, string extra)
    {
        if (text is null)
        {
            (main.Text, more.Text) = ("–", "");
            return;
        }

        tile.Visibility = Visibility.Visible;
        (main.Text, more.Text) = (text, extra);
        graph.Visibility = share is null ? Visibility.Collapsed : Visibility.Visible;
        if (share is { } value)
        {
            graph.Add(value);
        }
    }

    private void ShowSlow(CardLive live, long total)
    {
        // What has no room on the card goes into the ordinary memory. A little is always there.
        var isSpilling = live.Shared > Spilled && live.Used > total / 10 * 9;
        // An idle card also saves power.
        var reason = live.HeldBack == "heat" ? "heat" : isSpilling ? "spill" : live.Load < 50 ? null : live.HeldBack;
        calmFor = reason is null ? calmFor + 1 : 0;
        if (reason is not null || calmFor >= Calm)
        {
            heldBack = reason;
        }

        if (heldBack is not null)
        {
            Slow.Severity = heldBack == "power" ? InfoBarSeverity.Informational : InfoBarSeverity.Warning;
            Slow.Message = Text.Get(heldBack switch
            {
                "heat" => "Card_SlowHeat",
                "spill" => "Card_SlowSpill",
                _ => "Card_SlowPower",
            });
        }

        Slow.IsOpen = heldBack is not null;
    }

    private static IEnumerable<(string, string)> Describe(CardState card)
    {
        var (facts, live) = (card.Facts, card.Live);
        static string? Clock(int? now, int? most) =>
            now is null ? most is null ? null : $"{most} MHz"
            : most is null ? $"{now} MHz" : Text.Get("Card_Clocks", now, most);
        static string? Link(int? generation, int? lanes) => generation is null || lanes is null ? null : $"PCIe {generation}.0 x{lanes}";
        var (link, best) = (Link(live.Generation, live.Lanes), Link(facts.Generation, facts.Lanes));
        (string Key, string? Value)[] all =
        [
            ("Card_FactMemory", $"{Number(Gigabytes(live.Total ?? card.Memory))} GB"),
            ("Card_FactShared", live.Shared is { } shared ? Amount(shared) : null),
            ("Card_FactArchitecture", facts.Architecture),
            ("Card_FactCores", facts.Cores?.ToString("N0", CultureInfo.CurrentCulture)),
            ("Card_FactBus", facts.Bus is { } bus ? $"{bus} bit" : null),
            ("Card_FactClock", Clock(live.Clock, facts.Fastest)),
            ("Card_FactMemoryClock", Clock(live.MemoryClock, facts.FastestMemory)),
            ("Card_FactLink", link is null || best is null || link == best ? link ?? best : Text.Get("Card_Link", link, best)),
            ("Card_FactDriver", facts.Driver),
            ("Card_FactCuda", facts.Cuda),
            ("Card_FactFirmware", facts.Firmware),
        ];
        return all.Where(fact => fact.Value is not null).Select(fact => (Text.Get(fact.Key), fact.Value!));
    }

    /// <summary>Changes only what is different, so that selected text stays selected.</summary>
    private static void Put(ObservableCollection<Fact> list, IEnumerable<(string Name, string Value)> wanted)
    {
        var lines = wanted.ToList();
        if (!list.Select(fact => fact.Name).SequenceEqual(lines.Select(line => line.Name)))
        {
            list.Clear();
            foreach (var (name, _) in lines)
            {
                list.Add(new Fact(name, isFirst: list.Count == 0));
            }
        }

        foreach (var (fact, line) in list.Zip(lines))
        {
            fact.Value = line.Value;
        }
    }

    private void OnCopy(object sender, RoutedEventArgs e)
    {
        var lines = facts.Select(fact => $"{fact.Name}: {fact.Value}").Prepend(NameText.Text);
        var data = new DataPackage();
        data.SetText(string.Join(Environment.NewLine, lines));
        Clipboard.SetContent(data);
        CopyText.Text = Text.Get("Card_Copied");
    }

    private void OnSizeChanged(object sender, SizeChangedEventArgs e)
    {
        ArrangeTiles();
        ArrangeLists();
    }

    /// <summary>In a narrow window there are two in a row.</summary>
    private void ArrangeTiles()
    {
        var shown = ((Border[])[LoadTile, MemoryTile, HeatTile, PowerTile]).Where(tile => tile.Visibility == Visibility.Visible).ToList();
        SilentText.Visibility = shown.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        SpanText.Visibility = shown.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
        var perRow = Tiles.ActualWidth is > 0 and < 720 ? 2 : Math.Max(shown.Count, 1);
        for (var column = 0; column < 4; column++)
        {
            Tiles.ColumnDefinitions[column].Width = column < perRow ? new(1, GridUnitType.Star) : new(0);
        }

        // Empty columns have a space before them too.
        Tiles.Margin = new(0, 0, -Tiles.ColumnSpacing * (4 - perRow), 0);
        Tiles.RowSpacing = shown.Count > perRow ? 12 : 0;
        foreach (var (at, tile) in shown.Index())
        {
            Grid.SetColumn(tile, at % perRow);
            Grid.SetRow(tile, at / perRow);
        }
    }

    private void ArrangeLists()
    {
        var isWide = Lists.ActualWidth >= 720 && ProgramsPart.Visibility == Visibility.Visible;
        Lists.ColumnDefinitions[1].Width = isWide ? new(1, GridUnitType.Star) : new(0);
        Lists.ColumnSpacing = isWide ? 24 : 0;
        Grid.SetColumn(ProgramsPart, isWide ? 1 : 0);
        // What is happening now comes before what never changes.
        Grid.SetRow(FactsPart, isWide ? 0 : 1);
    }
}
