// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;

namespace Gigaraft;

/// <summary>Several links at once, and reports of problems.</summary>
public sealed partial class MainWindow
{
    private const int MostLinks = 500;

    /// <summary>Links that were not added the last time.</summary>
    private string leftLinks = "";

    private static List<string> LinksIn(string text) =>
        [.. text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries)
            .Where(part => Uri.TryCreate(part, UriKind.Absolute, out var link) && link.Scheme is "http" or "https")
            .Distinct()];

    /// <summary>A line for one link would keep only the first of them.</summary>
    private async void OnLinkPaste(object sender, TextControlPasteEventArgs e)
    {
        var content = Clipboard.GetContent();
        if (!content.Contains(StandardDataFormats.Text))
        {
            return;
        }

        // Has to be decided before the text is there. A single link is pasted again below.
        e.Handled = true;
        try
        {
            var text = await content.GetTextAsync();
            if (LinksIn(text).Count > 1)
            {
                await AddManyAsync(text);
                return;
            }

            LinkBox.SelectedText = text.ReplaceLineEndings(" ").Trim();
            LinkBox.Select(LinkBox.SelectionStart + LinkBox.SelectionLength, 0);
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or UnauthorizedAccessException)
        {
            // Another program is using the clipboard.
        }
    }

    private async void OnMany(object sender, RoutedEventArgs e) => await AddManyAsync(leftLinks);

    private async Task AddManyAsync(string text)
    {
        var count = new TextBlock { Style = (Style)Application.Current.Resources["InfoStyle"] };
        var box = new TextBox
        {
            AcceptsReturn = true, IsSpellCheckEnabled = false, Height = 200, MinWidth = 440, TextWrapping = TextWrapping.NoWrap,
            PlaceholderText = Text.Get("Many_Placeholder"),
        };
        ScrollViewer.SetVerticalScrollBarVisibility(box, ScrollBarVisibility.Auto);
        ScrollViewer.SetHorizontalScrollBarVisibility(box, ScrollBarVisibility.Auto);
        AutomationProperties.SetName(box, Text.Get("Many_Title"));
        AutomationProperties.SetLiveSetting(count, Microsoft.UI.Xaml.Automation.Peers.AutomationLiveSetting.Polite);
        var dialog = Dialog("Many");
        void Recount()
        {
            var found = LinksIn(box.Text).Count;
            count.Text = Text.Get(found > MostLinks ? "Many_TooMany" : "Many_Count", found > MostLinks ? MostLinks : found);
            dialog.IsPrimaryButtonEnabled = found is > 0 and <= MostLinks;
        }

        box.TextChanged += (_, _) => Recount();
        box.Text = text;
        Recount();
        dialog.Content = new StackPanel
        {
            Spacing = 12,
            Children = { new TextBlock { Text = Text.Get("Many_Text"), TextWrapping = TextWrapping.Wrap }, box, count },
        };
        if (await AskAsync(dialog) != ContentDialogResult.Primary)
        {
            leftLinks = box.Text;
            return;
        }

        var left = new List<string>();
        var (added, known, models, failed) = (0, 0, 0, 0);
        foreach (var link in LinksIn(box.Text))
        {
            try
            {
                var request = new JsonObject { ["url"] = link, ["folder"] = settings.DownloadFolder(), ["again"] = false };
                var answer = await engine.SendAsync("add", request);
                _ = answer?["duplicate"] is null ? added++ : known++;
            }
            catch (EngineException error)
            {
                // Which files of a model are wanted has to be chosen on its page.
                _ = error.Kind == "repository" ? models++ : failed++;
                left.Add(link);
            }
        }

        leftLinks = string.Join("\n", left);
        var parts = new List<string> { Text.Get("Many_Added", added) };
        void Tell(string key, int amount)
        {
            if (amount > 0)
            {
                parts.Add(Text.Get(key, amount));
            }
        }

        Tell("Many_Known", known);
        Tell("Many_Models", models);
        Tell("Many_Failed", failed);
        Show(left.Count > 0 ? InfoBarSeverity.Warning : InfoBarSeverity.Success, string.Join(" ", parts));
    }

    private void OnReport(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            ReportAsync(Report.Of(item));
        }
    }

    private void OnShowInLibrary(object sender, RoutedEventArgs e) => Tabs.SelectedItem = LibraryTab;

    /// <summary>What the user sees here is all that there is. Nothing is sent by the program.</summary>
    private async void ReportAsync(string text)
    {
        // The order matters: a box for one line cuts the text off.
        var box = new TextBox { AcceptsReturn = true, Text = text, TextWrapping = TextWrapping.Wrap, Height = 220, MinWidth = 440 };
        ScrollViewer.SetVerticalScrollBarVisibility(box, ScrollBarVisibility.Auto);
        AutomationProperties.SetName(box, Text.Get("Report_Title"));
        var dialog = Dialog("Report");
        dialog.SecondaryButtonText = Text.Get("Report_Copy");
        dialog.Content = new StackPanel
        {
            Spacing = 12,
            Children = { new TextBlock { Text = Text.Get("Report_Text"), TextWrapping = TextWrapping.Wrap }, box },
        };
        switch (await AskAsync(dialog))
        {
            case ContentDialogResult.Primary:
                var mail = Report.Mail(box.Text, out var fits);
                if (!fits)
                {
                    Copy(box.Text);
                }

                await Windows.System.Launcher.LaunchUriAsync(mail);
                break;
            case ContentDialogResult.Secondary:
                Copy(box.Text);
                break;
        }
    }

    private static void Copy(string text)
    {
        var package = new DataPackage();
        package.SetText(text);
        Clipboard.SetContent(package);
    }
}
