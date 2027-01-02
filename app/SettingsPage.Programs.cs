// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Gigaraft;

/// <summary>The account of the user, and where other programs have their models.</summary>
public sealed partial class SettingsPage
{
    private string? account;

    public event Action? Reported;

    public Func<Task<string?>>? PickFolder { get; set; }

    public Func<Task<bool>>? SignIn { get; set; }

    private async Task LoadAccountAsync()
    {
        try
        {
            var answer = (await engine!.SendAsync("account"))!;
            account = (string?)answer["name"];
            AccountText.Text = account is not null ? Text.Get("Account_Name", account)
                : (string?)answer["lapsed"] is { } lapsed ? Text.Get("Account_Lapsed", lapsed)
                : Text.Get("Account_None");
            AccountButton.Content = Text.Get(account is null ? "Account_SignIn" : "Account_SignOut");
        }
        catch (EngineException)
        {
            // The window says it when the connection is lost.
        }
    }

    private async void OnAccount(object sender, RoutedEventArgs e)
    {
        Problem.IsOpen = false;
        try
        {
            if (account is not null)
            {
                await engine!.SendAsync("sign-out");
            }
            else if (SignIn is not null)
            {
                await SignIn();
            }
        }
        catch (EngineException error)
        {
            Problem.Message = Text.Error(error.Kind);
            Problem.IsOpen = true;
        }

        await LoadAccountAsync();
    }

    private async Task LoadProgramsAsync()
    {
        try
        {
            ShowPrograms((JsonObject)(await engine!.SendAsync("places"))!);
        }
        catch (EngineException)
        {
            // The window says it when the connection is lost.
        }
    }

    private void ShowPrograms(JsonObject places)
    {
        ProgramRows.Children.Clear();
        var folders = places["folders"]!.AsArray().Select(folder => (string)folder!).ToList();
        foreach (var app in new[] { "lmstudio", "ollama" })
        {
            AddRow(Text.Get("App_" + app), (string?)places[app] ?? Text.Get("Programs_Missing"), null, null);
        }

        var comfy = (string?)places["comfyui"];
        AddRow(Text.Get("App_comfyui"), comfy ?? Text.Get("Programs_Unknown"), Text.Get("Programs_Choose"), async () =>
        {
            if (PickFolder is not null && await PickFolder() is { } folder)
            {
                await SaveAsync(folder, folders);
            }
        });
        foreach (var folder in folders)
        {
            AddRow(Text.Get("Programs_Folder"), folder, Text.Get("Programs_Remove"), () => SaveAsync(comfy, folders.Where(other => other != folder)));
        }

        AddRow(Text.Get("Programs_More"), Text.Get("Programs_MoreHint"), Text.Get("Programs_Add"), async () =>
        {
            if (PickFolder is not null && await PickFolder() is { } folder)
            {
                await SaveAsync(comfy, folders.Append(folder).Distinct(StringComparer.OrdinalIgnoreCase));
            }
        });
    }

    private void AddRow(string title, string hint, string? label, Func<Task>? act)
    {
        var resources = Application.Current.Resources;
        var texts = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        texts.Children.Add(new TextBlock { Text = title, Style = (Style)resources["NameStyle"] });
        texts.Children.Add(new TextBlock { Text = hint, Style = (Style)resources["InfoStyle"], TextWrapping = TextWrapping.Wrap });
        var row = new Grid { Style = (Style)Resources["LineStyle"], BorderThickness = new(0, ProgramRows.Children.Count > 0 ? 1 : 0, 0, 0) };
        row.ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        row.Children.Add(texts);
        if (act is not null)
        {
            var button = new Button { Content = label };
            AutomationProperties.SetName(button, $"{label}: {title}, {hint}");
            button.Click += async (_, _) => await act();
            Grid.SetColumn(button, 1);
            row.Children.Add(button);
        }

        ProgramRows.Children.Add(row);
    }

    private async Task SaveAsync(string? comfy, IEnumerable<string> folders)
    {
        Problem.IsOpen = false;
        try
        {
            var places = new JsonObject { ["comfyui"] = comfy, ["folders"] = new JsonArray([.. folders.Select(folder => (JsonNode)folder)]) };
            await engine!.SendAsync("set-places", new() { ["places"] = places });
        }
        catch (EngineException error)
        {
            Problem.Message = Text.Error(error.Kind == "no-comfyui" ? "wrong-comfyui" : error.Kind);
            Problem.IsOpen = true;
        }

        await LoadProgramsAsync();
    }
}
