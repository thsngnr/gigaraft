// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Gigaraft;

/// <summary>The key of the user for Hugging Face.</summary>
public sealed partial class MainWindow
{
    /// <summary>The page of the site with everything filled in. The user still has to create the key there.</summary>
    private static readonly Uri NewKeyPage =
        new("https://huggingface.co/settings/tokens/new?displayName=Gigaraft&tokenType=fineGrained&canReadGatedRepos=true");

    private static readonly Uri KeysPage = new("https://huggingface.co/settings/tokens");

    private async Task<bool> IsSignedInAsync()
    {
        try
        {
            return (await engine.SendAsync("account"))?["name"] is not null;
        }
        catch (EngineException)
        {
            return false;
        }
    }

    /// <returns>True if the user is known now.</returns>
    private async Task<bool> SignInAsync()
    {
        var box = new PasswordBox { PlaceholderText = "hf_…", MinWidth = 420 };
        AutomationProperties.SetName(box, Text.Get("SignIn_Key"));
        var problem = new InfoBar { Severity = InfoBarSeverity.Error, IsClosable = false, Visibility = Visibility.Collapsed };
        var link = new HyperlinkButton { Content = new TextBlock { Text = Text.Get("SignIn_Create"), TextDecorations = Windows.UI.Text.TextDecorations.Underline }, NavigateUri = NewKeyPage, Padding = new(0, 4, 0, 4) };
        var hint = new TextBlock { Text = Text.Get("SignIn_Hint"), Style = (Style)Application.Current.Resources["InfoStyle"], TextWrapping = TextWrapping.Wrap };
        var dialog = Dialog("SignIn");
        dialog.Content = new StackPanel
        {
            Spacing = 10,
            Children = { new TextBlock { Text = Text.Get("SignIn_Text"), TextWrapping = TextWrapping.Wrap }, link, box, problem, hint },
        };
        dialog.IsPrimaryButtonEnabled = false;
        box.PasswordChanged += (_, _) => dialog.IsPrimaryButtonEnabled = box.Password.Trim().Length > 0;
        AutomationProperties.SetName(link, Text.Get("SignIn_Create"));
        var (isKnown, canWrite) = (false, false);
        dialog.PrimaryButtonClick += async (_, args) =>
        {
            // The site is asked before the dialog closes, so that a wrong key can be corrected.
            var deferral = args.GetDeferral();
            dialog.IsPrimaryButtonEnabled = box.IsEnabled = false;
            problem.IsOpen = false;
            problem.Visibility = Visibility.Collapsed;
            try
            {
                var answer = await engine.SendAsync("sign-in", new() { ["key"] = box.Password }, TimeSpan.FromSeconds(30));
                isKnown = true;
                canWrite = (bool)answer!["canWrite"]!;
                Show(InfoBarSeverity.Success, Text.Get("SignIn_Done", (string)answer["name"]!));
            }
            catch (EngineException error)
            {
                args.Cancel = true;
                problem.Message = Text.Error(error.Kind);
                problem.Visibility = Visibility.Visible;
                problem.IsOpen = true;
            }
            finally
            {
                box.IsEnabled = true;
                dialog.IsPrimaryButtonEnabled = box.Password.Trim().Length > 0;
                deferral.Complete();
            }
        };
        await AskAsync(dialog);
        if (canWrite)
        {
            var warning = Dialog("TooMuch");
            warning.Content = new TextBlock { Text = Text.Get("SignIn_CanWrite"), TextWrapping = TextWrapping.Wrap };
            warning.CloseButtonText = Text.Get("TooMuch_Keep");
            if (await AskAsync(warning) == ContentDialogResult.Primary)
            {
                await Windows.System.Launcher.LaunchUriAsync(KeysPage);
            }
        }

        return isKnown;
    }
}
