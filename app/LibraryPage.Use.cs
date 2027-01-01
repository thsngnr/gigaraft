// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;

namespace Gigaraft;

/// <summary>Using a model in other programs, new versions and deleting.</summary>
public sealed partial class LibraryPage
{
    /// <summary>A large model is copied to a slow disk.</summary>
    private static readonly TimeSpan Long = TimeSpan.FromHours(12);

    private static readonly string[] Kinds =
    [
        "checkpoints", "diffusion_models", "loras", "vae", "text_encoders", "clip_vision", "controlnet", "upscale_models",
    ];

    /// <summary>A dialog with the texts of this name.</summary>
    public Func<string, ContentDialog>? MakeDialog { get; set; }

    public Func<ContentDialog, Task<ContentDialogResult>>? Ask { get; set; }

    public Func<Task<string?>>? PickFolder { get; set; }

    public Func<nint>? WindowHandle { get; set; }

    /// <summary>The user wants to know how this model is used.</summary>
    public event Action<long>? Guide;

    private async void OnUse(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            await UseAsync(item.Model.Id, (string)((FrameworkElement)sender).Tag);
        }
    }

    private void OnGuide(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            Guide?.Invoke(item.Model.Id);
        }
    }

    public async Task UseAsync(long model, string app)
    {
        if (isOrdering)
        {
            return;
        }

        isOrdering = true;
        try
        {
            await HandOverAsync(model, app);
        }
        finally
        {
            isOrdering = false;
            StopWork.Visibility = Visibility.Collapsed;
        }
    }

    private async Task HandOverAsync(long model, string app)
    {
        var name = Text.Get("App_" + app);
        var request = new JsonObject { ["model"] = model, ["app"] = app };
        JsonNode? told = null;
        while (true)
        {
            try
            {
                Say(InfoBarSeverity.Informational, Text.Get("Use_Working", name));
                var answer = await FollowAsync(engine!.SendAsync("use", (JsonObject)request.DeepClone(), Long), name);
                Say(InfoBarSeverity.Success, Done(app, answer!));
                if (app == "ollama")
                {
                    Message.ActionButton = CopyButton($"ollama run {(string)answer!["names"]![0]!}");
                }

                return;
            }
            catch (EngineException error) when (error.Kind == "needs-copy")
            {
                Message.IsOpen = false;
                var size = Text.Size(long.Parse(error.Message, CultureInfo.InvariantCulture));
                if (Confirm is null || !await Confirm("UseCopy", size))
                {
                    return;
                }

                request["copy"] = true;
            }
            catch (EngineException error) when (error.Kind == "no-comfyui")
            {
                if (!await ChooseComfyAsync())
                {
                    return;
                }
            }
            catch (EngineException error) when (error.Kind == "which-kind")
            {
                told ??= await ReadKindsAsync(model);
                Message.IsOpen = false;
                if (await AskKindAsync(error.Message, (string?)told[error.Message]) is not { } kind)
                {
                    return;
                }

                var kinds = request["kinds"]?.AsObject() ?? [];
                kinds[error.Message] = kind;
                request["kinds"] ??= kinds;
            }
            catch (EngineException error) when (error.Kind == "stopped")
            {
                Message.IsOpen = false;
                return;
            }
            catch (EngineException error)
            {
                var detail = error.Kind is "other-file" or "ollama-refused" ? $" {error.Message}" : "";
                Say(InfoBarSeverity.Error, Text.Error(error.Kind) + detail);
                return;
            }
        }
    }

    private static Button CopyButton(string command)
    {
        var button = new Button { Content = Text.Get("Use_Copy") };
        button.Click += (_, _) =>
        {
            var package = new DataPackage();
            package.SetText(command);
            Clipboard.SetContent(package);
            Clipboard.Flush();
            button.Content = Text.Get("Use_Copied");
        };
        return button;
    }

    private static string Done(string app, JsonNode answer) => app switch
    {
        "ollama" => Text.Get(
            "Use_Ollama",
            string.Join(", ", answer["names"]!.AsArray().Select(name => (string)name!)),
            (string)answer["names"]![0]!),
        "comfyui" when (bool)answer["gguf"]! => Text.Get("Use_comfyui_gguf"),
        _ when (int)answer["fresh"]! == 0 => Text.Get("Use_Already", Text.Get("App_" + app)),
        _ => Text.Get("Use_" + app),
    };

    /// <summary>Shows how far the engine is until the answer is there.</summary>
    private async Task<JsonNode?> FollowAsync(Task<JsonNode?> order, string name)
    {
        while (await Task.WhenAny(order, Task.Delay(700)) != order)
        {
            var progress = await engine!.SendAsync("progress");
            if ((long?)progress?["total"] is > 0 and var total && !order.IsCompleted)
            {
                var percent = (int)((long)progress["done"]! * 100 / total);
                Say(InfoBarSeverity.Informational, $"{Text.Get("Use_Working", name)} {Text.Get("Percent", Math.Min(percent, 100))}");
                StopWork.Visibility = Visibility.Visible;
            }
        }

        StopWork.Visibility = Visibility.Collapsed;
        return await order;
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

    private async Task<bool> ChooseComfyAsync()
    {
        Message.IsOpen = false;
        if (MakeDialog is null || Ask is null || PickFolder is null)
        {
            return false;
        }

        var dialog = MakeDialog("ComfyFolder");
        dialog.Content = new TextBlock { Text = Text.Get("ComfyFolder_Text"), TextWrapping = TextWrapping.Wrap };
        if (await Ask(dialog) != ContentDialogResult.Primary || await PickFolder() is not { } folder)
        {
            return false;
        }

        try
        {
            var places = (JsonObject)(await engine!.SendAsync("places"))!;
            await engine.SendAsync("set-places", new()
            {
                ["places"] = new JsonObject { ["comfyui"] = folder, ["folders"] = places["folders"]!.DeepClone() },
            });
            return true;
        }
        catch (EngineException error)
        {
            Say(InfoBarSeverity.Error, Text.Error(error.Kind == "no-comfyui" ? "wrong-comfyui" : error.Kind));
            return false;
        }
    }

    /// <summary>What the page of the model says about its files. Without it the user is just asked.</summary>
    private async Task<JsonNode> ReadKindsAsync(long model)
    {
        try
        {
            return await engine!.SendAsync("kinds", new() { ["model"] = model }) ?? new JsonObject();
        }
        catch (EngineException)
        {
            return new JsonObject();
        }
    }

    /// <summary>ComfyUI has a folder for each part of a model. The page of the model may say which one this is, but the user decides.</summary>
    private async Task<string?> AskKindAsync(string path, string? told)
    {
        if (MakeDialog is null || Ask is null)
        {
            return null;
        }

        var box = new ComboBox { HorizontalAlignment = HorizontalAlignment.Stretch };
        foreach (var kind in told is null || Kinds.Contains(told) ? Kinds : [told, .. Kinds])
        {
            var item = new ComboBoxItem { Tag = kind, Content = Text.Find("Kind_" + kind) ?? kind };
            box.Items.Add(item);
            if (kind == told)
            {
                box.SelectedItem = item;
            }
        }

        AutomationProperties.SetName(box, Text.Get("UseKind_Title"));
        var dialog = MakeDialog("UseKind");
        dialog.IsPrimaryButtonEnabled = told is not null;
        box.SelectionChanged += (_, _) => dialog.IsPrimaryButtonEnabled = true;
        dialog.Content = new StackPanel
        {
            Spacing = 12,
            Children = { new TextBlock { Text = Text.Get(told is null ? "UseKind_Text" : "UseKind_Told", path), TextWrapping = TextWrapping.Wrap }, box },
        };
        return await Ask(dialog) == ContentDialogResult.Primary ? (string)((ComboBoxItem)box.SelectedItem).Tag : null;
    }

    /// <summary>Asks the sites about all models, one after the other.</summary>
    private async void OnNewer(object sender, RoutedEventArgs e)
    {
        NewerButton.IsEnabled = false;
        var (found, failed) = (0, 0);
        string? problem = null;
        try
        {
            var items = Items.Where(item => !item.Model.Away && item.Model.Arriving == 0).ToList();
            for (var at = 0; at < items.Count; at++)
            {
                Say(InfoBarSeverity.Informational, Text.Get("Newer_Working", at + 1, items.Count));
                try
                {
                    var newer = await engine!.SendAsync("newer", new() { ["model"] = items[at].Model.Id }, Patience);
                    found += newer is null ? 0 : 1;
                }
                catch (EngineException error)
                {
                    failed++;
                    problem = error.Kind;
                }
            }

            await LoadAsync();
            var result = found > 0 ? Text.Get("Newer_Found", found) : Text.Get("Newer_None");
            Say(
                failed > 0 ? InfoBarSeverity.Warning : InfoBarSeverity.Success,
                failed == 0 ? result
                    : failed == items.Count ? Text.Error(problem!)
                    : $"{result} {Text.Get("Newer_Failed", failed)}");
        }
        finally
        {
            NewerButton.IsEnabled = true;
        }
    }

    private async Task UpdateAsync(LibraryItem item)
    {
        if (Confirm is null || !await Confirm("Update", Text.Size(item.Model.Newer!.Size)))
        {
            return;
        }

        if (await OrderAsync("update", item) is { } answer)
        {
            Say(InfoBarSeverity.Success, (int)answer["downloads"]! > 0 ? Text.Get("Update_Added") : Text.Get("Newer_None"));
        }
    }

    private async void OnDelete(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            await DeleteAsync(item, onlyAside: false);
        }
    }

    private async void OnDeleteAside(object sender, RoutedEventArgs e)
    {
        if (ItemOf(sender) is { } item)
        {
            await DeleteAsync(item, onlyAside: true);
        }
    }

    private async Task DeleteAsync(LibraryItem item, bool onlyAside)
    {
        if (isOrdering || MakeDialog is null || Ask is null)
        {
            return;
        }

        isOrdering = true;
        Message.IsOpen = false;
        try
        {
            var request = new JsonObject { ["model"] = item.Model.Id, ["aside"] = onlyAside };
            var answer = (await engine!.SendAsync("paths", request, Patience))!;
            var paths = answer["paths"].Deserialize<List<string>>(Format)!;
            if (paths.Count > 0)
            {
                var key = onlyAside ? "DeleteAside" : "Delete";
                var dialog = MakeDialog(key);
                var text = Text.Get(key + "_Text", item.Name, paths.Count, Text.Size((long)answer["size"]!));
                if ((bool)answer["shared"]!)
                {
                    text += "\n\n" + Text.Get("Delete_Shared");
                }

                dialog.Content = new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap };
                dialog.DefaultButton = ContentDialogButton.Close;
                if (await Ask(dialog) != ContentDialogResult.Primary)
                {
                    return;
                }

                if (!await Recycler.MoveAsync(paths, WindowHandle?.Invoke() ?? 0))
                {
                    Say(InfoBarSeverity.Error, Text.Get("Delete_Failed"));
                    return;
                }
            }

            if (!onlyAside)
            {
                Recycler.Tidy((string)answer["root"]!, paths);
                await engine.SendAsync("forget", new() { ["model"] = item.Model.Id });
            }

            Say(InfoBarSeverity.Success, Text.Get("Delete_Done"));
        }
        catch (EngineException error)
        {
            Say(InfoBarSeverity.Error, Text.Error(error.Kind));
        }
        finally
        {
            isOrdering = false;
            await LoadAsync();
        }
    }
}
