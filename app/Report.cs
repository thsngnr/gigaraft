// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Reflection;
using System.Text;

namespace Gigaraft;

/// <summary>
/// A report of a problem. It is only text that the user sees, can change and sends by e-mail.
/// Names of files, folders and links are not in it, because they can say something about the user.
/// </summary>
internal static class Report
{
    private const string Address = "support@gigaraft.com";

    /// <summary>Longer links are cut off or refused by some mail programs.</summary>
    private const int LongestLink = 1900;

    /// <summary>For example <c>Gigaraft 1.0.3</c>.</summary>
    public static string Program { get; } = $"Gigaraft {Assembly.GetExecutingAssembly().GetName().Version?.ToString(3)}";

    public static string Of(DownloadItem item)
    {
        var state = item.State;
        return Write("Report_Download",
            ("Report_Error", state.Error ?? state.Status),
            ("Report_Site", state.Site),
            ("Report_Size", $"{Text.Size(state.Downloaded)} / {(state.Total is { } size ? Text.Size(size) : "?")}"));
    }

    /// <summary>The name of a public repository is what the report is about.</summary>
    public static string OfModel(string site, string repo) =>
        Write("Report_Model", ("Report_Site", site), ("Report_Repo", repo));

    public static string General() => Write("Report_General");

    /// <param name="fits">False if the text has to be pasted into the mail by the user.</param>
    public static Uri Mail(string text, out bool fits)
    {
        var link = $"mailto:{Address}?subject=Gigaraft&body=";
        var full = link + Uri.EscapeDataString(text.ReplaceLineEndings("\r\n"));
        fits = full.Length <= LongestLink;
        return new(fits ? full : link + Uri.EscapeDataString(Text.Get("Report_Paste")));
    }

    private static string Write(string question, params (string Key, string Value)[] facts)
    {
        var text = new StringBuilder().AppendLine(Text.Get(question)).AppendLine().AppendLine();
        foreach (var (key, value) in facts)
        {
            text.AppendLine($"{Text.Get(key)}: {value}");
        }

        return text.AppendLine(Program)
            .Append($"Windows {Environment.OSVersion.Version.ToString(3)}, {System.Globalization.CultureInfo.CurrentUICulture.Name}")
            .ToString();
    }
}
