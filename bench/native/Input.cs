// SPDX-License-Identifier: MIT
using System.Runtime.InteropServices;

namespace BenchWin;

/// <summary>Real OS input. Every method assumes the caller already ran WinTools.Guard.</summary>
internal static class InputSend
{
    static readonly Dictionary<string, ushort> Named = new(StringComparer.OrdinalIgnoreCase)
    {
        ["backspace"] = 0x08, ["tab"] = 0x09, ["enter"] = 0x0D, ["escape"] = 0x1B, ["space"] = 0x20,
        ["pageup"] = 0x21, ["pagedown"] = 0x22, ["end"] = 0x23, ["home"] = 0x24,
        ["left"] = 0x25, ["up"] = 0x26, ["right"] = 0x27, ["down"] = 0x28, ["delete"] = 0x2E,
    };
    static readonly HashSet<ushort> Extended = [0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2E];

    static Native.Input Kb(ushort vk, ushort scan, uint flags) =>
        new() { Type = Native.InputKeyboard, U = new() { Key = new() { Vk = vk, Scan = scan, Flags = flags } } };

    static void Send(params Native.Input[] input)
    {
        Idle.Check();
        Native.SendInput((uint)input.Length, input, Marshal.SizeOf<Native.Input>());
        Idle.Sent();
    }

    static ushort Vk(string key)
    {
        if (Named.TryGetValue(key, out var vk)) return vk;
        if (key.Length == 1 && char.IsAsciiLetterOrDigit(key[0])) return (ushort)char.ToUpperInvariant(key[0]);
        throw new ArgumentException($"unknown key '{key}'");
    }

    /// <summary>A chord such as "ctrl+End" or "ctrl+shift+p". Modifiers are held around the final key.</summary>
    public static void Chord(string spec)
    {
        var parts = spec.Split('+');
        var mods = parts[..^1].Select(m => m.ToLowerInvariant() switch { "ctrl" => (ushort)0x11, "shift" => (ushort)0x10, "alt" => (ushort)0x12, _ => throw new ArgumentException($"unknown modifier '{m}'") }).ToList();
        var key = Vk(parts[^1]);
        var seq = new List<Native.Input>();
        seq.AddRange(mods.Select(m => Kb(m, 0, 0)));
        var ext = Extended.Contains(key) ? 1u : 0u;
        seq.Add(Kb(key, 0, ext));
        seq.Add(Kb(key, 0, ext | Native.KeyUp));
        seq.AddRange(Enumerable.Reverse(mods).Select(m => Kb(m, 0, Native.KeyUp)));
        Send([.. seq]);
    }

    public static void Text(string text)
    {
        foreach (var ch in text)
            Send(Kb(0, ch, Native.KeyUnicode), Kb(0, ch, Native.KeyUnicode | Native.KeyUp));
    }

    public static void Click(int x, int y)
    {
        Idle.Check();
        Native.SetCursorPos(x, y);
        Thread.Sleep(30);
        Send(Mouse(Native.MouseLeftDown, 0), Mouse(Native.MouseLeftUp, 0));
    }

    public static void MoveTo(int x, int y) => Native.SetCursorPos(x, y);

    public static void Wheel(int delta) => Send(Mouse(Native.MouseWheel, delta));

    static Native.Input Mouse(uint flags, int data) =>
        new() { Type = Native.InputMouse, U = new() { Mouse = new() { Flags = flags, Data = data } } };

    /// <summary>The point must sit over the target, or a click would land on whatever is above it.</summary>
    public static void RequireOver(IntPtr hwnd, int x, int y)
    {
        var over = Native.GetAncestor(Native.WindowFromPoint(new Native.Point { X = x, Y = y }), Native.GaRoot);
        if (over != hwnd) throw new InvalidOperationException($"point {x},{y} is not over the target window");
    }
}
