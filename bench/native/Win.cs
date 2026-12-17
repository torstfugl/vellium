// SPDX-License-Identifier: MIT
using System.Diagnostics;
using System.Text.RegularExpressions;

namespace BenchWin;

internal sealed record Win(long Hwnd, uint Pid, string Title, string Class, int X, int Y, int W, int H, int Cx, int Cy, int Cw, int Ch)
{
    [System.Text.Json.Serialization.JsonIgnore] public IntPtr Handle => new(Hwnd);
}

/// <summary>Process tree, window lookup and the foreground guard every input command goes through.</summary>
internal static class WinTools
{
    public static double NowMs() => (DateTime.UtcNow - DateTime.UnixEpoch).TotalMilliseconds;

    public sealed record Proc(uint Pid, uint Parent, string Exe);

    public static List<Proc> Snapshot()
    {
        var list = new List<Proc>();
        var snap = Native.CreateToolhelp32Snapshot(Native.Th32Process, 0);
        var e = new Native.ProcessEntry { Size = (uint)System.Runtime.InteropServices.Marshal.SizeOf<Native.ProcessEntry>() };
        for (var ok = Native.Process32FirstW(snap, ref e); ok; ok = Native.Process32NextW(snap, ref e))
            list.Add(new Proc(e.ProcessId, e.ParentProcessId, e.ExeFile));
        Native.CloseHandle(snap);
        return list;
    }

    /// <summary>Command line of another process of the same user, or empty when it cannot be read.</summary>
    public static string CommandLine(uint pid)
    {
        var h = Native.OpenProcess(Native.QueryLimited, false, pid);
        if (h == IntPtr.Zero) return "";
        try
        {
            var size = 1024;
            for (var attempt = 0; attempt < 3; attempt++)
            {
                var buf = System.Runtime.InteropServices.Marshal.AllocHGlobal(size);
                try
                {
                    var status = Native.NtQueryInformationProcess(h, 60, buf, size, out var needed);
                    if (status == 0) return System.Runtime.InteropServices.Marshal.PtrToStringUni(System.Runtime.InteropServices.Marshal.ReadIntPtr(buf, 8), System.Runtime.InteropServices.Marshal.ReadInt16(buf) / 2) ?? "";
                    if (status != unchecked((int)0xC0000004)) return "";
                    size = needed;
                }
                finally { System.Runtime.InteropServices.Marshal.FreeHGlobal(buf); }
            }
            return "";
        }
        finally { Native.CloseHandle(h); }
    }

    /// <summary>Set from --marker: the run's own profile folder, which its WebView2 user data folder lives in.</summary>
    public static string? Marker;

    /// <summary>
    /// The root and every descendant, plus every msedgewebview2 whose command line names this run's profile folder
    /// and their descendants. Other apps' WebView2 processes use a different folder and stay out.
    /// </summary>
    public static HashSet<uint> Tree(uint root)
    {
        var procs = Snapshot();
        var set = new HashSet<uint> { root };
        if (Marker is { Length: > 0 })
        {
            var marker = Marker.Replace('/', '\\');
            foreach (var p in procs)
                if (p.Exe.Equals("msedgewebview2.exe", StringComparison.OrdinalIgnoreCase) && CommandLine(p.Pid).Replace('/', '\\').Contains(marker, StringComparison.OrdinalIgnoreCase))
                    set.Add(p.Pid);
        }
        for (var grew = true; grew;)
        {
            grew = false;
            foreach (var p in procs)
                if (!set.Contains(p.Pid) && set.Contains(p.Parent) && IsChild(p)) { set.Add(p.Pid); grew = true; }
        }
        return set;
    }

    /// <summary>Windows reuses process IDs, so a parent ID only counts when that process started before its child.</summary>
    static bool IsChild(Proc p) => Started(p.Pid) is { } child && Started(p.Parent) is { } parent && parent <= child;

    static long? Started(uint pid)
    {
        var h = Native.OpenProcess(Native.QueryLimited, false, pid);
        if (h == IntPtr.Zero) return null;
        try { return Native.GetProcessTimes(h, out var created, out _, out _, out _) ? created.Ticks : null; }
        finally { Native.CloseHandle(h); }
    }

    static string Text(Func<char[], int> read) { var b = new char[256]; var n = read(b); return new string(b, 0, n); }

    public static List<Win> Windows(HashSet<uint> pids, string? titleMatch = null)
    {
        var re = titleMatch is { Length: > 0 } ? new Regex(titleMatch) : null;
        var found = new List<Win>();
        Native.EnumWindows((h, _) =>
        {
            Native.GetWindowThreadProcessId(h, out var pid);
            if (!pids.Contains(pid) || !Native.IsWindowVisible(h) || (Native.GetWindowLong(h, Native.GwlExStyle) & Native.ExToolWindow) != 0) return true;
            Native.GetWindowRect(h, out var r);
            Native.GetClientRect(h, out var c);
            var origin = new Native.Point();
            Native.ClientToScreen(h, ref origin);
            var title = Text(b => Native.GetWindowText(h, b, b.Length));
            if (c.Right < 200 || c.Bottom < 150 || (re != null && !re.IsMatch(title))) return true;
            found.Add(new Win(h.ToInt64(), pid, title, Text(b => Native.GetClassName(h, b, b.Length)), r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top, origin.X, origin.Y, c.Right, c.Bottom));
            return true;
        }, IntPtr.Zero);
        return found.OrderByDescending(w => w.Cw * w.Ch).ToList();
    }

    public static Win? Describe(IntPtr hwnd)
    {
        Native.GetWindowThreadProcessId(hwnd, out var pid);
        return Windows(new HashSet<uint> { pid }).FirstOrDefault(w => w.Hwnd == hwnd.ToInt64());
    }

    /// <summary>Asks for foreground without synthesising any key. The caller must still check the result.</summary>
    public static bool Focus(IntPtr hwnd)
    {
        for (var i = 0; i < 10; i++)
        {
            if (Native.IsIconic(hwnd)) Native.ShowWindow(hwnd, Native.SwRestore);
            var fg = Native.GetForegroundWindow();
            var fgThread = Native.GetWindowThreadProcessId(fg, out _);
            var me = Native.GetCurrentThreadId();
            var attached = fgThread != me && Native.AttachThreadInput(me, fgThread, true);
            Native.BringWindowToTop(hwnd);
            Native.SetForegroundWindow(hwnd);
            if (attached) Native.AttachThreadInput(me, fgThread, false);
            Thread.Sleep(60);
            if (IsForeground(hwnd)) return true;
        }
        return false;
    }

    /// <summary>Keeps the target above every other window so a capture never reads someone else's pixels.</summary>
    public static void Pin(IntPtr hwnd) => Native.SetWindowPos(hwnd, new IntPtr(-1), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010);

    public static bool IsForeground(IntPtr hwnd) => Native.GetAncestor(Native.GetForegroundWindow(), Native.GaRoot) == hwnd;

    /// <summary>Input goes only to the window this run launched, and only while it is foreground.</summary>
    public static void Guard(IntPtr hwnd, uint root)
    {
        Native.GetWindowThreadProcessId(hwnd, out var pid);
        if (!Tree(root).Contains(pid)) throw new InvalidOperationException("window does not belong to the launched process tree");
        if (!IsForeground(hwnd)) throw new InvalidOperationException("target window is not foreground, refusing to send input");
    }
}
