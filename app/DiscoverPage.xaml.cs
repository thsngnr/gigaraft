// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Collections.ObjectModel;
using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.System;

namespace Gigaraft;

/// <summary>New models, and a search on the site.</summary>
public sealed partial class DiscoverPage : UserControl
{
    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web);

    /// <summary>Long enough that not every letter becomes a request.</summary>
    private static readonly TimeSpan Pause = TimeSpan.FromMilliseconds(500);

    /// <summary>The site itself may take up to a minute.</summary>
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(70);

    /// <summary>After this the page asks again, for a window that stays open for days.</summary>
    private static readonly TimeSpan Fresh = TimeSpan.FromHours(1);

    /// <summary>What the site calls them. It is asked about each, or few would be among the best known models.</summary>
    private static readonly Dictionary<string, string[]> Tasks = new()
    {
        ["image"] = ["text-to-image", "image-to-image", "text-to-3d", "image-to-3d"],
        ["audio"] = ["text-to-speech", "automatic-speech-recognition", "text-to-audio", "audio-to-audio", "audio-text-to-text"],
        ["video"] = ["text-to-video", "image-to-video", "image-text-to-video", "video-to-video"],
    };

    /// <summary>How many results of the site are measured when only fitting ones are wanted. Each costs it a request.</summary>
    private const int MeasuredResults = 100;

    /// <summary>As many as the engine asks for at once, so that one slow answer holds up few others.</summary>
    private const int BatchSize = 8;

    private static readonly TimeSpan Moment = TimeSpan.FromMilliseconds(250);

    private static readonly string[] Fittings = ["all", "no", "card"];

    private readonly Dictionary<string, (DateTime Time, Shown Shown)> cache = [];

    /// <summary>Rows that came into view and whose size nobody knows yet.</summary>
    private readonly List<ModelRow> unmeasured = [];

    /// <summary>Rows whose size could not be read once. They get a second chance.</summary>
    private readonly HashSet<ModelRow> failed = [];

    /// <summary>Rows that have to wait, because the site has been asked too much.</summary>
    private readonly HashSet<ModelRow> postponed = [];

    private readonly DispatcherTimer measureTimer = new() { Interval = Moment };
    private Machine? machine;
    private DateTime busyUntil;
    private bool isMeasuring;
    private EngineClient? engine;
    private Settings? settings;
    private Shown current = new([], "", IsSite: true);
    private DateTime loaded;
    private int latest;
    private string category = "";
    private string count = "";

    /// <summary>Our list has an order of its own. The site has none, so there it begins with the best known.</summary>
    private string listOrder = "recommended";

    private string siteOrder = "downloads";
    private bool isArranging;

    /// <summary>The search has led away from our list, which cannot be searched.</summary>
    private bool isAwayFromList;

    /// <summary>All rows that are shown if they fit.</summary>
    private List<ModelRow> wanted = [];

    public DiscoverPage()
    {
        InitializeComponent();
        ShowOrders();
        foreach (var fitting in Fittings)
        {
            FitBox.Items.Add(new ComboBoxItem { Tag = fitting, Content = Text.Get("Fitting_" + fitting) });
        }

        measureTimer.Tick += OnMeasure;
    }

    /// <param name="IsSite">Our own list otherwise.</param>
    private sealed record Shown(List<ModelRow> Rows, string Source, bool IsSite);

    /// <summary>The user wants to see this repository.</summary>
    public event Action<string>? Chosen;

    public void Start(EngineClient client, Settings choices)
    {
        (engine, settings) = (client, choices);
        GgufBox.IsChecked = !choices.AnyFormat;
        FitBox.SelectedIndex = Math.Max(0, Array.IndexOf(Fittings, choices.Fitting));
    }

    /// <summary>Called whenever the page becomes visible.</summary>
    public async void Enter()
    {
        SearchBox.Focus(FocusState.Programmatic);
        if (current.Rows.Count == 0 || DateTime.UtcNow - loaded > Fresh)
        {
            await LoadAsync(wait: false);
        }
    }

    /// <summary>Looks for this model in the format that most programs open.</summary>
    public void FindGguf(string repo)
    {
        // Names of other formats would hide what is wanted.
        var name = Regex.Replace(repo[(repo.IndexOf('/') + 1)..], @"[-_](mlx|awq|gptq|fp8|fp16|bf16|dwq|int[48]|[2-8]-?bit)(?=[-_]|$)", "", RegexOptions.IgnoreCase);
        (category, AllButton.IsChecked) = ("", true);
        FitBox.SelectedIndex = 0;
        GgufBox.IsChecked = true;
        settings!.AnyFormat = false;
        settings.Save();
        HuggingFaceButton.IsChecked = true;
        SearchBox.Text = name;
    }

    private string Query => SearchBox.Text.Trim();

    private bool OnlyGguf => GgufBox.IsChecked == true;

    /// <summary>Whether rows are hidden because of their size.</summary>
    private bool IsFitting => FitBox.SelectedIndex > 0 && CanFit;

    /// <summary>For the other kinds nobody can say how much memory they need.</summary>
    private bool CanFit => category is "" or "text";

    private bool IsWaiting => DateTime.UtcNow < busyUntil;

    private bool IsSearch => Query.Length >= 2;

    /// <summary>Whether the site answers, and not our own list.</summary>
    private bool IsSite => IsSearch || NewButton.IsChecked != true;

    private bool IsModelScope => ModelScopeButton.IsChecked == true;

    private string SiteName => IsModelScope ? "ModelScope" : "Hugging Face";

    private string Order
    {
        get => IsSite ? siteOrder : listOrder;
        set => _ = IsSite ? siteOrder = value : listOrder = value;
    }

    private async void OnTextChanged(object sender, TextChangedEventArgs e) => await LoadAsync(wait: true);

    private async void OnGgufChanged(object sender, RoutedEventArgs e)
    {
        settings!.AnyFormat = !OnlyGguf;
        settings.Save();
        await ArrangeAsync();
    }

    private void OnFitChosen(object sender, SelectionChangedEventArgs e)
    {
        var chosen = FitBox.SelectedIndex > 0 ? Fittings[FitBox.SelectedIndex] : null;
        if (settings is null || chosen == settings.Fitting)
        {
            return;
        }

        settings.Fitting = chosen;
        settings.Save();
        if (!Busy.IsActive && !Problem.IsOpen)
        {
            Display();
        }
    }

    private async void OnScope(object sender, RoutedEventArgs e)
    {
        // The first choice is made while the page is being built.
        if (engine is not null && !isArranging)
        {
            isAwayFromList = false;
            await LoadAsync(wait: false);
        }
    }

    private async void OnColumn(object sender, RoutedEventArgs e) => await SortAsync((string)((Button)sender).Tag);

    private async void OnOrderChosen(object sender, SelectionChangedEventArgs e)
    {
        if (!isArranging && OrderBox.SelectedItem is ComboBoxItem { Tag: string order })
        {
            await SortAsync(order);
        }
    }

    private void OnClear(object sender, RoutedEventArgs e)
    {
        GgufBox.IsChecked = false;
        FitBox.SelectedIndex = 0;
        // Set before the button, so that the list is only arranged once.
        category = "";
        AllButton.IsChecked = true;
        OnGgufChanged(sender, e);
        SearchBox.Focus(FocusState.Programmatic);
    }

    private async Task SortAsync(string order)
    {
        // While somebody types, the box can still offer what belongs to our list.
        if (order != Order && !(IsSite && order == "recommended"))
        {
            Order = order;
            ShowOrders();
            await ArrangeAsync();
        }
    }

    /// <summary>Our list is complete here. The site has to be asked, because it only gives the first ones.</summary>
    private async Task ArrangeAsync()
    {
        if (IsSite || current.IsSite)
        {
            await LoadAsync(wait: false);
        }
        else
        {
            Display();
        }
    }

    private async void OnTryAgain(object sender, RoutedEventArgs e) => await LoadAsync(wait: false);

    private async void OnCategory(object sender, RoutedEventArgs e)
    {
        var chosen = ((RadioButton)sender).Tag as string ?? "";
        if (engine is not null && chosen != category)
        {
            category = chosen;
            await ArrangeAsync();
        }
    }

    private void OnSizeChanged(object sender, SizeChangedEventArgs e)
    {
        var isNarrow = e.NewSize.Width < 760;
        List.ItemTemplate = (DataTemplate)Resources[isNarrow ? "NarrowRow" : "WideRow"];
        foreach (var column in (FrameworkElement[])[SizeColumn, DateColumn, DownloadsColumn, LikesColumn])
        {
            column.Visibility = isNarrow ? Visibility.Collapsed : Visibility.Visible;
        }

        Grid.SetColumnSpan(Count, isNarrow ? 6 : 1);
        var isTight = e.NewSize.Width < 540;
        Grid.SetRow(GgufBox, isTight ? 1 : 0);
        Grid.SetColumn(GgufBox, isTight ? 0 : 1);
        GgufBox.HorizontalAlignment = isTight ? HorizontalAlignment.Left : HorizontalAlignment.Right;

        // Next to the order if there is room, otherwise below the kinds. In a small window both
        // boxes get a row of their own, because the sites need the whole width.
        var width = e.NewSize.Width;
        var isSmall = width < 600;
        var isBelow = isNarrow && !isSmall;
        var place = isBelow ? Filters : Orders;
        if (FitBox.Parent != place)
        {
            ((Grid)FitBox.Parent).Children.Remove(FitBox);
            place.Children.Add(FitBox);
        }
        Grid.SetRow(FitBox, isNarrow ? 1 : 0);
        Grid.SetColumn(FitBox, isNarrow ? 0 : 1);
        Grid.SetColumnSpan(FitBox, isBelow ? 2 : 1);
        FitBox.HorizontalAlignment = isSmall ? HorizontalAlignment.Left : HorizontalAlignment.Right;
        Grid.SetRow(OrderLabel, isSmall ? 1 : 0);
        Grid.SetRow(OrderBox, isSmall ? 1 : 0);
        Grid.SetColumnSpan(Scopes, isSmall ? 4 : 1);
        OrderLabel.Visibility = width is < 500 or (>= 600 and < 670) or (>= 760 and < 860)
            ? Visibility.Collapsed : Visibility.Visible;

        // In a low window the models need the space more than the title does.
        var isLow = e.NewSize.Height < 480;
        TitleRow.Visibility = isLow ? Visibility.Collapsed : Visibility.Visible;
        Tools.Spacing = isLow ? 6 : 16;
        Tools.Margin = new(28, isLow ? 8 : 20, 28, 0);
        Columns.Margin = new(45, isLow ? 4 : 10, 45, 4);
        Card.Margin = new(28, 0, 28, isLow ? 10 : 24);
        ShowCount();
    }

    private async void OnKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter)
        {
            e.Handled = true;
            await LoadAsync(wait: false);
        }
    }

    private void OnItemClick(object sender, ItemClickEventArgs e) => Chosen?.Invoke(((ModelRow)e.ClickedItem).Repo);

    private async Task LoadAsync(bool wait)
    {
        // Only the answer to the newest question may be shown.
        var turn = ++latest;
        var query = Query;
        if (wait && query.Length > 0)
        {
            await Task.Delay(Pause);
            if (turn != latest)
            {
                return;
            }
        }

        if (query.Contains("huggingface.co/", StringComparison.OrdinalIgnoreCase)
            || query.Contains("modelscope.cn/models/", StringComparison.OrdinalIgnoreCase)
            || query.StartsWith("hf.co/", StringComparison.OrdinalIgnoreCase)
            || query.Contains("//hf.co/", StringComparison.OrdinalIgnoreCase))
        {
            SearchBox.Text = "";
            Chosen?.Invoke(query.Contains("://") ? query : "https://" + query);
            return;
        }

        ShowScopes();
        ShowOrders();
        Problem.IsOpen = false;
        EmptyPanel.Visibility = Visibility.Collapsed;
        Busy.IsActive = true;
        // What is there now does not belong to the new question.
        Card.Opacity = 0.4;
        try
        {
            var found = IsSite ? await SearchAsync(IsSearch ? query : "") : await NewAsync();
            if (turn == latest)
            {
                (current, loaded) = (found, DateTime.UtcNow);
                Display();
            }
        }
        catch (EngineException error) when (turn == latest)
        {
            current = new([], "", IsSite: true);
            List.ItemsSource = null;
            Card.Visibility = Visibility.Collapsed;
            count = Source.Text = "";
            ShowCount();
            Problem.Message = Text.Error(error.Kind);
            Problem.IsOpen = true;
        }
        catch (EngineException)
        {
            // Nobody waits for this answer any more.
        }
        finally
        {
            if (turn == latest)
            {
                Busy.IsActive = false;
                Card.Opacity = 1;
            }
        }
    }

    private void ShowScopes()
    {
        isArranging = true;
        if (IsSearch && NewButton.IsChecked == true)
        {
            (HuggingFaceButton.IsChecked, isAwayFromList) = (true, true);
        }
        else if (!IsSearch && isAwayFromList)
        {
            (NewButton.IsChecked, isAwayFromList) = (true, false);
        }

        NewButton.Visibility = IsSearch ? Visibility.Collapsed : Visibility.Visible;
        isArranging = false;
    }

    private void Display()
    {
        var all = current.Rows;
        var fitting = all.Where(row => (category.Length == 0 || row.Category == category) && (!OnlyGguf || row.IsGguf));
        // Equal ones stay in the order of the list. The site has sorted already.
        var shown = (IsSite ? fitting : listOrder switch
        {
            "newest" => fitting.OrderByDescending(row => row.Day),
            "downloads" => fitting.OrderByDescending(row => row.Entry.Downloads),
            "likes" => fitting.OrderByDescending(row => row.Entry.Likes),
            _ => fitting,
        }).ToList();
        Source.Text = current.Source;
        count = shown.Count == all.Count || IsSite
            ? Text.Get("Discover_Count", shown.Count)
            : Text.Get("Discover_CountOf", shown.Count, all.Count);
        unmeasured.Clear();
        failed.Clear();
        postponed.Clear();
        FitBox.IsEnabled = CanFit;
        if (!CanFit && FitBox.SelectedIndex > 0)
        {
            count += " · " + Text.Get("Discover_NoEstimate");
        }

        wanted = [];
        if (IsFitting)
        {
            var isCut = IsSite && shown.Count > MeasuredResults;
            wanted = isCut ? shown[..MeasuredResults] : shown;
            shown = [.. wanted.Where(IsShown)];
            count = CountFitting(shown.Count, isCut);
            unmeasured.AddRange(wanted.Where(row => row.Measured is null));
            MeasureSoon(Moment);
        }

        Measuring.IsActive = IsFitting && unmeasured.Count > 0 && !IsWaiting;
        // A new list also begins at the top.
        List.ItemsSource = new ObservableCollection<ModelRow>(shown);
        ShowCount();
        var isEmpty = shown.Count == 0;
        Card.Visibility = isEmpty ? Visibility.Collapsed : Visibility.Visible;
        EmptyPanel.Visibility = isEmpty && !Problem.IsOpen && !Measuring.IsActive ? Visibility.Visible : Visibility.Collapsed;
        EmptyText.Text = Text.Get(all.Count == 0 && !IsSite ? "Discover_NoList" : "Discover_Nothing");
        ClearButton.Visibility = (all.Count > 0 || IsSite) && (OnlyGguf || IsFitting || category.Length > 0) ? Visibility.Visible : Visibility.Collapsed;
    }

    /// <summary>A size that nobody knows is no reason to hide something, unless only fitting ones are wanted.</summary>
    private bool IsShown(ModelRow row) => settings!.Fitting switch
    {
        "no" => row.Measured?.Fit != "no",
        "card" => row.Measured?.Fit == "card",
        _ => true,
    };

    private void OnRowShown(ListViewBase sender, ContainerContentChangingEventArgs e)
    {
        if (e.Item is not ModelRow { Measured: null } row)
        {
            return;
        }

        if (e.InRecycleQueue)
        {
            // Nobody sees it any more. With a filter all of them matter.
            if (!IsFitting)
            {
                unmeasured.Remove(row);
            }
        }
        else if (!unmeasured.Contains(row))
        {
            unmeasured.Add(row);
            MeasureSoon(Moment);
        }
    }

    private void MeasureSoon(TimeSpan delay)
    {
        measureTimer.Stop();
        // The engine still knows many sizes while the site has to be left alone.
        measureTimer.Interval = IsWaiting && unmeasured.All(postponed.Contains) ? busyUntil - DateTime.UtcNow + Moment : delay;
        measureTimer.Start();
    }

    private string CountFitting(int fitting, bool isCut) =>
        Text.Get(isCut ? "Discover_FittingFirst" : "Discover_Fitting", fitting, wanted.Count, machine?.Short() ?? "").TrimEnd(' ', '·');

    /// <summary>Waits a moment after a row has come into view, because many others may follow.</summary>
    private async void OnMeasure(object? sender, object e)
    {
        measureTimer.Stop();
        if (isMeasuring || unmeasured.Count == 0)
        {
            return;
        }

        if (!IsWaiting)
        {
            postponed.Clear();
        }

        // What came last is what the user sees now. With a filter the order of the list matters.
        var batch = (IsFitting ? unmeasured : unmeasured.AsEnumerable().Reverse())
            .Where(row => !postponed.Contains(row)).Take(BatchSize).ToList();
        if (batch.Count == 0)
        {
            MeasureSoon(Moment);
            return;
        }

        isMeasuring = true;
        unmeasured.RemoveAll(batch.Contains);
        var turn = latest;
        var missing = batch;
        try
        {
            var repos = new JsonArray([.. batch.Select(row => row.Repo).Distinct().Select(repo => JsonValue.Create(repo))]);
            var answer = await engine!.SendAsync("sizes", new() { ["repos"] = repos }, Patience);
            machine = answer!["machine"].Deserialize<Machine>(Format);
            missing = [];
            foreach (var row in batch)
            {
                if (answer["found"]![row.Repo].Deserialize<ModelSize>(Format) is { } size)
                {
                    row.Measure(size);
                }
                else
                {
                    missing.Add(row);
                }
            }

            if ((long?)answer["wait"] is { } seconds)
            {
                busyUntil = DateTime.UtcNow.AddSeconds(seconds);
            }
        }
        catch (EngineException)
        {
            // None of them is known now.
        }
        finally
        {
            isMeasuring = false;
        }

        foreach (var row in missing)
        {
            if (!IsWaiting && !failed.Add(row))
            {
                row.Measure(null);
            }
            else if (turn == latest && IsNeeded(row) && !unmeasured.Contains(row))
            {
                unmeasured.Insert(IsFitting ? unmeasured.Count : 0, row);
                if (IsWaiting)
                {
                    postponed.Add(row);
                }
            }
        }

        if (IsFitting)
        {
            ShowFitting();
        }

        if (unmeasured.Count > 0)
        {
            MeasureSoon(missing.Count > 0 ? Moment * 4 : TimeSpan.FromMilliseconds(1));
        }
    }

    private bool IsNeeded(ModelRow row) => IsFitting ? wanted.Contains(row) : List.ContainerFromItem(row) is not null;

    /// <summary>Puts in what has turned out to fit, without moving the rest.</summary>
    private void ShowFitting()
    {
        if (List.ItemsSource is not ObservableCollection<ModelRow> rows)
        {
            return;
        }

        var at = 0;
        foreach (var row in wanted)
        {
            var isThere = at < rows.Count && rows[at] == row;
            if (IsShown(row))
            {
                if (!isThere)
                {
                    rows.Insert(at, row);
                }

                at++;
            }
            else if (isThere)
            {
                rows.RemoveAt(at);
            }
        }

        Measuring.IsActive = unmeasured.Count > 0 && !(IsWaiting && unmeasured.All(postponed.Contains));
        var isCut = IsSite && current.Rows.Count > MeasuredResults && wanted.Count == MeasuredResults;
        count = CountFitting(rows.Count, isCut);
        ShowCount();
        Card.Visibility = rows.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        EmptyPanel.Visibility = rows.Count == 0 && !Measuring.IsActive ? Visibility.Visible : Visibility.Collapsed;
        EmptyText.Text = Text.Get(IsWaiting && unmeasured.Count > 0 ? "Discover_SizesBusy" : "Discover_Nothing");
        ClearButton.Visibility = Visibility.Visible;
    }

    /// <summary>Also says what the list is, if that is not above it.</summary>
    private void ShowCount() =>
        Count.Text = TitleRow.Visibility == Visibility.Visible || Source.Text.Length == 0 ? count : $"{count} · {Source.Text}";

    /// <summary>The box and the titles of the columns say the same.</summary>
    private void ShowOrders()
    {
        string[] orders = IsSite ? ["newest", "downloads", "likes"] : ["recommended", "newest", "downloads", "likes"];
        isArranging = true;
        if (OrderBox.Items.Count != orders.Length)
        {
            OrderBox.Items.Clear();
            foreach (var order in orders)
            {
                OrderBox.Items.Add(new ComboBoxItem { Tag = order, Content = Text.Get("Order_" + order) });
            }
        }

        OrderBox.SelectedIndex = Array.IndexOf(orders, Order);
        isArranging = false;
        foreach (var column in (Button[])[DateColumn, DownloadsColumn, LikesColumn])
        {
            var order = (string)column.Tag;
            var isChosen = order == Order;
            var title = Text.Get("Column_" + order);
            column.Content = isChosen ? title + " ↓" : title;
            column.FontWeight = isChosen ? FontWeights.SemiBold : FontWeights.Normal;
            AutomationProperties.SetName(column, title);
            AutomationProperties.SetItemStatus(column, isChosen ? Text.Get("Column_Sorted") : "");
        }
    }

    private async Task<Shown> NewAsync()
    {
        var answer = await engine!.SendAsync("catalog", patience: Patience);
        machine = answer!["machine"].Deserialize<Machine>(Format);
        var found = new List<ModelRow>();
        foreach (var node in answer["entries"]!.AsArray())
        {
            var entry = node.Deserialize<ModelEntry>(Format)!;
            found.Add(ModelRow.FromCatalog(entry, (string?)node!["gguf"]));
        }

        var seconds = (long)answer["date"]!;
        var date = DateTimeOffset.FromUnixTimeSeconds(seconds).ToLocalTime().ToString("d", CultureInfo.CurrentCulture);
        return new(found, found.Count > 0 ? Text.Get("Discover_NewSource", date) : "", IsSite: false);
    }

    private async Task<Shown> SearchAsync(string query)
    {
        var tasks = Tasks.GetValueOrDefault(category, []);
        var key = $"{SiteName} {OnlyGguf} {siteOrder} {string.Join(',', tasks)} {query.ToLowerInvariant()}";
        if (!cache.TryGetValue(key, out var known) || DateTime.UtcNow - known.Time > TimeSpan.FromMinutes(10))
        {
            var request = new JsonObject
            {
                ["text"] = query,
                ["gguf"] = OnlyGguf,
                ["tasks"] = new JsonArray([.. tasks.Select(task => JsonValue.Create(task))]),
                ["order"] = siteOrder,
                ["site"] = IsModelScope ? "modelscope" : "huggingface",
            };
            var site = SiteName;
            var answer = await engine!.SendAsync("search", request, Patience);
            var found = new List<ModelRow>();
            foreach (var node in answer!["found"]!.AsArray())
            {
                found.Add(ModelRow.FromSearch(node.Deserialize<ModelEntry>(Format)!, (bool)node!["gguf"]!));
            }

            var source = answer["least"] is { } least
                ? Text.Get("Discover_Least", (long)least["downloads"]!, (long)least["likes"]!)
                : Text.Get((bool)answer["more"]! ? "Discover_First" : "Discover_All", site);
            if (cache.Count >= 30)
            {
                cache.Clear();
            }

            known = (DateTime.UtcNow, new(found, source, IsSite: true));
            cache[key] = known;
        }

        return known.Shown;
    }
}
