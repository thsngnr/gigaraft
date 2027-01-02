// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Gigaraft;

/// <summary>Signing in to Hugging Face: in the browser, or with a key that the user has created.</summary>
public sealed partial class MainWindow
{
    /// <summary>The page of the site with everything filled in. The user still has to create the key there.</summary>
    private static readonly Uri NewKeyPage =
        new("https://huggingface.co/settings/tokens/new?displayName=Gigaraft&tokenType=fineGrained&canReadGatedRepos=true");

    private static readonly Uri KeysPage = new("https://huggingface.co/settings/tokens");

    /// <summary>A little longer than the engine waits for the browser.</summary>
    private static readonly TimeSpan BrowserPatience = TimeSpan.FromMinutes(6);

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

    private static TextBlock Paragraph(string key) => new() { Text = Text.Get(key), TextWrapping = TextWrapping.Wrap };

    private static InfoBar ProblemBar() => new() { Severity = InfoBarSeverity.Error, IsClosable = false, Visibility = Visibility.Collapsed };

    private static void Say(InfoBar problem, string? text)
    {
        problem.Message = text ?? "";
        problem.IsOpen = text is not null;
        problem.Visibility = text is null ? Visibility.Collapsed : Visibility.Visible;
    }

    /// <returns>True if the user is known now.</returns>
    private async Task<bool> SignInAsync()
    {
        var problem = ProblemBar();
        var waiting = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            Visibility = Visibility.Collapsed,
            Children = { new ProgressRing { IsActive = true, Width = 20, Height = 20 }, new TextBlock { Text = Text.Get("Browser_Waiting"), TextWrapping = TextWrapping.Wrap, MaxWidth = 380, VerticalAlignment = VerticalAlignment.Center } },
        };
        var hint = Paragraph("Browser_Hint");
        hint.Style = (Style)Application.Current.Resources["InfoStyle"];
        var dialog = Dialog("Browser");
        dialog.SecondaryButtonText = Text.Get("Browser_Key");
        dialog.Content = new StackPanel { Spacing = 12, MinWidth = 420, Children = { Paragraph("Browser_Text"), waiting, problem, hint } };
        var isKnown = false;
        var isOpen = true;
        var turn = 0;
        dialog.PrimaryButtonClick += async (_, args) =>
        {
            // The dialog stays until the browser comes back.
            args.Cancel = true;
            var mine = ++turn;
            Say(problem, null);
            try
            {
                var page = (string)(await engine.SendAsync("browser-sign-in"))!["page"]!;
                if (!isOpen)
                {
                    await engine.SendAsync("cancel-sign-in");
                    return;
                }

                waiting.Visibility = Visibility.Visible;
                dialog.PrimaryButtonText = Text.Get("Browser_Again");
                if (!await Windows.System.Launcher.LaunchUriAsync(new(page)))
                {
                    Say(problem, Text.Get("Browser_Closed"));
                }

                var answer = await engine.SendAsync("browser-signed-in", patience: BrowserPatience);
                isKnown = true;
                Show(InfoBarSeverity.Success, Text.Get("SignIn_Done", (string)answer!["name"]!));
                dialog.Hide();
                Activate();
            }
            catch (EngineException error) when (mine == turn && isOpen)
            {
                // A newer try has its own answer.
                Say(problem, Text.Error(error.Kind));
                waiting.Visibility = Visibility.Collapsed;
                dialog.PrimaryButtonText = Text.Get("Browser_Primary");
            }
            catch (EngineException)
            {
                // Nobody waits for it any more.
            }
        };
        var result = await AskAsync(dialog);
        isOpen = false;
        if (isKnown)
        {
            return true;
        }

        try
        {
            await engine.SendAsync("cancel-sign-in");
        }
        catch (EngineException)
        {
            // Then there is nothing to cancel.
        }

        return result == ContentDialogResult.Secondary && await SignInWithKeyAsync();
    }

    private async Task<bool> SignInWithKeyAsync()
    {
        var box = new PasswordBox { PlaceholderText = "hf_…", MinWidth = 420 };
        AutomationProperties.SetName(box, Text.Get("SignIn_Key"));
        var problem = ProblemBar();
        var link = new HyperlinkButton { Content = new TextBlock { Text = Text.Get("SignIn_Create"), TextDecorations = Windows.UI.Text.TextDecorations.Underline }, NavigateUri = NewKeyPage, Padding = new(0, 4, 0, 4) };
        var hint = Paragraph("SignIn_Hint");
        hint.Style = (Style)Application.Current.Resources["InfoStyle"];
        var dialog = Dialog("SignIn");
        dialog.Content = new StackPanel { Spacing = 10, Children = { Paragraph("SignIn_Text"), link, box, problem, hint } };
        dialog.IsPrimaryButtonEnabled = false;
        box.PasswordChanged += (_, _) => dialog.IsPrimaryButtonEnabled = box.Password.Trim().Length > 0;
        AutomationProperties.SetName(link, Text.Get("SignIn_Create"));
        var (isKnown, canWrite) = (false, false);
        dialog.PrimaryButtonClick += async (_, args) =>
        {
            // The site is asked before the dialog closes, so that a wrong key can be corrected.
            var deferral = args.GetDeferral();
            dialog.IsPrimaryButtonEnabled = box.IsEnabled = false;
            Say(problem, null);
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
                Say(problem, Text.Error(error.Kind == "login-refused" ? "key-refused" : error.Kind));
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
            warning.Content = Paragraph("SignIn_CanWrite");
            warning.CloseButtonText = Text.Get("TooMuch_Keep");
            if (await AskAsync(warning) == ContentDialogResult.Primary)
            {
                await Windows.System.Launcher.LaunchUriAsync(KeysPage);
            }
        }

        return isKnown;
    }
}
