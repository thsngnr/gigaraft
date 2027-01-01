// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Runtime.InteropServices;

namespace Gigaraft;

internal static partial class Native
{
    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool AllowSetForegroundWindow(uint processId);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool SetForegroundWindow(nint window);

    [LibraryImport("user32.dll")]
    internal static partial uint GetDpiForWindow(nint window);
}
