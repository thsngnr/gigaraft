// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Gigaraft;

/// <summary>Tells the user which program opens a model, and how.</summary>
public sealed partial class MainWindow
{
    private static readonly Dictionary<string, Uri> Programs = new()
    {
        ["lmstudio"] = new("https://lmstudio.ai/download"),
        ["ollama"] = new("https://ollama.com/download"),
        ["comfyui"] = new("https://www.comfy.org/download"),
    };

    private async void OnGuideModel(long model) => await GuideAsync(new() { ["model"] = model });

    private async Task GuideAsync(JsonObject which)
    {
        try
        {
            var usage = (await engine.SendAsync("usage", which, TimeSpan.FromSeconds(30)))!;
            var link = (string)usage["link"]!;
            if ((long?)usage["model"] is { } model)
            {
                await GuideAsync((string)usage["repo"]!, link, (string)usage["way"]!, model);
            }
            else
            {
                // A single file that came with a link. The page of its model says it.
                OpenModel(link);
            }
        }
        catch (EngineException error)
        {
            Show(InfoBarSeverity.Error, Text.Error(error.Kind));
        }
    }

    /// <param name="model">Its number in the library, or null while it has not been downloaded.</param>
    private async Task GuideAsync(string repo, string link, string way, long? model)
    {
        JsonNode? places = null;
        try
        {
            places = await engine.SendAsync("places");
        }
        catch (EngineException)
        {
            // Then it does not say which programs are installed.
        }

        var dialog = Dialog("Guide");
        dialog.Title = Text.Get("Guide_Title", repo[(repo.IndexOf('/') + 1)..]);
        dialog.PrimaryButtonText = "";
        dialog.CloseButtonText = Text.Get("Guide_Close");
        dialog.DefaultButton = ContentDialogButton.Close;
        var panel = new StackPanel { Spacing = 14, MaxWidth = 480 };
        panel.Children.Add(new TextBlock { Text = Text.Get("Guide_" + way), TextWrapping = TextWrapping.Wrap });

        string? chosen = null;
        var findsGguf = false;
        string[] apps = way switch { "chat" => ["lmstudio", "ollama"], "comfy" or "comfy-gguf" or "comfy-addon" => ["comfyui"], _ => [] };
        foreach (var app in apps)
        {
            panel.Children.Add(Steps(app, places, dialog.BorderBrush, isInLibrary: model is not null, () =>
            {
                chosen = app;
                dialog.Hide();
            }));
        }

        if (way is "mac-chat" or "code-chat")
        {
            var find = new Button { Content = Text.Get("Guide_FindGguf") };
            find.Click += (_, _) =>
            {
                findsGguf = true;
                dialog.Hide();
            };
            panel.Children.Add(find);
        }

        if (way is not "chat")
        {
            var site = link.StartsWith("modelscope.cn/", StringComparison.Ordinal)
                ? $"https://modelscope.cn/models/{repo}"
                : $"https://huggingface.co/{(way == "data" ? "datasets/" : "")}{repo}";
            panel.Children.Add(Link(Text.Get("Guide_Page"), new(site)));
        }

        dialog.Content = new ScrollViewer { Content = panel, Padding = new(0, 0, 14, 0) };
        await AskAsync(dialog);
        if (findsGguf)
        {
            FindGguf(repo);
        }
        else if (chosen is not null && model is { } id)
        {
            Tabs.SelectedItem = LibraryTab;
            await Models.UseAsync(id, chosen);
        }
    }

    private static Border Steps(string app, JsonNode? places, Brush edge, bool isInLibrary, Action add)
    {
        var resources = Application.Current.Resources;
        var name = Text.Get("App_" + app);
        var isThere = places?[app] is not null;
        // If nobody knows, the order itself says what is wrong.
        var isUnsure = places is null || app == "comfyui";
        var title = new TextBlock { Text = name, Style = (Style)resources["NameStyle"] };
        var state = new TextBlock { Style = (Style)resources["InfoStyle"] };
        // For ComfyUI it is only known whether the user has shown us its folder.
        state.Text = Text.Get(isThere ? "Guide_Installed" : places is null ? "Guide_Unchecked" : isUnsure ? "Guide_Unknown" : "Guide_NotInstalled");
        var panel = new StackPanel { Spacing = 8 };
        panel.Children.Add(new StackPanel { Children = { title, state } });
        var steps = new List<string>();
        if (!isThere)
        {
            steps.Add(Text.Get("Guide_Install", name));
        }

        var canAdd = isInLibrary && (isThere || isUnsure);
        steps.Add(Text.Get(canAdd ? "Guide_Add" : isInLibrary ? "Guide_AddLater" : "Guide_Get", name));
        steps.Add(Text.Get($"Guide_{app}_open"));
        steps.Add(Text.Get($"Guide_{app}_use"));
        panel.Children.Add(new TextBlock
        {
            Text = string.Join("\n", steps.Select((step, at) => $"{at + 1}. {step}")),
            TextWrapping = TextWrapping.Wrap,
        });
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        if (canAdd)
        {
            var button = new Button { Content = Text.Get("Guide_AddButton", name) };
            button.Click += (_, _) => add();
            row.Children.Add(button);
        }

        if (!isThere)
        {
            row.Children.Add(Link(Text.Get("Guide_Download", name), Programs[app]));
        }

        if (row.Children.Count > 0)
        {
            panel.Children.Add(row);
        }

        return new() { Child = panel, Padding = new(14, 12, 14, 12), CornerRadius = new(8), BorderThickness = new(1), BorderBrush = edge };
    }

    private static HyperlinkButton Link(string text, Uri address)
    {
        var link = new HyperlinkButton
        {
            Content = new TextBlock { Text = text, TextDecorations = Windows.UI.Text.TextDecorations.Underline },
            NavigateUri = address,
            Padding = new(0, 5, 0, 6),
        };
        AutomationProperties.SetName(link, text);
        return link;
    }

    /// <summary>Looks for the same model in the format that LM Studio and Ollama open.</summary>
    private void FindGguf(string repo)
    {
        Tabs.SelectedItem = DiscoverTab;
        Show(Discover);
        Discover.FindGguf(repo);
    }
}
