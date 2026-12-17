// SPDX-License-Identifier: MIT
using System.Diagnostics;
using System.Text.Json;

namespace Vellium.Tests;

/// <summary>Runs on a desktop only. Set VELLIUM_WINDOW_TESTS=1, as for the Rust window tests.</summary>
public class WindowTests
{
    private sealed class WindowFactAttribute : FactAttribute
    {
        public WindowFactAttribute()
        {
            if (Environment.GetEnvironmentVariable("VELLIUM_WINDOW_TESTS") != "1")
                Skip = "Opens windows. Set VELLIUM_WINDOW_TESTS=1.";
        }
    }

    [WindowFact]
    public async Task AWindowLivesThroughMessagesStatesAndARefusedClose()
    {
        var (exitCode, lines) = await RunHostAsync("lifecycle");
        Assert.Equal(0, exitCode);

        Assert.Equal("created handle=True", lines[0]);
        var report = JsonDocument.Parse(lines.Single(line => line.StartsWith("message {"))["message ".Length..]);
        var expected = new Dictionary<string, object>
        {
            ["early"] = "function",
            ["served"] = true,
            ["imported"] = "module",
            ["stylesheet"] = "rgb(1, 2, 3)",
            ["lazy"] = "load",
            ["lazyStylesheet"] = "rgb(4, 5, 6)",
            ["image"] = "load",
            ["events"] = "data: first",
            ["worker"] = "worker module",
            ["stored"] = "yes",
        };
        Assert.Equal(JsonSerializer.Serialize(expected), JsonSerializer.Serialize(report));

        Assert.Contains("message echo ping æ 🎉", lines);
        Assert.Contains("invoke other thread=True", lines);
        Assert.Contains("invoke error=from the window", lines);
        Assert.Equal(["state Maximized", "state Normal"], lines.Where(line => line.StartsWith("state ")));
        Assert.Contains("resized", lines);
        Assert.Equal(
            ["closing cancel=True", "still open=True", "closing cancel=False", "closed", "run returned open=False closed=True"],
            lines.Where(line => line.Contains("clos") || line.StartsWith("still")));
    }

    [WindowFact]
    public async Task AFailingHandlerClosesTheWindowAndReachesTheCaller()
    {
        var (exitCode, lines) = await RunHostAsync("handler-throws");
        Assert.Equal(0, exitCode);
        Assert.Equal(["closed", "run threw a handler failed"], lines.TakeLast(2));
    }

    private static async Task<(int ExitCode, string[] Lines)> RunHostAsync(string scenario)
    {
        var data = Directory.CreateTempSubdirectory("vellium-dotnet-");
        try
        {
            // Same configuration as this assembly, in the sibling project's output.
            var host = AppContext.BaseDirectory.Replace("Vellium.Tests", "Vellium.TestHost");
            var start = new ProcessStartInfo("dotnet", [Path.Combine(host, "Vellium.TestHost.dll"), scenario, data.FullName])
            {
                RedirectStandardOutput = true,
                StandardOutputEncoding = System.Text.Encoding.UTF8,
            };
            using var process = Process.Start(start)!;
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(60));
            try
            {
                var output = await process.StandardOutput.ReadToEndAsync(timeout.Token);
                await process.WaitForExitAsync(timeout.Token);
                return (process.ExitCode, output.Split('\n', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries));
            }
            catch (OperationCanceledException)
            {
                process.Kill(entireProcessTree: true);
                throw new TimeoutException($"The {scenario} window did not finish.");
            }
        }
        finally
        {
            data.Delete(recursive: true);
        }
    }
}
