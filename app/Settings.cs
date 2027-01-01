// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Security.Principal;
using System.Text.Json;
using Windows.Storage;

namespace Gigaraft;

/// <summary>What the user has chosen, kept next to the download list.</summary>
public sealed class Settings
{
    private static readonly JsonSerializerOptions Format = new(JsonSerializerDefaults.Web) { WriteIndented = true };

    public string? Folder { get; set; }

    /// <summary>For example <c>tr-TR</c>. Follows Windows when empty.</summary>
    public string? Language { get; set; }

    /// <summary><c>light</c> or <c>dark</c>. Follows Windows when empty.</summary>
    public string? Theme { get; set; }

    /// <summary>Whether the list of models also shows those without GGUF files.</summary>
    public bool AnyFormat { get; set; }

    /// <summary>What of the list of models is hidden because of its size: null, <c>no</c> or <c>card</c>.</summary>
    public string? Fitting { get; set; }

    /// <summary>
    /// Where the download list is. <c>--data &lt;folder&gt;</c> is for a shortcut to another list, the variable for
    /// trying the program without touching the real one.
    /// </summary>
    public static string DataFolder { get; } = Path.GetFullPath(
        Given() is { Length: > 0 } folder
            ? folder
            : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Gigaraft"));

    /// <summary>Different for every user and every download list.</summary>
    public static string PipeName { get; } = MakePipeName();

    private static string FilePath => Path.Combine(DataFolder, "settings.json");

    public static Settings Load()
    {
        try
        {
            return JsonSerializer.Deserialize<Settings>(File.ReadAllText(FilePath), Format) ?? new();
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            return new();
        }
    }

    /// <summary>False if it could not be written. The choice still holds until the program ends.</summary>
    public bool Save()
    {
        try
        {
            Directory.CreateDirectory(DataFolder);
            var draft = FilePath + ".new";
            File.WriteAllText(draft, JsonSerializer.Serialize(this, Format));
            File.Move(draft, FilePath, overwrite: true);
            return true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    public string DownloadFolder() => Folder is { Length: > 0 } ? Folder : UserDataPaths.GetDefault().Downloads;

    private static string? Given() =>
        Environment.GetCommandLineArgs() is [_, "--data", var folder, ..]
            ? folder
            : Environment.GetEnvironmentVariable("DM_DATA");

    private static string MakePipeName()
    {
        using var user = WindowsIdentity.GetCurrent();
        var folder = System.Text.Encoding.UTF8.GetBytes(DataFolder.ToUpperInvariant());
        var hash = Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(folder))[..12];
        return $"gigaraft-{user.User}-{hash}";
    }
}
