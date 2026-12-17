// SPDX-License-Identifier: MIT
namespace BenchWin;

internal sealed record IdleResult(long IdleMs, uint Tick);

/// <summary>
/// Real user input detection. Windows counts injected input too, so the tick is recorded after each
/// send and any later difference means someone else touched the machine.
/// </summary>
internal static class Idle
{
    public static uint? Expect;

    public static uint Tick()
    {
        var info = new Native.LastInput { Size = 8 };
        Native.GetLastInputInfo(ref info);
        return info.Time;
    }

    public static long IdleMs() => unchecked((uint)Environment.TickCount - Tick());

    public static void Check()
    {
        if (Expect is { } e && Tick() != e) throw new InvalidOperationException("user input detected, aborting");
    }

    public static void Sent() { if (Expect is not null) Expect = Tick(); }
}
