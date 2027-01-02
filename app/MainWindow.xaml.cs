// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Diagnostics;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.Windows.Storage.Pickers;
using Windows.System;

namespace Gigaraft;

public sealed partial class MainWindow : Window
{
    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web);

    /// <summary>A site may take up to a minute for its answer.</summary>
    private static readonly TimeSpan SitePatience = TimeSpan.FromSeconds(70);

    private readonly Settings settings;
    private readonly EngineClient engine = new();
    private readonly nint handle;
    private readonly Dictionary<long, DownloadItem> items = [];
    private readonly DispatcherTimer diskTimer = new() { Interval = TimeSpan.FromSeconds(15) };
    private Action? messageAction;
    private readonly DispatcherTimer endingTimer = new() { Interval = TimeSpan.FromSeconds(1) };
    private DateTime endsAt;
    private bool asking;

    public List<Section> Sections { get; } = Enum.GetValues<Group>().Select(group => new Section(group)).ToList();

    public MainWindow(Settings settings)
    {
        this.settings = settings;
        InitializeComponent();
        handle = WinRT.Interop.WindowNative.GetWindowHandle(this);

        Title = Text.Get("AppName");
        AppTitleBar.Title = Title;
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "Gigaraft.ico"));
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(AppTitleBar);
        ApplyTheme();

        var scale = Native.GetDpiForWindow(handle) / 96.0;
        AppWindow.Resize(new((int)(1040 * scale), (int)(720 * scale)));
        if (AppWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.PreferredMinimumWidth = (int)(560 * scale);
            presenter.PreferredMinimumHeight = (int)(400 * scale);
        }

        ShowFolder();
        ShowSpeed();
        diskTimer.Tick += (_, _) => ShowDisk();
        diskTimer.Start();
        Tabs.SelectedItem = DownloadsTab;
        Discover.Start(engine, settings);
        Discover.Chosen += OpenModel;
        Models.Start(engine);
        Card.Start(engine);
        // Nobody looks at the card while the window is minimized.
        VisibilityChanged += (_, e) => Card.Watch(e.Visible && Card.Visibility == Visibility.Visible);
        Models.Chosen += OpenModel;
        Models.Guide += OnGuideModel;
        Models.Scanning += () => Show(Scan);
        Scan.Start(engine);
        Activated += (_, change) =>
        {
            if (change.WindowActivationState != WindowActivationState.Deactivated && DownloadsPage.Visibility == Visibility.Visible)
            {
                LookForFiles();
            }
        };
        Scan.PickFolder = PickFolderAsync;
        Scan.Chosen += OpenModel;
        Scan.Left += () => Show(Models);
        Model.Guide += async offer => await GuideAsync(offer.Name, offer.Link, offer.Way, model: null);
        Models.MakeDialog = Dialog;
        Models.Ask = AskAsync;
        Models.PickFolder = PickFolderAsync;
        Models.WindowHandle = () => handle;
        Preferences.SignIn = SignInAsync;
        Model.SignIn = SignInAsync;
        Preferences.PickFolder = PickFolderAsync;
        Preferences.Reported += () => ReportAsync(Report.General());
        Model.Reported += (site, repo) => ReportAsync(Report.OfModel(site, repo));
        Models.Confirm = (key, amount) => ConfirmAsync(key, amount, isSafe: true);
        endingTimer.Tick += (_, _) => CountDown();
        Preferences.Start(engine, settings);
        Preferences.ChooseFolder = ChooseFolderAsync;
        Preferences.ThemeChanged += ApplyTheme;
        Model.Start(engine, settings);
        Model.ChooseFolder = ChooseFolderAsync;
        Model.Left += () => Show(PageOf(Tabs.SelectedItem));
        Model.Added += OnModelAdded;
        engine.Updated += OnUpdated;
        engine.ConnectionChanged += OnConnectionChanged;
        engine.EndingChanged += OnEndingChanged;
        engine.Left += Application.Current.Exit;
        AppWindow.Closing += OnClosing;
        Root.Loaded += (_, _) => LinkBox.Focus(FocusState.Programmatic);
        DownloadsPage.SizeChanged += (_, e) => Arrange(e.NewSize.Width);
        _ = engine.RunAsync();
    }

    private void OnTabChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args) =>
        Show(PageOf(args.SelectedItem));

    private FrameworkElement PageOf(object? tab) =>
        ReferenceEquals(tab, DiscoverTab) ? Discover
        : ReferenceEquals(tab, LibraryTab) ? Models
        : ReferenceEquals(tab, CardTab) ? Card
        : ReferenceEquals(tab, SettingsTab) ? Preferences
        : DownloadsPage;

    /// <summary>Not for the whole application, because that could not change while it runs.</summary>
    private void ApplyTheme()
    {
        Root.RequestedTheme = Enum.TryParse<ElementTheme>(settings.Theme, ignoreCase: true, out var theme) ? theme : ElementTheme.Default;
        AppWindow.TitleBar.PreferredTheme =
            Enum.TryParse<TitleBarTheme>(settings.Theme, ignoreCase: true, out var bar) ? bar : TitleBarTheme.UseDefaultAppMode;
    }

    private void OnPaneToggle(TitleBar sender, object args) => Tabs.IsPaneOpen = !Tabs.IsPaneOpen;

    private void OnPaneChanged(NavigationView sender, NavigationViewDisplayModeChangedEventArgs args) =>
        AppTitleBar.IsPaneToggleButtonVisible = args.DisplayMode == NavigationViewDisplayMode.Minimal;

    /// <summary>In a narrow window the folder gets its own line.</summary>
    private void Arrange(double width)
    {
        var isNarrow = width < 620;
        Grid.SetRow(FolderLine, isNarrow ? 1 : 0);
        Grid.SetColumn(FolderLine, isNarrow ? 0 : 1);
        Grid.SetColumnSpan(FolderLine, isNarrow ? 2 : 1);
        FolderLine.HorizontalAlignment = isNarrow ? HorizontalAlignment.Left : HorizontalAlignment.Right;
    }

    private void ShowFolder()
    {
        FolderText.Text = settings.DownloadFolder();
        ToolTipService.SetToolTip(FolderText, FolderText.Text);
        ShowDisk();
    }

    private async void ShowDisk()
    {
        var folder = settings.DownloadFolder();
        // A sleeping disk or a network folder can take a while.
        DiskText.Text = await Task.Run(() =>
        {
            try
            {
                var drive = new DriveInfo(Path.GetPathRoot(folder)!);
                return Text.Get("DiskFree", drive.Name.TrimEnd('\\'), Text.Size(drive.AvailableFreeSpace));
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException)
            {
                return "";
            }
        });
    }

    private void ShowSpeed()
    {
        var active = items.Values.Count(item => item.Group == Group.Active);
        var open = items.Values.Count(item => !item.IsCompleted);
        SpeedText.Text = Text.Get("PerSecond", Text.Size(items.Values.Sum(item => item.State.Speed)));
        ActiveText.Text = Text.Get("ActiveCount", active);
        SpeedText.Visibility = ActiveText.Visibility = active > 0 ? Visibility.Visible : Visibility.Collapsed;
        TurnOffBox.Visibility = TurnOffBox.IsChecked == true || items.Values.Any(item => item.IsBusy)
            ? Visibility.Visible
            : Visibility.Collapsed;
        Open.Value = open;
        Open.Visibility = open > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Show(FrameworkElement page)
    {
        foreach (var other in (FrameworkElement[])[DownloadsPage, Discover, Models, Model, Scan, Card, Preferences])
        {
            other.Visibility = other == page ? Visibility.Visible : Visibility.Collapsed;
        }

        Card.Watch(page == Card);
        if (page == Discover)
        {
            Discover.Enter();
        }
        else if (page == Models)
        {
            Models.Enter();
        }
        else if (page == Scan)
        {
            Scan.Enter();
        }
        else if (page == Preferences)
        {
            Preferences.Enter();
        }
        else if (page == DownloadsPage)
        {
            LinkBox.Focus(FocusState.Programmatic);
            LookForFiles();
        }
    }

    private void OpenModel(string repository) => OpenModel(repository, file: null);

    private async void OpenModel(string repository, string? file)
    {
        Show(Model);
        await Model.OpenAsync(repository, file);
    }

    private void OnModelAdded()
    {
        // The tab event does nothing if this tab was already selected.
        Tabs.SelectedItem = DownloadsTab;
        Show(DownloadsPage);
    }

    public void BringToFront()
    {
        if (AppWindow.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized } presenter)
        {
            presenter.Restore();
        }

        Activate();
        Native.SetForegroundWindow(handle);
    }

    private void OnUpdated(IReadOnlyList<DownloadState> changed, IReadOnlyList<long> removed, bool complete)
    {
        foreach (var state in changed)
        {
            if (items.TryGetValue(state.Id, out var item))
            {
                Update(item, state);
            }
            else
            {
                item = items[state.Id] = new(state);
                SectionOf(item).Take(item);
            }
        }

        foreach (var id in complete ? items.Keys.Except(changed.Select(state => state.Id)).ToList() : removed)
        {
            if (items.Remove(id, out var item))
            {
                SectionOf(item).Drop(item);
            }
        }

        EmptyPanel.Visibility = items.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        ShowSpeed();
        if (complete)
        {
            LookForFiles();
        }
    }

    /// <summary>Files can be deleted or moved while nobody looks.</summary>
    private async void LookForFiles()
    {
        looksAgain = true;
        if (isLooking || !items.Values.Any(item => item.IsCompleted))
        {
            return;
        }

        isLooking = true;
        try
        {
            while (looksAgain)
            {
                looksAgain = false;
                var answer = await engine.SendAsync("gone");
                var gone = answer.Deserialize<List<GoneFiles>>(Format)!.ToDictionary(entry => entry.Download, entry => entry.Files);
                foreach (var item in items.Values)
                {
                    item.Gone = gone.GetValueOrDefault(item.State.Id);
                    // The same number can be other files.
                    if (item is { IsOpen: true, IsCompleted: true })
                    {
                        LoadFiles(item);
                    }
                }
            }
        }
        catch (EngineException)
        {
            // It is asked again the next time somebody looks at the list.
        }
        finally
        {
            isLooking = false;
        }
    }

    private Section SectionOf(DownloadItem item) => Sections[(int)item.Group];

    private void Update(DownloadItem item, DownloadState state)
    {
        var before = SectionOf(item);
        var focused = FocusManager.GetFocusedElement(Root.XamlRoot) as FrameworkElement;
        item.Update(state);
        if (SectionOf(item) is var after && after != before)
        {
            var hadFocus = ItemOf(focused) == item || (focused as ListViewItem)?.Content == item;
            before.Drop(item);
            after.Take(item);
            if (hadFocus)
            {
                DispatcherQueue.TryEnqueue(() => FocusRow(item, button: focused is Button));
            }
        }

        if (item.IsOpen)
        {
            LoadFiles(item);
        }
    }

    /// <summary>A row that moves is a new one for Windows, and the keyboard would start from the top again.</summary>
    private void FocusRow(DownloadItem item, bool button)
    {
        List.UpdateLayout();
        if (List.ContainerFromItem(item) is ListViewItem row)
        {
            var target = button ? FocusManager.FindFirstFocusableElement(row) as Control : null;
            (target ?? row).Focus(FocusState.Programmatic);
        }
    }

    private void OnItemClick(object sender, ItemClickEventArgs e) => Toggle((DownloadItem)e.ClickedItem);

    private void OnDetails(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            Toggle(item);
        }
    }

    private void Toggle(DownloadItem item)
    {
        item.Toggle();
        if (item.IsOpen)
        {
            LoadFiles(item);
        }
    }

    private async void LoadFiles(DownloadItem item)
    {
        item.IsStale = true;
        if (item.IsLoading)
        {
            return;
        }

        item.IsLoading = true;
        try
        {
            while (item is { IsStale: true, IsOpen: true })
            {
                item.IsStale = false;
                var answer = await engine.SendAsync("files", new() { ["download"] = item.State.Id });
                item.Show(answer.Deserialize<List<FileState>>(Format)!);
            }
        }
        catch (EngineException)
        {
            // The next change of this download asks again.
        }
        finally
        {
            item.IsLoading = false;
        }
    }

    private void OnConnectionChanged(string? problem)
    {
        ConnectionBar.Message = problem switch
        {
            null => "",
            EngineException.Disconnected => Text.Get("Reconnecting"),
            "version" => Text.Error(problem),
            _ => Text.Get("ListProblem", Text.Error(problem)),
        };
        ConnectionBar.IsOpen = problem is not null;
        isReady = problem is null;
        while (isReady && heldLinks.TryDequeue(out var held))
        {
            Receive(held);
        }

        if (problem is null && Preferences.Visibility == Visibility.Visible)
        {
            Preferences.Enter();
        }
    }

    private void OnEndingChanged(bool turnsOff, int? seconds)
    {
        var begins = seconds is not null && !EndingBar.IsOpen;
        TurnOffBox.IsChecked = turnsOff;
        EndingBar.IsOpen = seconds is not null;
        endingTimer.Stop();
        ShowSpeed();
        if (seconds is { } left)
        {
            endsAt = DateTime.UtcNow.AddSeconds(left);
            CountDown();
            endingTimer.Start();
        }

        if (begins)
        {
            BringToFront();
        }
    }

    /// <summary>Only shows the time. The engine turns the computer off, also without a window.</summary>
    private void CountDown()
    {
        var left = Math.Max(0, Math.Round((endsAt - DateTime.UtcNow).TotalSeconds));
        EndingBar.Message = Text.Get("Ending_Message", left);
    }

    private async void OnTurnOff(object sender, RoutedEventArgs e) => await TurnOffAsync(TurnOffBox.IsChecked == true);

    private async void OnStayOn(object sender, RoutedEventArgs e) => await TurnOffAsync(false);

    private async Task TurnOffAsync(bool wanted)
    {
        try
        {
            await engine.SendAsync("turn-off", new() { ["wanted"] = wanted });
        }
        catch (EngineException error)
        {
            TurnOffBox.IsChecked = !wanted;
            Show(InfoBarSeverity.Error, Text.Error(error.Kind));
        }
    }

    private void OnLinkChanged(object sender, TextChangedEventArgs e)
    {
        AddButton.IsEnabled = LinkBox.Text.Trim().Length > 0;
        MessageBar.IsOpen = false;
        if (LinkBox.Text == receivedLink)
        {
            TellReceived();
        }
        else
        {
            receivedLink = null;
        }
    }

    private async void OnLinkKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter && AddButton.IsEnabled)
        {
            e.Handled = true;
            await AddAsync(LinkBox.Text, again: false);
        }
    }

    private async void OnAdd(object sender, RoutedEventArgs e) => await AddAsync(LinkBox.Text, again: false);

    private void OnMessageButton(object sender, RoutedEventArgs e) => messageAction?.Invoke();

    private async Task AddAsync(string link, bool again)
    {
        MessageBar.IsOpen = false;
        // The button is about to be disabled and would lose the focus to its neighbor.
        LinkBox.Focus(FocusState.Programmatic);
        AddButton.IsEnabled = false;
        try
        {
            var result = await engine.SendAsync(
                "add", new() { ["url"] = link.Trim(), ["folder"] = settings.DownloadFolder(), ["again"] = again });
            if (result?["duplicate"] is { } duplicate)
            {
                Show(InfoBarSeverity.Informational, Text.Get("Duplicate"), Text.Get("Again"), async () => await AddAsync(link, again: true));
                Highlight((long)duplicate);
                return;
            }

            // Not if the user has already typed the next one.
            if (LinkBox.Text == link)
            {
                LinkBox.Text = "";
            }
        }
        catch (EngineException error) when (error.Kind == "repository")
        {
            if (LinkBox.Text == link)
            {
                LinkBox.Text = "";
            }

            OpenModel(link.Trim());
        }
        catch (EngineException error)
        {
            Show(InfoBarSeverity.Error, Text.Error(error.Kind == "invalid-input" ? "link" : error.Kind));
        }
        finally
        {
            AddButton.IsEnabled = LinkBox.Text.Trim().Length > 0;
        }
    }

    private void Show(InfoBarSeverity severity, string message, string? button = null, Action? action = null)
    {
        messageAction = action;
        MessageButton.Content = button;
        MessageBar.Severity = severity;
        MessageBar.Message = message;
        MessageButton.Visibility = button is not null ? Visibility.Visible : Visibility.Collapsed;
        MessageBar.IsOpen = true;
    }

    private void Highlight(long id)
    {
        if (items.GetValueOrDefault(id) is { } item)
        {
            List.ScrollIntoView(item);
        }
    }

    private async void OnChooseFolder(object sender, RoutedEventArgs e) => await ChooseFolderAsync();

    private async Task<string?> PickFolderAsync()
    {
        var picker = new FolderPicker(AppWindow.Id) { SuggestedStartLocation = PickerLocationId.Downloads };
        return (await picker.PickSingleFolderAsync())?.Path;
    }

    private async Task<bool> ChooseFolderAsync()
    {
        if (await PickFolderAsync() is not { } folder)
        {
            return false;
        }

        settings.Folder = folder;
        ShowFolder();
        if (!settings.Save())
        {
            Show(InfoBarSeverity.Warning, Text.Get("SettingsNotSaved"));
        }

        return true;
    }

    private async void OnNext(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is not { } item)
        {
            return;
        }

        switch (item.Next)
        {
            case NextStep.Pause:
                var loses = item.State is { Status: "downloading", Resumable: false, Downloaded: > 0 };
                if (!loses || await ConfirmAsync("PauseLoses", Text.Size(item.State.Downloaded)))
                {
                    await OrderAsync("pause", item);
                }

                break;
            case NextStep.Resume:
                await OrderAsync("resume", item);
                break;
            case NextStep.Restart:
                await OrderAsync("restart", item);
                break;
            case NextStep.NewLink:
                await AskForNewLinkAsync(item);
                break;
            case NextStep.SignIn:
                // What waits for it goes on by itself, unless it failed while the user was logging in.
                if (item.State.Error == "login-needed" && await IsSignedInAsync())
                {
                    await OrderAsync("resume", item);
                }
                else
                {
                    await SignInAsync();
                }

                break;
            case NextStep.Guide:
                await GuideAsync(new() { ["download"] = item.State.Id });
                break;
            case NextStep.ShowFile:
                ShowFile(item);
                break;
        }
    }

    private async void OnHurry(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            await OrderAsync("hurry", item);
        }
    }

    /// <summary>Asks another site for the same content, and then the user whether to go on from there.</summary>
    private async void OnSwitch(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is not { IsSearching: false } item)
        {
            return;
        }

        MessageBar.IsOpen = false;
        item.IsSearching = true;
        try
        {
            var found = (await engine.SendAsync("elsewhere", new() { ["download"] = item.State.Id }, SitePatience))!;
            var site = (string)found["site"]!;
            List<string> lines = [Text.Get("Switch_Same", site)];
            if ((long)found["kept"]! is > 0 and var kept)
            {
                lines.Add(Text.Get("Switch_Kept", Text.Size(kept)));
            }

            if ((int)found["missing"]! is > 0 and var missing)
            {
                lines.Add(Text.Get("Switch_Missing", missing));
            }

            var dialog = Dialog("Switch");
            dialog.Title = Text.Get("Switch_Title", site);
            dialog.Content = new TextBlock { Text = string.Join("\n\n", lines), TextWrapping = TextWrapping.Wrap };
            if (await AskAsync(dialog) == ContentDialogResult.Primary)
            {
                await engine.SendAsync("switch", new() { ["download"] = item.State.Id, ["site"] = site }, SitePatience);
            }
        }
        catch (EngineException error)
        {
            Show(InfoBarSeverity.Warning, Text.Error(error.Kind));
        }
        finally
        {
            item.IsSearching = false;
        }
    }

    private async void OnRemove(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is not { } item)
        {
            return;
        }

        var loses = !item.IsCompleted && item.State.Downloaded > 0;
        var keepsSome = item.State is { FilesDone: > 0, Files: > 1 };
        var amount = keepsSome ? item.State.FilesDone.ToString() : Text.Size(item.State.Downloaded);
        if (!loses || await ConfirmAsync("Cancel", amount, keepsSome ? "Cancel_TextSet" : null))
        {
            await OrderAsync("remove", item);
        }
    }

    private void OnOpenFolder(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            ShowFile(item);
        }
    }

    /// <summary>Shows the file but never opens it: it came from the internet.</summary>
    private void ShowFile(DownloadItem item)
    {
        var explorer = new ProcessStartInfo("explorer.exe") { UseShellExecute = false };
        if (item is { IsCompleted: true, State.Path: { } path } && File.Exists(path))
        {
            // Explorer has its own rules for quotes. A path cannot contain any.
            explorer.Arguments = $"/select,\"{path}\"";
        }
        else if (Directory.Exists(item.State.Folder))
        {
            explorer.Arguments = $"\"{item.State.Folder}\"";
            if (item.IsCompleted)
            {
                Show(InfoBarSeverity.Warning, Text.Get("FileGone"));
            }
        }
        else
        {
            Show(InfoBarSeverity.Warning, Text.Get("FolderGone"));
            return;
        }

        Process.Start(explorer)?.Dispose();
    }

    private async Task AskForNewLinkAsync(DownloadItem item)
    {
        var box = new TextBox { PlaceholderText = Text.Get("NewLink_Placeholder"), IsSpellCheckEnabled = false };
        var dialog = Dialog("NewLink");
        dialog.Content = new StackPanel
        {
            Spacing = 12,
            Children = { new TextBlock { Text = Text.Get("NewLink_Text"), TextWrapping = TextWrapping.Wrap }, box },
        };
        dialog.IsPrimaryButtonEnabled = false;
        box.TextChanged += (_, _) => dialog.IsPrimaryButtonEnabled = box.Text.Trim().Length > 0;
        if (await AskAsync(dialog) == ContentDialogResult.Primary)
        {
            await OrderAsync("refresh", item, box.Text.Trim());
        }
    }

    private async Task OrderAsync(string action, DownloadItem item, string? link = null)
    {
        var request = new JsonObject { ["download"] = item.State.Id };
        if (link is not null)
        {
            request["url"] = link;
        }

        MessageBar.IsOpen = false;
        try
        {
            await engine.SendAsync(action, request);
        }
        catch (EngineException error)
        {
            Show(InfoBarSeverity.Error, Text.Error(error.Kind == "invalid-input" && link is not null ? "link" : error.Kind));
        }
    }

    private async void OnClosing(AppWindow sender, AppWindowClosingEventArgs args)
    {
        if (!items.Values.Any(item => item.IsBusy))
        {
            return;
        }

        args.Cancel = true;
        var dialog = Dialog("Close");
        dialog.Content = new TextBlock { Text = Text.Get("Close_Text"), TextWrapping = TextWrapping.Wrap };
        dialog.SecondaryButtonText = Text.Get("Close_Secondary");
        switch (await AskAsync(dialog))
        {
            case ContentDialogResult.Primary:
                Application.Current.Exit();
                break;
            case ContentDialogResult.Secondary:
                AppWindow.Hide();
                if (await engine.QuitAsync())
                {
                    Application.Current.Exit();
                    break;
                }

                AppWindow.Show();
                Show(InfoBarSeverity.Error, Text.Get("QuitFailed"));
                break;
        }
    }

    private async Task<bool> ConfirmAsync(string key, string amount, string? text = null, bool isSafe = false)
    {
        var dialog = Dialog(key);
        dialog.Content = new TextBlock { Text = Text.Get(text ?? key + "_Text", amount), TextWrapping = TextWrapping.Wrap };
        dialog.DefaultButton = isSafe ? ContentDialogButton.Primary : ContentDialogButton.Close;
        return await AskAsync(dialog) == ContentDialogResult.Primary;
    }

    private ContentDialog Dialog(string key)
    {
        // A dialog made in code sees neither the colors of the program nor the chosen theme by itself.
        var card = DialogLook.Background;
        return new()
        {
            XamlRoot = Root.XamlRoot,
            RequestedTheme = Root.ActualTheme,
            Background = card,
            BorderBrush = DialogLook.BorderBrush,
            Resources = { ["ContentDialogTopOverlay"] = card },
            Title = Text.Get(key + "_Title"),
            PrimaryButtonText = Text.Get(key + "_Primary"),
            CloseButtonText = Text.Get("GoBack"),
            DefaultButton = ContentDialogButton.Primary,
        };
    }

    /// <summary>Only one dialog can be open. A second question counts as not answered.</summary>
    private async Task<ContentDialogResult> AskAsync(ContentDialog dialog)
    {
        if (asking)
        {
            return ContentDialogResult.None;
        }

        asking = true;
        try
        {
            return await dialog.ShowAsync();
        }
        finally
        {
            asking = false;
        }
    }

    private static DownloadItem? ItemOf(object? sender) => (sender as FrameworkElement)?.DataContext as DownloadItem;
}
