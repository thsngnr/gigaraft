// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;
using Microsoft.Windows.Globalization;

namespace Gigaraft;

public static class Program
{
    [STAThread]
    private static void Main()
    {
        WinRT.ComWrappersSupport.InitializeComWrappers();
        var settings = Settings.Load();

        // Before the key: from then on, other starts may already send their links here.
        var inbox = new Inbox();
        AppInstance.GetCurrent().Activated += (_, activation) => inbox.Add(Incoming.Of(activation));

        // One window per download list. A second start only brings the first one forward.
        var first = AppInstance.FindOrRegisterForKey(Settings.PipeName);
        if (!first.IsCurrent)
        {
            Native.AllowSetForegroundWindow(first.ProcessId);
            var activation = AppInstance.GetCurrent().GetActivatedEventArgs();
            Task.Run(() => first.RedirectActivationToAsync(activation).AsTask()).Wait();
            return;
        }

        inbox.Add(Incoming.Of(AppInstance.GetCurrent().GetActivatedEventArgs()));
        if (settings.Language is { Length: > 0 } language)
        {
            ApplicationLanguages.PrimaryLanguageOverride = language;
        }

        Application.Start(parameters =>
        {
            var queue = DispatcherQueue.GetForCurrentThread();
            SynchronizationContext.SetSynchronizationContext(new CarefulContext(queue));
            _ = new App(settings, inbox);
        });
    }
}
