// SPDX-License-Identifier: MIT
using System.Windows.Forms;

namespace BenchWin;

/// <summary>CPU time summed over the whole tree, focused or with a helper window in front.</summary>
internal static class Cpu
{
    public static object Run(IntPtr hwnd, uint root, int seconds, bool unfocused)
    {
        Form? cover = null;
        Thread? thread = null;
        if (unfocused)
        {
            var ready = new ManualResetEventSlim();
            thread = new Thread(() =>
            {
                var f = new Form { Text = "bench cover", StartPosition = FormStartPosition.Manual, Location = new(1500, 900), Size = new(200, 80), ShowInTaskbar = false };
                f.Shown += (_, _) => { cover = f; ready.Set(); };
                Application.Run(f);
            });
            thread.SetApartmentState(ApartmentState.STA);
            thread.Start();
            ready.Wait();
            WinTools.Focus(cover!.Handle);
        }
        else WinTools.Focus(hwnd);

        var startFocused = unfocused ? WinTools.IsForeground(cover!.Handle) : WinTools.IsForeground(hwnd);
        var last = new Dictionary<uint, long>();
        var cpuTicks = 0L;
        var begin = DateTime.UtcNow;
        for (var s = 0; s <= seconds; s++)
        {
            var started = DateTime.UtcNow;
            foreach (var pid in WinTools.Tree(root))
            {
                var h = Native.OpenProcess(Native.QueryLimited, false, pid);
                if (h == IntPtr.Zero) continue;
                if (Native.GetProcessTimes(h, out _, out _, out var k, out var u))
                {
                    var total = k.Ticks + u.Ticks;
                    if (last.TryGetValue(pid, out var before)) cpuTicks += total - before;
                    last[pid] = total;
                }
                Native.CloseHandle(h);
            }
            if (s < seconds) Thread.Sleep(Math.Max(0, 1000 - (int)(DateTime.UtcNow - started).TotalMilliseconds));
        }
        var wall = (DateTime.UtcNow - begin).TotalSeconds;
        var endFocused = unfocused ? WinTools.IsForeground(cover!.Handle) : WinTools.IsForeground(hwnd);
        var targetForeground = WinTools.IsForeground(hwnd);
        if (unfocused) { cover!.BeginInvoke(cover.Close); thread!.Join(); }
        return new { seconds = wall, cpuSeconds = cpuTicks / 1e7, percentOfOneCore = cpuTicks / 1e7 / wall * 100, processes = last.Count, focusHeldStartEnd = startFocused && endFocused, targetForegroundAtEnd = targetForeground };
    }
}
