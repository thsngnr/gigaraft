// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Gigaraft;

/// <summary>What the engine has to keep to. It remembers this itself.</summary>
/// <param name="SpeedLimit">Bytes per second.</param>
public sealed record Rules(int MaxActive, long? SpeedLimit, Period? Hours, bool KeepAwake, bool Notify);

/// <summary>A time of day, in minutes after midnight.</summary>
/// <param name="Otherwise">Bytes per second at other times. Null if nothing is downloaded then.</param>
public sealed record Period(int From, int To, long? Otherwise);

/// <summary>Every change takes effect at once, so there is no button for saving.</summary>
public sealed partial class SettingsPage : UserControl
{
    private const int MostActive = 10;
    private const double Million = 1_000_000;

    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web);

    /// <summary>Where people can donate.</summary>
    private static readonly Uri SupportPage = new("https://github.com/sponsors/thsngnr");

    private static readonly string[] Themes = ["", "light", "dark"];
    private static readonly string[] Languages = ["", "tr-TR", "en-US"];

    private EngineClient? engine;
    private Settings? settings;
    /// <summary>What the engine knows. Null until it has answered.</summary>
    private Rules? rules;
    private bool isFilling;
    private bool isSending;

    public SettingsPage()
    {
        InitializeComponent();
        VersionText.Text = Gigaraft.Report.Program;
    }

    public Func<Task<bool>>? ChooseFolder { get; set; }

    public event Action? ThemeChanged;

    public void Start(EngineClient client, Settings choices)
    {
        (engine, settings) = (client, choices);
        Fill(() =>
        {
            ActiveBox.ItemsSource = Enumerable.Range(1, MostActive).ToList();
            ThemeBox.ItemsSource = Themes.Select(theme => Text.Get("Theme_" + (theme.Length > 0 ? theme : "windows"))).ToList();
            LanguageBox.ItemsSource = Languages.Select(language => Text.Get("Language_" + (language.Length > 0 ? language : "windows"))).ToList();
            ThemeBox.SelectedIndex = Math.Max(0, Array.IndexOf(Themes, settings.Theme?.ToLowerInvariant()));
            LanguageBox.SelectedIndex = Math.Max(0, Array.IndexOf(Languages, settings.Language));
            (FromBox.SelectedTime, ToBox.SelectedTime) = (TimeSpan.FromHours(1), TimeSpan.FromHours(8));
        });
        Arrange();
    }

    /// <summary>Called whenever the page becomes visible or the engine is back.</summary>
    public async void Enter()
    {
        FolderText.Text = settings!.DownloadFolder();
        _ = LoadProgramsAsync();
        _ = LoadAccountAsync();
        if (isSending)
        {
            return;
        }

        try
        {
            var answer = await engine!.SendAsync("rules");
            rules = answer.Deserialize<Rules>(Format)!;
            Fill(() => Display(rules));
            Problem.IsOpen = false;
        }
        catch (EngineException error)
        {
            rules = null;
            Report(error);
        }

        Arrange();
    }

    private void Fill(Action action)
    {
        isFilling = true;
        try
        {
            action();
        }
        finally
        {
            isFilling = false;
        }
    }

    private void Display(Rules known)
    {
        ActiveBox.SelectedIndex = Math.Clamp(known.MaxActive, 1, MostActive) - 1;
        LimitSwitch.IsOn = known.SpeedLimit is not null;
        LimitBox.Value = known.SpeedLimit / Million ?? LimitBox.Value;
        AwakeSwitch.IsOn = known.KeepAwake;
        NotifySwitch.IsOn = known.Notify;
        HoursSwitch.IsOn = known.Hours is not null;
        if (known.Hours is { } hours)
        {
            FromBox.SelectedTime = TimeSpan.FromMinutes(hours.From);
            ToBox.SelectedTime = TimeSpan.FromMinutes(hours.To);
            SlowButton.IsChecked = hours.Otherwise is not null;
            NothingButton.IsChecked = hours.Otherwise is null;
            SlowBox.Value = hours.Otherwise / Million ?? SlowBox.Value;
        }
    }

    private Rules Chosen() => new(
        ActiveBox.SelectedIndex + 1,
        LimitSwitch.IsOn ? Bytes(LimitBox) : null,
        HoursSwitch.IsOn ? new(Minutes(FromBox), Minutes(ToBox), SlowButton.IsChecked == true ? Bytes(SlowBox) : null) : null,
        AwakeSwitch.IsOn,
        NotifySwitch.IsOn);

    private static long Bytes(NumberBox box) => (long)Math.Round(box.Value * Million);

    private static int Minutes(TimePicker box) => (int)(box.SelectedTime ?? TimeSpan.Zero).TotalMinutes;

    /// <summary>Shows only what matters for the present choices.</summary>
    private void Arrange()
    {
        QueueRows.IsHitTestVisible = HoursCard.IsHitTestVisible = ComputerCard.IsHitTestVisible = rules is not null;
        foreach (var control in (Control[])[ActiveBox, LimitSwitch, LimitBox, HoursSwitch, FromBox, ToBox, NothingButton, SlowButton, SlowBox, AwakeSwitch, NotifySwitch])
        {
            control.IsEnabled = rules is not null;
        }

        LimitRow.Visibility = VisibleIf(LimitSwitch.IsOn);
        HoursRow.Visibility = VisibleIf(HoursSwitch.IsOn);
        SlowRow.Visibility = VisibleIf(SlowButton.IsChecked == true);
        var (from, to) = (Minutes(FromBox), Minutes(ToBox));
        SpanText.Text = from == to ? Text.Get("Hours_WholeDay") : from > to ? Text.Get("Hours_NextDay") : "";
        SpanText.Visibility = VisibleIf(SpanText.Text.Length > 0);
    }

    private void OnSizeChanged(object sender, SizeChangedEventArgs e)
    {
        var isNarrow = e.NewSize.Width < 620;
        Grid.SetRow(ToBox, isNarrow ? 1 : 0);
        Grid.SetColumn(ToBox, isNarrow ? 0 : 1);
    }

    private static Visibility VisibleIf(bool condition) => condition ? Visibility.Visible : Visibility.Collapsed;

    private void OnChanged(object sender, RoutedEventArgs e) => Apply();

    private void OnTimeChanged(TimePicker sender, TimePickerSelectedValueChangedEventArgs args) => Apply();

    private void OnNumberChanged(NumberBox sender, NumberBoxValueChangedEventArgs args)
    {
        if (double.IsNaN(args.NewValue))
        {
            // The field was emptied. This comes back here with the value from before.
            sender.Value = double.IsNaN(args.OldValue) ? 1 : args.OldValue;
            return;
        }

        Apply();
    }

    private async void Apply()
    {
        if (isFilling || rules is null)
        {
            return;
        }

        Arrange();
        if (isSending)
        {
            return;
        }

        // One after the other, so that the last choice is also the last to arrive.
        isSending = true;
        try
        {
            while (Chosen() is var chosen && chosen != rules)
            {
                await engine!.SendAsync("set-rules", new() { ["rules"] = JsonSerializer.SerializeToNode(chosen, Format) });
                rules = chosen;
                Problem.IsOpen = false;
            }
        }
        catch (EngineException error)
        {
            // The engine still keeps to the rules from before, so the page shows those.
            Fill(() => Display(rules));
            Arrange();
            Report(error);
        }
        finally
        {
            isSending = false;
        }
    }

    private void Report(EngineException error)
    {
        Problem.Message = Text.Error(error.Kind);
        Problem.IsOpen = true;
    }

    private async void OnChooseFolder(object sender, RoutedEventArgs e)
    {
        if (ChooseFolder is not null && await ChooseFolder())
        {
            FolderText.Text = settings!.DownloadFolder();
        }
    }

    private void OnReport(object sender, RoutedEventArgs e) => Reported?.Invoke();

    private async void OnSupport(object sender, RoutedEventArgs e) => await Windows.System.Launcher.LaunchUriAsync(SupportPage);

    private void OnLookChanged(object sender, SelectionChangedEventArgs e)
    {
        if (isFilling || settings is null)
        {
            return;
        }

        var theme = settings.Theme;
        settings.Theme = Themes[Math.Max(0, ThemeBox.SelectedIndex)];
        settings.Language = Languages[Math.Max(0, LanguageBox.SelectedIndex)];
        if (settings.Theme != (theme ?? ""))
        {
            ThemeChanged?.Invoke();
        }

        Problem.Message = Text.Get("SettingsNotSaved");
        Problem.IsOpen = !settings.Save();
    }
}
