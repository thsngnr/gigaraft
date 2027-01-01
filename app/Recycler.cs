// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using System.Runtime.InteropServices;

namespace Gigaraft;

/// <summary>Moves files to the Recycle Bin. Windows asks by itself if something is too large for it.</summary>
internal static partial class Recycler
{
    private const uint Delete = 3;

    /// <summary>To the bin, without the questions we have asked already, but with a warning before deleting for good.</summary>
    private const ushort Options = 0x0040 | 0x0010 | 0x0004 | 0x0400 | 0x4000;

    /// <returns>False if something is still there.</returns>
    public static Task<bool> MoveAsync(IReadOnlyList<string> paths, nint window)
    {
        var done = new TaskCompletionSource<bool>();
        var thread = new Thread(() =>
        {
            var moved = Move(string.Concat(paths.Select(path => path + "\0")) + "\0", window);
            done.SetResult(moved && !paths.Any(File.Exists));
        });
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        return done.Task;
    }

    /// <summary>Removes folders in which nothing is left, up to this one and the one around it.</summary>
    public static void Tidy(string root, IEnumerable<string> paths)
    {
        var folders = paths.Select(Path.GetDirectoryName).OfType<string>().Distinct().ToList();
        foreach (var start in folders.OrderByDescending(folder => folder.Length).Append(root))
        {
            try
            {
                for (var folder = start; folder is not null && folder.StartsWith(root, StringComparison.OrdinalIgnoreCase); folder = Path.GetDirectoryName(folder))
                {
                    Directory.Delete(folder);
                }

                if (Path.GetDirectoryName(root) is { } owner)
                {
                    Directory.Delete(owner);
                }
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                // Not empty, or in use. Then it stays.
            }
        }
    }

    private static unsafe bool Move(string paths, nint window)
    {
        fixed (char* from = paths)
        {
            var operation = new Operation { Window = window, Action = Delete, From = from, Flags = Options };
            return SHFileOperationW(ref operation) == 0 && operation.Aborted == 0;
        }
    }

    [LibraryImport("shell32.dll")]
    private static partial int SHFileOperationW(ref Operation operation);

    [StructLayout(LayoutKind.Sequential)]
    private unsafe struct Operation
    {
        public nint Window;
        public uint Action;
        public char* From;
        public char* To;
        public ushort Flags;
        public int Aborted;
        public nint Mappings;
        public char* Title;
    }
}
