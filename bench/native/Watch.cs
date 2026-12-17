// SPDX-License-Identifier: MIT
namespace BenchWin;

/// <summary>Launch timing read from the screen: window shown, first drawn frame, last change before quiet.</summary>
internal static class Watch
{
    public static object Run(uint root, string? match, double originMs, int timeoutMs, int quietMs, string outDir)
    {
        double? tWindow = null, tNonBlank = null, tSettled = null;
        Win? win = null;
        Capturer? cap = null;
        byte[]? prev = null;
        var lastChange = 0.0;
        var focused = false;
        var frames = 0;
        var lostForeground = 0;
        var end = WinTools.NowMs() + timeoutMs;
        while (WinTools.NowMs() < end)
        {
            var now = WinTools.NowMs();
            var seen = WinTools.Windows(WinTools.Tree(root), match).FirstOrDefault();
            if (seen is null) { Thread.Sleep(5); continue; }
            tWindow ??= now - originMs;
            if (!focused) { WinTools.Pin(seen.Handle); focused = WinTools.Focus(seen.Handle); }
            else if (!WinTools.IsForeground(seen.Handle)) { lostForeground++; WinTools.Focus(seen.Handle); }
            seen = WinTools.Describe(seen.Handle) ?? seen;
            if (win is null || win.Cw != seen.Cw || win.Ch != seen.Ch)
            {
                cap?.Dispose();
                cap = new Capturer(seen.Cw, seen.Ch);
                prev = null;
            }
            win = seen;
            cap!.Grab(win.Cx, win.Cy);
            var at = WinTools.NowMs();
            frames++;
            if (tNonBlank is null && Pixels.NonBlank(cap.Buf) >= 0.005)
            {
                tNonBlank = at - originMs;
                lastChange = at;
                cap.SavePng(Path.Combine(outDir, "first-frame.png"));
            }
            if (prev is not null && tNonBlank is not null && Pixels.Diff(cap.Buf, prev, 2) * 2 > cap.Buf.Length / 4 / 2000) lastChange = at;
            if (tNonBlank is not null && at - lastChange >= quietMs) { tSettled = lastChange - originMs; break; }
            prev = (byte[])cap.Buf.Clone();
            Thread.Sleep(8);
        }
        if (cap is not null) cap.SavePng(Path.Combine(outDir, "settled-frame.png"));
        return new
        {
            windowVisibleMs = tWindow, firstNonBlankMs = tNonBlank, settledMs = tSettled, captures = frames, foregroundAtStart = focused, lostForeground,
            hwnd = win?.Hwnd, title = win?.Title, cls = win?.Class, rect = win is null ? null : new { win.X, win.Y, win.W, win.H, clientW = win.Cw, clientH = win.Ch },
        };
    }
}
