// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Globalization;
using Microsoft.Windows.ApplicationModel.Resources;

namespace Gigaraft;

/// <summary>Everything the program says, in the language of the user.</summary>
public static class Text
{
    /// <summary>ERROR_MRM_NAMED_RESOURCE_NOT_FOUND</summary>
    private const int ResourceNotFound = unchecked((int)0x80073B17);

    private static readonly ResourceLoader Loader = new();

    /// <summary>How Windows is set up, whatever the language of the program is.</summary>
    private static readonly CultureInfo Region = CultureInfo.CurrentCulture;

    /// <summary>Without this an English window would have Turkish names of months on a Turkish computer.</summary>
    public static void UseOneLanguage()
    {
        var culture = CultureInfo.GetCultureInfo(Get("Culture"));
        if (culture.TwoLetterISOLanguageName != Region.TwoLetterISOLanguageName)
        {
            CultureInfo.CurrentCulture = CultureInfo.DefaultThreadCurrentCulture = culture;
        }
    }

    public static string Get(string key) => Loader.GetString(key);

    public static string Get(string key, params object[] values) =>
        string.Format(CultureInfo.CurrentCulture, Get(key), values);

    /// <summary>Null if there is no such text. For keys that come from outside.</summary>
    public static string? Find(string key)
    {
        try
        {
            return Get(key) is { Length: > 0 } text ? text : null;
        }
        catch (Exception error) when (error.HResult == ResourceNotFound)
        {
            return null;
        }
    }

    public static string Error(string kind) => Find("Error_" + kind) ?? Get("Error_internal");

    /// <summary>Decimal units, like the sites that offer the files.</summary>
    public static string Size(long bytes)
    {
        string[] units = ["KB", "MB", "GB", "TB"];
        var value = bytes / 1000.0;
        var unit = 0;
        while (value >= 999.95 && unit + 1 < units.Length)
        {
            value /= 1000;
            unit++;
        }

        return $"{value.ToString(unit == 0 ? "0" : "0.0", CultureInfo.CurrentCulture)} {units[unit]}";
    }

    /// <summary>For example <c>13,6 / 21,2 GB</c>.</summary>
    public static string Progress(long done, long total)
    {
        var (first, second) = (Size(done), Size(total));
        var unit = second[second.LastIndexOf(' ')..];
        return $"{(first.EndsWith(unit) ? first[..^unit.Length] : first)} / {second}";
    }

    /// <summary>A time of day, as Windows writes it.</summary>
    public static string Clock(int minute) =>
        TimeOnly.MinValue.AddMinutes(minute).ToString("t", Region);

    /// <summary>A rough number, for example <c>12,3 bin</c>.</summary>
    public static string Count(long number) => number switch
    {
        < 1000 => number.ToString(CultureInfo.CurrentCulture),
        < 1_000_000 => Get("Count_Thousand", Rough(number / 1000.0)),
        _ => Get("Count_Million", Rough(number / 1_000_000.0)),
    };

    private static string Rough(double value) =>
        (value < 10 ? Math.Floor(value * 10) / 10 : Math.Floor(value)).ToString("0.#", CultureInfo.CurrentCulture);

    public static string Duration(double seconds) => seconds switch
    {
        < 60 => Get("Seconds", Math.Max(1, (int)seconds)),
        < 3600 => Get("Minutes", (int)Math.Round(seconds / 60)),
        < 172800 => Get("Hours", (int)(seconds / 3600), (int)(seconds % 3600 / 60)),
        _ => Get("Days", (int)(seconds / 86400)),
    };
}
