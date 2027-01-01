// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;

namespace Gigaraft;

public partial class App : Application
{
    private readonly Settings settings;
    private readonly AppInstance instance;
    private MainWindow? window;

    public App(Settings settings, AppInstance instance)
    {
        this.settings = settings;
        this.instance = instance;
        Text.UseOneLanguage();
        InitializeComponent();
        UnhandledException += (_, e) => WriteDown(e.Exception);
        AppDomain.CurrentDomain.UnhandledException += (_, e) => WriteDown((Exception)e.ExceptionObject);
    }

    /// <summary>Only the last crash, and only on this computer.</summary>
    internal static void WriteDown(Exception error)
    {
        try
        {
            File.WriteAllText(Path.Combine(Settings.DataFolder, "last-crash.txt"), $"{DateTime.Now:s}\n{error}\n");
        }
        catch (Exception problem) when (problem is IOException or UnauthorizedAccessException)
        {
            // The program is ending anyway.
        }
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        window = new MainWindow(settings);
        window.Activate();
        var queue = DispatcherQueue.GetForCurrentThread();
        instance.Activated += (_, _) => queue.TryEnqueue(window.BringToFront);
    }
}
