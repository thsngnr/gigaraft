// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Gigaraft;

/// <summary>Shows what a repository offers and downloads what the user picks.</summary>
public sealed partial class ModelPage : UserControl
{
    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web);
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(70);

    /// <summary>Files that are already in the folder are read completely, and they can be huge.</summary>
    private static readonly TimeSpan LongPatience = TimeSpan.FromMinutes(30);

    private EngineClient? engine;
    private Settings? settings;
    private string link = "";

    /// <summary>The file that the user has already chosen in the browser.</summary>
    private string? asked;
    private ModelOffer? offer;
    private int latest;

    /// <summary>The repository whose versions are in the box.</summary>
    private string? versionsOf;
    private bool filling;

    public ModelPage() => InitializeComponent();

    public event Action? Left;

    /// <summary>The downloads have been added.</summary>
    public event Action? Added;

    /// <summary>The user wants to know which program opens it.</summary>
    public event Action<ModelOffer>? Guide;

    /// <summary>Asks the user for the key of the site.</summary>
    public Func<Task<bool>>? SignIn { get; set; }

    /// <summary>The user wants to report this repository, with the name of its site.</summary>
    public event Action<string, string>? Reported;

    /// <summary>Asks where to save. False if nothing has changed.</summary>
    public Func<Task<bool>>? ChooseFolder { get; set; }

    public void Start(EngineClient client, Settings choices)
    {
        engine = client;
        settings = choices;
    }

    public async Task OpenAsync(string repository, string? file = null)
    {
        link = repository;
        asked = file;
        var name = repository.Split("://")[^1];
        foreach (var start in (string[])["www.", "huggingface.co/", "hf.co/", "modelscope.cn/", "models/"])
        {
            name = name.StartsWith(start) ? name[start.Length..] : name;
        }

        NameText.Text = name.Split('?', '#')[0];
        AboutText.Text = "";
        SiteLink.Visibility = Visibility.Collapsed;
        BackButton.Focus(FocusState.Programmatic);
        VersionPanel.Visibility = Visibility.Collapsed;
        versionsOf = null;
        await LoadAsync();
    }

    private void OnBack(object sender, RoutedEventArgs e)
    {
        latest++;
        Left?.Invoke();
    }

    /// <summary>What the user has to do before the owner gives them the files.</summary>
    private void ShowGate(ModelOffer offer)
    {
        Gate.IsOpen = offer.Obstacle is not null || offer.Admitted;
        Gate.Severity = offer.Admitted ? InfoBarSeverity.Success : InfoBarSeverity.Informational;
        GateButtons.Visibility = offer.Admitted ? Visibility.Collapsed : Visibility.Visible;
        if (offer.Obstacle is not { } obstacle)
        {
            Gate.Message = offer.Admitted ? Text.Get("Gate_admitted") : "";
            return;
        }

        var text = Text.Get("Gate_" + obstacle);
        Gate.Message = offer.ByHand && obstacle is not "unsupported" ? $"{text} {Text.Get("Gate_ByHand")}" : text;
        var isSupported = obstacle is not "unsupported";
        TermsButton.Visibility = isSupported && obstacle is not "login-refused" ? Visibility.Visible : Visibility.Collapsed;
        KeyButton.Visibility = obstacle is "login-needed" or "login-refused" ? Visibility.Visible : Visibility.Collapsed;
        LookAgainButton.Visibility = obstacle is "not-admitted" ? Visibility.Visible : Visibility.Collapsed;
    }

    private void OnGuide(object sender, RoutedEventArgs e)
    {
        if (offer is not null)
        {
            Guide?.Invoke(offer);
        }
    }

    /// <summary>Only the user can accept what the owner asks for, and only on the site.</summary>
    private async void OnTerms(object sender, RoutedEventArgs e) => await Windows.System.Launcher.LaunchUriAsync(SiteLink.NavigateUri);

    private async void OnKey(object sender, RoutedEventArgs e)
    {
        if (SignIn is not null && await SignIn())
        {
            await LoadAsync();
        }
    }

    private async void OnTryAgain(object sender, RoutedEventArgs e) => await LoadAsync();

    private async void OnChooseFolder(object sender, RoutedEventArgs e)
    {
        if (await ChooseFolder!())
        {
            // Another folder can contain other files already.
            await LoadAsync();
        }
    }

    private async Task LoadAsync()
    {
        var turn = ++latest;
        offer = null;
        Problem.IsOpen = false;
        Gate.IsOpen = false;
        WayPanel.Visibility = Views.Visibility = ChoicesPanel.Visibility = FilesPanel.Visibility = Bottom.Visibility = Visibility.Collapsed;
        Busy.IsActive = true;
        try
        {
            var request = new JsonObject { ["url"] = link, ["folder"] = settings!.DownloadFolder() };
            var answer = await engine!.SendAsync("look", request, Patience);
            if (turn == latest)
            {
                offer = answer.Deserialize<ModelOffer>(Format)!;
                Fill(offer);
                await LoadVersionsAsync(offer, turn);
            }
        }
        catch (EngineException error)
        {
            if (turn == latest)
            {
                Complain(Text.Error(error.Kind), canRetry: error.Kind is not "link" and not "repository-not-found");
            }
        }
        finally
        {
            if (turn == latest)
            {
                Busy.IsActive = false;
            }
        }
    }

    /// <summary>Most repositories have only one version. Then there is nothing to choose.</summary>
    private async Task LoadVersionsAsync(ModelOffer offer, int turn)
    {
        if (versionsOf != offer.Name)
        {
            JsonNode versions;
            try
            {
                versions = (await engine!.SendAsync("versions", new() { ["link"] = offer.Link }, Patience))!;
            }
            catch (EngineException)
            {
                // The model can be downloaded without it.
                return;
            }

            if (turn != latest)
            {
                return;
            }

            versionsOf = offer.Name;
            filling = true;
            VersionBox.Items.Clear();
            foreach (var kind in new[] { "branches", "tags" })
            {
                foreach (var version in versions[kind]!.AsArray())
                {
                    var name = (string)version!["name"]!;
                    VersionBox.Items.Add(new ComboBoxItem
                    {
                        Content = kind == "tags" ? Text.Get("Version_Tag", name) : name, Tag = (string)version["link"]!,
                    });
                }
            }

            filling = false;
        }

        filling = true;
        // A link to one commit belongs to none of them.
        VersionBox.PlaceholderText = offer.Commit[..Math.Min(8, offer.Commit.Length)];
        VersionBox.SelectedItem = VersionBox.Items.Cast<ComboBoxItem>().FirstOrDefault(item => (string)item.Tag == offer.Link);
        filling = false;
        VersionPanel.Visibility = VersionBox.Items.Count > 1 || (VersionBox.Items.Count == 1 && VersionBox.SelectedItem is null)
            ? Visibility.Visible : Visibility.Collapsed;
    }

    private async void OnVersion(object sender, SelectionChangedEventArgs e)
    {
        if (!filling && VersionBox.SelectedItem is ComboBoxItem { Tag: string chosen } && chosen != link)
        {
            link = chosen;
            await LoadAsync();
        }
    }

    private void Fill(ModelOffer offer)
    {
        filling = true;
        NameText.Text = offer.Name[(offer.Name.IndexOf('/') + 1)..];
        var owner = offer.Name.Split('/')[0];
        AboutText.Text = offer.License is { } license ? $"{owner} · {Text.Get("Model_License", license)}" : owner;
        var isDataset = offer.Link.StartsWith("datasets/");
        var isModelScope = offer.Link.StartsWith("modelscope.cn/");
        SiteLink.NavigateUri = new(isModelScope
            ? $"https://modelscope.cn/models/{offer.Name}"
            : $"https://huggingface.co/{(isDataset ? "datasets/" : "")}{offer.Name}");
        SiteText.Text = Text.Get("SiteLink", isModelScope ? "ModelScope" : "Hugging Face");
        SiteLink.Visibility = Visibility.Visible;
        FolderText.Text = $"{Text.Get("FolderLabel/Text")} {offer.Folder}";
        ToolTipService.SetToolTip(FolderText, offer.Folder);

        var models = offer.Choices.Where(choice => choice.Kind == "model").ToList();
        var several = models.Select(choice => choice.Model.ToLowerInvariant()).Distinct().Count() > 1;
        var wanted = models.Find(choice => choice.Complete && choice.Files.Any(position => offer.Files[position].Path == asked));
        var suggested = wanted ?? (asked is null && offer.Suggested is { } at ? offer.Choices[at] : null);
        var titles = Titles(models, several);
        ChoiceList.ItemsSource = models
            .Select((choice, position) => new ChoiceRow(choice, titles[position], models.Max(model => model.Size)))
            .ToList();
        ChoiceList.SelectedItem = ((List<ChoiceRow>)ChoiceList.ItemsSource).Find(row => row.Choice == suggested);
        ChoicesTitle.Text = Text.Get(several ? "Choices_TitleModel" : "Choices_TitleSize");
        ChoicesTitle.Visibility = models.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
        ChoicesHint.Text = Text.Get(asked is not null && wanted is null ? "Choices_Gone" : models.Count == 1 ? "Choices_One" : wanted is not null ? "Choices_Asked" : suggested is not null ? "Choices_Suggested" : several ? "Choices_Several" : "Choices_Hint");

        MachineHint.Text = $"{offer.Machine.Describe()}. {Text.Get("Machine_Estimate")}";
        MachineHint.Visibility = models.Any(choice => choice.Fit is not null) ? Visibility.Visible : Visibility.Collapsed;

        var vision = offer.SuggestedVision is { } index ? offer.Choices[index] : null;
        VisionPanel.Visibility = AddBoxes(VisionBoxes, offer.Choices.Where(choice => choice.Kind == "vision"), vision);
        VisionOne.Visibility = VisionBoxes.Children.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
        HelperPanel.Visibility = AddBoxes(HelperBoxes, offer.Choices.Where(choice => choice.Kind is "adapter" or "draft"), null);
        HelperPanel.IsExpanded = false;

        FileList.ItemsSource = offer.Files.Select((file, position) => new FileRow(position, file)).ToList();
        var needed = offer.Needed ?? [];
        foreach (var file in ((List<FileRow>)FileList.ItemsSource).Where(file => needed.Contains(file.Position)))
        {
            FileList.SelectedItems.Add(file);
        }

        AllBox.IsChecked = needed.Count > 0 && needed.Count == offer.Files.Count;
        FilesHint.Text = needed.Count > 0 ? Text.Get("Files_Needed") : Text.Get("Files_Several");
        FilesHint.Visibility = models.Count == 0 && offer.Way is not "mac" and not "mac-chat" and not "data" ? Visibility.Visible : Visibility.Collapsed;
        WayText.Text = Text.Get("Way_" + offer.Way);
        WayPanel.Visibility = Visibility.Visible;

        Views.Visibility = models.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        Views.SelectedItem = models.Count > 0 ? ChoicesView : FilesView;
        Bottom.Visibility = Visibility.Visible;
        filling = false;
        ShowView();
        if (ChoiceList.SelectedItem is { } row)
        {
            ChoiceList.UpdateLayout();
            (ChoiceList.ContainerFromItem(row) as UIElement)?.StartBringIntoView(
                new() { VerticalAlignmentRatio = 0.5, AnimationDesired = false });
        }
        else
        {
            ChoicesPanel.ChangeView(null, 0, null, disableAnimation: true);
        }

        ShowGate(offer);
    }

    /// <summary>Short, but never the same for two different choices.</summary>
    private List<string> Titles(List<ModelChoice> models, bool several)
    {
        var titles = models.ConvertAll(choice =>
            choice.Label is null ? choice.Model : several ? $"{choice.Model} · {choice.Label}" : choice.Label);
        var twins = titles.CountBy(title => title, StringComparer.OrdinalIgnoreCase)
            .Where(count => count.Value > 1).Select(count => count.Key).ToHashSet(StringComparer.OrdinalIgnoreCase);
        return [.. titles.Select((title, position) => twins.Contains(title) ? FirstPath(models[position]) : title)];
    }

    private string FirstPath(ModelChoice choice) => offer!.Files[choice.Files[0]].Path;

    private Visibility AddBoxes(StackPanel panel, IEnumerable<ModelChoice> choices, ModelChoice? selected)
    {
        panel.Children.Clear();
        foreach (var choice in choices.Where(choice => choice.Complete))
        {
            var name = FirstPath(choice);
            var present = choice.Present ? $" · {Text.Get("Choice_Present")}" : "";
            var line = $"{name} · {Text.Size(choice.Size)}{present}";
            var box = new CheckBox { Tag = choice, IsChecked = choice == selected };
            if (Text.Find("Helper_" + choice.Kind) is { } purpose)
            {
                // What the file is for stands next to it, because its name tells nothing to most people.
                var texts = new StackPanel();
                texts.Children.Add(new TextBlock { Text = line, TextWrapping = TextWrapping.Wrap });
                texts.Children.Add(new TextBlock { Text = purpose, Style = (Style)Application.Current.Resources["InfoStyle"] });
                box.Content = texts;
                box.VerticalContentAlignment = VerticalAlignment.Top;
                box.Margin = new(0, 8, 0, 0);
                AutomationProperties.SetName(box, $"{line}. {purpose}");
            }
            else
            {
                box.Content = line;
            }

            box.Click += (_, _) => Summarize();
            panel.Children.Add(box);
        }

        return panel.Children.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private bool ShowsFiles => ReferenceEquals(Views.SelectedItem, FilesView);

    private void OnViewChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args) => ShowView();

    private void OnChoiceChanged(object sender, SelectionChangedEventArgs e)
    {
        foreach (var row in e.RemovedItems.Cast<ChoiceRow>())
        {
            row.Choose(false);
        }

        foreach (var row in e.AddedItems.Cast<ChoiceRow>())
        {
            row.Choose(true);
        }

        if (!filling)
        {
            Summarize();
        }
    }

    private void OnSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!filling)
        {
            AllBox.IsChecked = FileList.Items.Count > 0 && FileList.SelectedItems.Count == FileList.Items.Count;
            Summarize();
        }
    }

    private void OnAll(object sender, RoutedEventArgs e)
    {
        filling = true;
        if (AllBox.IsChecked == true)
        {
            FileList.SelectAll();
        }
        else
        {
            FileList.SelectedItems.Clear();
        }

        filling = false;
        Summarize();
    }

    private void ShowView()
    {
        if (offer is null || filling)
        {
            return;
        }

        ChoicesPanel.Visibility = ShowsFiles ? Visibility.Collapsed : Visibility.Visible;
        FilesPanel.Visibility = ShowsFiles ? Visibility.Visible : Visibility.Collapsed;
        Summarize();
    }

    /// <summary>Positions of the files that the user wants. Empty if the selection is not usable yet.</summary>
    private List<int> Wanted()
    {
        if (ShowsFiles)
        {
            return [.. FileList.SelectedItems.Cast<FileRow>().Select(row => row.Position)];
        }

        // Helpers alone are useless, and one of them may be ticked before a model is chosen.
        if (ChoiceList.SelectedItem is not ChoiceRow { Choice: { Complete: true } model })
        {
            return [];
        }

        var helpers = VisionBoxes.Children.Concat(HelperBoxes.Children).Cast<CheckBox>()
            .Where(box => box.IsChecked == true)
            .Select(box => (ModelChoice)box.Tag);
        return [.. model.Files, .. helpers.SelectMany(helper => helper.Files)];
    }

    private void Summarize()
    {
        var wanted = Wanted().Select(position => offer!.Files[position]).ToList();
        var found = wanted.Where(file => file.Elsewhere).Sum(file => file.Missing);
        var missing = wanted.Sum(file => file.Missing) - found;
        var hasWork = wanted.Any(file => !file.Present);
        GetButton.IsEnabled = hasWork && offer!.Obstacle is null;
        Selected.Text = wanted.Count == 0
            ? Text.Get(ChoiceList.SelectedItem is ChoiceRow { Choice.Complete: false } && !ShowsFiles ? "Choice_Incomplete" : "Summary_Nothing")
            : !hasWork ? Text.Get("Summary_Present")
            : ShowsFiles ? Text.Get("Summary_Files", wanted.Count)
            : SelectionName();
        SizeText.Text = hasWork ? Text.Size(missing) : "";
        FreeText.Text = found > 0 && hasWork ? Text.Get("Summary_Found", Text.Size(found))
            : !hasWork || offer!.Free is not { } free ? ""
            : Text.Get(free < missing ? "Summary_NoSpace" : "Summary_Free", Text.Size(free));
        SizePanel.Visibility = hasWork ? Visibility.Visible : Visibility.Collapsed;
    }

    /// <summary>The model may be outside the visible part of the list, and the helpers even more so.</summary>
    private string SelectionName()
    {
        var helpers = VisionBoxes.Children.Concat(HelperBoxes.Children).Cast<CheckBox>()
            .Where(box => box.IsChecked == true)
            .Select(box => ((ModelChoice)box.Tag).Kind == "vision"
                ? Text.Get("VisionTitle/Text")
                : FirstPath((ModelChoice)box.Tag));
        return string.Join(" + ", helpers.Distinct().Prepend(((ChoiceRow)ChoiceList.SelectedItem).Title));
    }

    private async void OnGet(object sender, RoutedEventArgs e)
    {
        var turn = latest;
        var paths = new JsonArray([.. Wanted().Select(position => (JsonNode)offer!.Files[position].Path)]);
        var shortName = offer!.Name[(offer.Name.IndexOf('/') + 1)..];
        var name = !ShowsFiles && ChoiceList.SelectedItem is ChoiceRow { Choice: var choice }
            ? $"{(choice.Model.Length > 0 ? choice.Model : shortName)} {choice.Label}".Trim()
            : shortName;
        Problem.IsOpen = false;
        GetButton.IsEnabled = false;
        ChoicesPanel.IsEnabled = FileList.IsEnabled = AllBox.IsEnabled = Views.IsEnabled = false;
        Selected.Text = Text.Get("Summary_Preparing");
        try
        {
            var request = new JsonObject
            {
                ["link"] = offer.Link, ["commit"] = offer.Commit, ["folder"] = settings!.DownloadFolder(), ["name"] = name, ["paths"] = paths,
                ["reuse"] = true,
            };
            await FollowAsync(engine!.SendAsync("get", request, LongPatience));
            if (turn == latest)
            {
                Added?.Invoke();
            }
        }
        catch (EngineException error) when (error.Kind == "stopped")
        {
            if (turn == latest)
            {
                Summarize();
            }
        }
        catch (EngineException error)
        {
            if (turn == latest)
            {
                Complain(Text.Error(error.Kind), canRetry: error.Kind == "repository-changed");
                Summarize();
            }
        }
        finally
        {
            ChoicesPanel.IsEnabled = FileList.IsEnabled = AllBox.IsEnabled = Views.IsEnabled = true;
        }
    }

    /// <summary>Files that are already on this computer are compared first, which takes a while.</summary>
    private async Task FollowAsync(Task<JsonNode?> order)
    {
        while (await Task.WhenAny(order, Task.Delay(500)) != order)
        {
            var progress = await engine!.SendAsync("progress");
            if ((long?)progress?["total"] is > 0 and var total && !order.IsCompleted)
            {
                var percent = (int)Math.Min(100, (long)progress["done"]! * 100 / total);
                Selected.Text = Text.Get("Summary_Comparing", Text.Get("Percent", percent));
                StopWork.Visibility = Visibility.Visible;
                GetButton.Visibility = Visibility.Collapsed;
            }
        }

        StopWork.Visibility = Visibility.Collapsed;
        GetButton.Visibility = Visibility.Visible;
        await order;
    }

    private async void OnStopWork(object sender, RoutedEventArgs e)
    {
        try
        {
            await engine!.SendAsync("stop-work");
        }
        catch (EngineException)
        {
            // Then it has ended anyway.
        }
    }

    private void OnReport(object sender, RoutedEventArgs e) => Reported?.Invoke(
        offer?.Link.StartsWith("modelscope.cn/") == true ? "ModelScope" : "Hugging Face", offer?.Name ?? NameText.Text);

    private void Complain(string message, bool canRetry)
    {
        Problem.Message = message;
        TryAgain.Visibility = canRetry ? Visibility.Visible : Visibility.Collapsed;
        Problem.IsOpen = true;
    }
}
