// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Text.RegularExpressions;
using Microsoft.Windows.AppLifecycle;
using Windows.ApplicationModel.Activation;

namespace Gigaraft;

/// <summary>
/// A link from outside, usually from the browser extension:
/// <c>gigaraft://open?link=…&amp;file=…</c>. Any web page can open such an address too, so the link is only
/// shown. Nothing is downloaded until the user presses the button.
/// </summary>
/// <param name="File">The file of a model that the user has chosen in the browser.</param>
internal sealed partial record Incoming(Uri Link, string? File)
{
    private const int Longest = 8000;

    private static readonly string[] ModelSites =
        ["huggingface.co", "www.huggingface.co", "hf.co", "modelscope.cn", "www.modelscope.cn"];

    /// <summary>Leads to a page where the user chooses files, and not to one file.</summary>
    public bool IsModel => IsOnModelSite(Link) && !Link.AbsolutePath.Contains("/blob/") && !Link.AbsolutePath.Contains("/resolve/");

    public static Incoming? Of(AppActivationArguments? activation) => activation?.Data switch
    {
        IProtocolActivatedEventArgs protocol => Read(protocol.Uri?.OriginalString),
        // Without a package the address is a part of the command line.
        ILaunchActivatedEventArgs launch => Read(Address().Match(launch.Arguments ?? "").Value),
        _ => null,
    };

    public static Incoming? Read(string? address)
    {
        if (address is not { Length: > 0 and <= Longest }
            || !Uri.TryCreate(address, UriKind.Absolute, out var uri)
            || uri.Scheme != "gigaraft"
            || uri.Host != "open")
        {
            return null;
        }

        string? link = null, file = null;
        foreach (var part in address[(address.IndexOf('?') + 1)..].Split('#')[0].Split('&'))
        {
            var (name, value) = part.Split('=', 2) is [var left, var right] ? (left, Uri.UnescapeDataString(right)) : (part, "");
            if (name == "link")
            {
                link ??= value;
            }
            else if (name == "file")
            {
                file ??= value;
            }
        }

        // A name in front of the site is only good for deceiving: https://huggingface.co@example.com/
        if (link is null
            || link.Any(letter => char.IsControl(letter) || char.IsWhiteSpace(letter))
            || !Uri.TryCreate(link, UriKind.Absolute, out var target)
            || target.Scheme is not ("http" or "https")
            || target.Host.Length == 0
            || target.UserInfo.Length > 0)
        {
            return null;
        }

        return new(target, IsOnModelSite(target) && file is { Length: > 0 } ? file : null);
    }

    private static bool IsOnModelSite(Uri link) => ModelSites.Contains(link.Host);

    [GeneratedRegex("gigaraft://[^\\s\"]+", RegexOptions.IgnoreCase)]
    private static partial Regex Address();
}
