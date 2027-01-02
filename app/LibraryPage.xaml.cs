// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Gigaraft;

/// <summary>The models on this computer, and whether they are intact.</summary>
public sealed partial class LibraryPage : UserControl
{
    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web);

    /// <summary>A repair asks the site first, and a slow disk may have to wake up.</summary>
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(70);

    private static readonly string[] Orders = ["newest", "size", "name"];

    private readonly DispatcherTimer timer = new() { Interval = TimeSpan.FromSeconds(1) };
    private EngineClient? engine;
    private bool isLoading;
    private bool isOrdering;
    private int rounds;

    public LibraryPage()
    {
        InitializeComponent();
        foreach (var order in Orders)
        {
            OrderBox.Items.Add(new ComboBoxItem { Tag = order, Content = Text.Get("LibraryOrder_" + order) });
        }

        OrderBox.SelectedIndex = 0;
        timer.Tick += OnTick;
    }

    /// <summary>The user wants to see the page of this repository.</summary>
    public event Action<string>? Chosen;

    /// <summary>The user wants to look for models that are here already.</summary>
    public event Action? Scanning;

    public ObservableCollection<LibraryItem> Items { get; } = [];

    /// <summary>Asks the user a question with these texts and this amount.</summary>
    public Func<string, string, Task<bool>>? Confirm { get; set; }

    public void Start(EngineClient client) => engine = client;

    /// <summary>Called whenever the page becomes visible.</summary>
    public async void Enter()
    {
        Message.IsOpen = false;
        timer.Start();
        await LoadAsync();
    }

    private async void OnTick(object? sender, object e)
    {
        if (Visibility != Visibility.Visible)
        {
            timer.Stop();
            return;
        }

        // The files can also change without us. That is looked at less often.
        if (Items.Any(item => item.IsChecking) || ++rounds % 3 == 0)
        {
            await LoadAsync();
        }
    }

    private async Task LoadAsync()
    {
        if (isLoading)
        {
            return;
        }

        isLoading = true;
        try
        {
            var answer = await engine!.SendAsync("library", patience: Patience);
            Show(answer.Deserialize<List<LibraryModel>>(Format)!);
            foreach (var item in Items.Where(item => item.IsOpen).ToList())
            {
                await LoadFilesAsync(item);
            }
        }
        catch (EngineException)
        {
            // The window says it when the connection is lost, and the next round asks again.
        }
        finally
        {
            isLoading = false;
        }
    }

    private async Task LoadFilesAsync(LibraryItem item)
    {
        var answer = await engine!.SendAsync("library-files", new() { ["model"] = item.Model.Id }, Patience);
        item.Show(answer.Deserialize<List<LibraryFile>>(Format)!);
    }

    private void Show(List<LibraryModel> models)
    {
        var known = Items.ToDictionary(item => item.Model.Id);
        foreach (var gone in Items.Where(item => !models.Any(model => model.Id == item.Model.Id)).ToList())
        {
            Items.Remove(gone);
        }

        foreach (var model in models)
        {
            if (known.TryGetValue(model.Id, out var item))
            {
                item.Update(model);
            }
            else
            {
                Items.Add(new(model));
            }
        }

        Sort();
        var isEmpty = Items.Count == 0;
        EmptyPanel.Visibility = isEmpty ? Visibility.Visible : Visibility.Collapsed;
        Card.Visibility = isEmpty ? Visibility.Collapsed : Visibility.Visible;
        Tools.Visibility = isEmpty ? Visibility.Collapsed : Visibility.Visible;
        OrderLabel.Visibility = OrderBox.Visibility = Items.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
        Summary.Text = isEmpty ? "" : Text.Get("Library_Summary", Items.Count, Text.Size(models.Where(model => !model.Away).Sum(model => model.Size)));
    }

    /// <summary>Moves only what is in the wrong place, so that the keyboard stays where it is.</summary>
    private void Sort()
    {
        var sorted = (Orders[Math.Max(0, OrderBox.SelectedIndex)] switch
        {
            "size" => Items.OrderByDescending(item => item.Model.Size).ThenByDescending(item => item.Model.Id),
            "name" => Items.OrderBy(item => item.Name, StringComparer.CurrentCultureIgnoreCase).ThenBy(item => item.Model.Id),
            _ => Items.OrderByDescending(item => item.Model.Id),
        }).ToList();
        for (var at = 0; at < sorted.Count; at++)
        {
            if (Items[at] != sorted[at])
            {
                Items.Move(Items.IndexOf(sorted[at]), at);
            }
        }
    }

    private void OnOrder(object sender, SelectionChangedEventArgs e) => Sort();

    private async void OnItemClick(object sender, ItemClickEventArgs e) => await ToggleAsync((LibraryItem)e.ClickedItem);

    private async void OnDetails(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            await ToggleAsync(item);
        }
    }

    private async Task ToggleAsync(LibraryItem item)
    {
        item.Toggle();
        if (item.IsOpen)
        {
            try
            {
                await LoadFilesAsync(item);
            }
            catch (EngineException error)
            {
                Say(InfoBarSeverity.Error, Text.Error(error.Kind));
            }
        }
    }

    private async void OnNext(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is not { } item)
        {
            return;
        }

        if (item.IsChecking)
        {
            await OrderAsync("stop-check", item);
        }
        else if (item is { IsNewer: true, IsOurs: false })
        {
            // Another program may be using the files, so the person downloads the new ones separately.
            Chosen?.Invoke(item.Model.Link);
        }
        else if (item.IsNewer)
        {
            await UpdateAsync(item);
        }
        else if (!item.IsRepairable)
        {
            await OrderAsync("check", item);
        }
        else if (Confirm is null || await Confirm("Repair", Text.Size(item.Model.ToRepair)))
        {
            if (await OrderAsync("repair", item) is { } answer && (int)answer["downloads"]! > 0)
            {
                var aside = (int)answer["aside"]!;
                var added = Text.Get("Library_Added");
                Say(InfoBarSeverity.Success, aside > 0 ? $"{added} {Text.Get("Library_Aside", aside)}" : added);
            }
        }
    }

    private void OnScan(object sender, RoutedEventArgs e) => Scanning?.Invoke();

    private async void OnCheck(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            await OrderAsync("check", item);
        }
    }

    private async void OnForget(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            await OrderAsync("forget", item);
        }
    }

    private void OnOpenPage(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            Chosen?.Invoke(item.Model.Link);
        }
    }

    private void OnOpenFolder(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is not { } item)
        {
            return;
        }

        if (!Directory.Exists(item.Folder))
        {
            Say(InfoBarSeverity.Warning, Text.Get("FolderGone"));
            return;
        }

        // Explorer has its own rules for quotes. A path cannot contain any.
        var explorer = new ProcessStartInfo("explorer.exe") { UseShellExecute = false, Arguments = $"\"{item.Folder}\"" };
        Process.Start(explorer)?.Dispose();
    }

    private async Task<JsonNode?> OrderAsync(string action, LibraryItem item)
    {
        if (isOrdering)
        {
            return null;
        }

        isOrdering = true;
        Message.IsOpen = false;
        try
        {
            var answer = await engine!.SendAsync(action, new() { ["model"] = item.Model.Id }, Patience);
            await LoadAsync();
            return answer;
        }
        catch (EngineException error)
        {
            Say(InfoBarSeverity.Error, Text.Error(error.Kind));
            return null;
        }
        finally
        {
            isOrdering = false;
        }
    }

    private void Say(InfoBarSeverity severity, string text)
    {
        Message.ActionButton = null;
        Message.Severity = severity;
        Message.Message = text;
        Message.IsOpen = true;
    }

    private static LibraryItem? ItemOf(object? sender) => (sender as FrameworkElement)?.DataContext as LibraryItem;
}
