// SPDX-License-Identifier: MIT
using System.Text.Json;

namespace BenchWin;

/// <summary>One verb per call, JSON on stdout. The Node harness owns every decision.</summary>
internal static class Program
{
    static Dictionary<string, string> opts = new();
    static string S(string k, string d = "") => opts.GetValueOrDefault(k, d);
    static int I(string k, int d = 0) => opts.TryGetValue(k, out var v) ? int.Parse(v) : d;
    static IntPtr H() => new(long.Parse(S("hwnd")));
    static uint Root() => uint.Parse(S("root"));

    static int Main(string[] args)
    {
        Native.SetProcessDPIAware();
        if (args.Length == 0) return Fail("verb required");
        for (var i = 1; i + 1 < args.Length; i += 2) opts[args[i].TrimStart('-')] = args[i + 1];
        try
        {
            if (opts.TryGetValue("marker", out var mk)) WinTools.Marker = mk;
            if (opts.TryGetValue("tick", out var t)) Idle.Expect = uint.Parse(t);
            var result = Dispatch(args[0]);
            Console.WriteLine(JsonSerializer.Serialize(result is IdleResult ? result : new { result, tick = Idle.Expect ?? Idle.Tick() }));
            return 0;
        }
        catch (Exception e) { return Fail(e.Message); }
    }

    static int Fail(string message)
    {
        Console.WriteLine(JsonSerializer.Serialize(new { error = message }));
        return 1;
    }

    static object Dispatch(string verb)
    {
        switch (verb)
        {
            case "idle": return new IdleResult(Idle.IdleMs(), Idle.Tick());
            case "tree":
            {
                var exes = WinTools.Snapshot().ToDictionary(x => x.Pid, x => x.Exe);
                return WinTools.Tree(Root()).Order().Select(pid => new { pid, exe = exes.GetValueOrDefault(pid), cmd = S("cmd") == "1" ? WinTools.CommandLine(pid) : null }).ToList();
            }
            case "find": return WinTools.Windows(WinTools.Tree(Root()), S("match"));
            case "describe": return WinTools.Describe(H()) ?? throw new InvalidOperationException("no such window");
            case "focus": return new { foreground = WinTools.Focus(H()) };
            case "place":
                Native.ShowWindow(H(), Native.SwRestore);
                Native.MoveWindow(H(), I("x"), I("y"), I("w"), I("h"), true);
                WinTools.Pin(H());
                return WinTools.Describe(H())!;
            case "close": Native.PostMessage(H(), Native.WmClose, IntPtr.Zero, IntPtr.Zero); return new { posted = true };
            case "watch": return Watch.Run(Root(), S("match"), double.Parse(S("origin")), I("timeout", 60000), I("quiet", 1500), S("out"));
            case "shot": return Shot();
            case "key": WinTools.Guard(H(), Root()); InputSend.Chord(S("chord")); return new { sent = S("chord") };
            case "text": WinTools.Guard(H(), Root()); InputSend.Text(S("text")); return new { sent = S("text").Length };
            case "click":
            {
                var w = WinTools.Describe(H())!;
                WinTools.Guard(H(), Root());
                InputSend.RequireOver(H(), w.Cx + I("x"), w.Cy + I("y"));
                InputSend.Click(w.Cx + I("x"), w.Cy + I("y"));
                return new { clicked = true };
            }
            case "latency":
            {
                var w = WinTools.Describe(H())!;
                var (px, py) = (w.Cx + I("cx"), w.Cy + I("cy"));
                WinTools.Guard(H(), Root());
                InputSend.RequireOver(H(), px, py);
                InputSend.Click(px, py);
                Thread.Sleep(300);
                var keys = new[] { "shift+w", "backspace" };
                return Probe.Latency(H(), Root(), I("rx"), I("ry"), I("rw"), I("rh"), I("trials", 20), t => InputSend.Chord(keys[t % 2]));
            }
            case "floor": return Probe.Floor(I("trials", 40));
            case "wheel": return Probe.Wheel(H(), Root(), I("px"), I("py"), I("rx"), I("ry"), I("rw"), I("rh"), I("notches", 60), I("interval", 25), double.Parse(S("hz", "60")));
            case "cpu": return Cpu.Run(H(), Root(), I("seconds", 20), S("unfocused") == "1");
            default: throw new ArgumentException($"unknown verb '{verb}'");
        }
    }

    static object Shot()
    {
        var w = WinTools.Describe(H()) ?? throw new InvalidOperationException("no such window");
        using var cap = new Capturer(w.Cw, w.Ch);
        cap.Grab(w.Cx, w.Cy);
        cap.SavePng(S("out"));
        var text = S("ocr") == "1" ? Ocr.Read(cap) : null;
        return new { path = S("out"), foreground = WinTools.IsForeground(H()), nonBlank = Pixels.NonBlank(cap.Buf), ocr = text };
    }
}
