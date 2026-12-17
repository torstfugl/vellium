// SPDX-License-Identifier: MIT
using System.Diagnostics;
using System.Windows.Forms;

namespace BenchWin;

/// <summary>Key to pixel latency, its measurement floor, and scroll frame cadence.</summary>
internal static class Probe
{
    static double Ms(long ticks) => ticks * 1000.0 / Stopwatch.Frequency;

    /// <summary>
    /// Key to pixel via desktop duplication: the response time is the compositor's present time of the first frame
    /// that changed a real area of the region after the key was injected. Both clocks are QPC.
    /// </summary>
    public static object Latency(IntPtr hwnd, uint root, int rx, int ry, int rw, int rh, int trials, Action<int> send)
    {
        var win = WinTools.Describe(hwnd) ?? throw new InvalidOperationException("window not found");
        var (sx, sy) = (win.Cx + rx, win.Cy + ry);
        using var dup = DesktopDup.Open(sx, sy);
        using var cap = new Capturer(rw, rh);
        var prev = new byte[cap.Buf.Length];
        var samples = new List<double>();
        var seenLate = new List<double>();
        int invalid = 0, missed = 0, unstable = 0;
        var minArea = Math.Max(150, rw * rh / 200);

        for (var t = 0; t < trials; t++)
        {
            WinTools.Guard(hwnd, root);
            if (!Quiet(dup, sx, sy, rw, rh, minArea)) { invalid++; continue; }
            cap.Grab(sx, sy);
            Array.Copy(cap.Buf, prev, prev.Length);
            var sent = Stopwatch.GetTimestamp();
            send(t);
            var hit = false;
            while (Ms(Stopwatch.GetTimestamp() - sent) < 600)
            {
                if (dup.Next(5, sx, sy, rw, rh) is not { } f || f.PresentQpc < sent || f.DirtyAreaInRegion < minArea) continue;
                samples.Add(Ms(f.PresentQpc - sent));
                seenLate.Add(Ms(Stopwatch.GetTimestamp() - f.PresentQpc));
                hit = true;
                break;
            }
            if (!hit) { missed++; continue; }
            Thread.Sleep(120);
            cap.Grab(sx, sy);
            // A blinking caret can dirty the region once. A typed glyph is still different 120 ms later.
            if (Pixels.Diff(cap.Buf, prev) < minArea / 10) { unstable++; samples.RemoveAt(samples.Count - 1); }
            Thread.Sleep(250);
        }
        return new { method = "dxgi-desktop-duplication", samplesMs = samples, invalid, missed, unstable, acquireDelayMsMedian = Median(seenLate), minDirtyArea = minArea };
    }

    /// <summary>Waits for 250 ms with no frame that dirties the region, so a caret blink is not taken for a response.</summary>
    static bool Quiet(DesktopDup dup, int x, int y, int w, int h, int minArea)
    {
        var deadline = Stopwatch.GetTimestamp() + Stopwatch.Frequency * 2;
        var quietSince = Stopwatch.GetTimestamp();
        while (Stopwatch.GetTimestamp() < deadline)
        {
            if (dup.Next(20, x, y, w, h) is { } f && f.DirtyAreaInRegion >= minArea / 4) quietSince = Stopwatch.GetTimestamp();
            else if (Ms(Stopwatch.GetTimestamp() - quietSince) >= 250) return true;
        }
        return false;
    }

    /// <summary>Same measurement against a window that does nothing but flip its colour on a key.</summary>
    public static object Floor(int trials)
    {
        Form? form = null;
        var ready = new ManualResetEventSlim();
        var thread = new Thread(() =>
        {
            var f = new Form { Text = "bench floor", FormBorderStyle = FormBorderStyle.None, StartPosition = FormStartPosition.Manual, Location = new(1400, 600), Size = new(300, 200), BackColor = Color.Black, KeyPreview = true, ShowInTaskbar = false };
            var dark = true;
            f.KeyDown += (_, _) => { dark = !dark; f.BackColor = dark ? Color.Black : Color.White; f.Refresh(); };
            f.Shown += (_, _) => { form = f; ready.Set(); };
            Application.Run(f);
        });
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        ready.Wait();
        var hwnd = form!.Handle;
        try
        {
            if (!WinTools.Focus(hwnd)) throw new InvalidOperationException("floor window did not become foreground");
            var root = (uint)Environment.ProcessId;
            return Latency(hwnd, root, 0, 0, 300, 200, trials, _ => InputSend.Chord("space"));
        }
        finally { form.BeginInvoke(form.Close); thread.Join(); }
    }

    public static object Wheel(IntPtr hwnd, uint root, int px, int py, int rx, int ry, int rw, int rh, int notches, int intervalMs, double hz)
    {
        var win = WinTools.Describe(hwnd) ?? throw new InvalidOperationException("window not found");
        WinTools.Guard(hwnd, root);
        InputSend.RequireOver(hwnd, win.Cx + px, win.Cy + py);
        InputSend.MoveTo(win.Cx + px, win.Cy + py);
        using var cap = new Capturer(rw, rh);
        var prev = new byte[cap.Buf.Length];
        cap.Grab(win.Cx + rx, win.Cy + ry);
        Array.Copy(cap.Buf, prev, prev.Length);
        var frames = new List<double>();
        var start = Stopwatch.GetTimestamp();
        var sent = 0;
        var total = notches * intervalMs + 1200.0;
        while (Ms(Stopwatch.GetTimestamp() - start) < total)
        {
            var now = Ms(Stopwatch.GetTimestamp() - start);
            if (sent < notches && now >= sent * (double)intervalMs)
            {
                if (!WinTools.IsForeground(hwnd)) throw new InvalidOperationException("target lost foreground during scroll");
                InputSend.Wheel(-120);
                sent++;
            }
            cap.Grab(win.Cx + rx, win.Cy + ry);
            var t = Ms(Stopwatch.GetTimestamp() - start);
            if (Pixels.Diff(cap.Buf, prev, 3) >= 40) { frames.Add(t); Array.Copy(cap.Buf, prev, prev.Length); }
        }
        var gaps = frames.Zip(frames.Skip(1), (a, b) => b - a).ToList();
        var vsync = 1000.0 / hz;
        var missed = gaps.Where(g => g > vsync * 1.5).Sum(g => Math.Round(g / vsync) - 1);
        var span = frames.Count > 1 ? frames[^1] - frames[0] : 0;
        return new { notches = sent, distinctFrames = frames.Count, spanMs = span, expectedFrames = Math.Round(span / vsync), missedFrames = missed, gapMsP50 = Median(gaps), gapMsP95 = Percentile(gaps, 95), gapMsMax = gaps.Count > 0 ? gaps.Max() : 0 };
    }

    public static double Median(List<double> v) => Percentile(v, 50);

    public static double Percentile(List<double> v, double p)
    {
        if (v.Count == 0) return double.NaN;
        var s = v.OrderBy(x => x).ToList();
        return s[Math.Max(0, (int)Math.Ceiling(p / 100 * s.Count) - 1)];
    }
}
