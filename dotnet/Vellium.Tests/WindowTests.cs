// SPDX-License-Identifier: MIT
using System.Diagnostics;
using System.Text.Json;

namespace Vellium.Tests;

/// <summary>Runs on a desktop only. Set VELLIUM_WINDOW_TESTS=1, as for the Rust window tests.</summary>
public class WindowTests
{
    private static readonly string? SkipReason =
        Environment.GetEnvironmentVariable("VELLIUM_WINDOW_TESTS") == "1"
            ? null
            : "Opens windows. Set VELLIUM_WINDOW_TESTS=1.";

    private sealed class WindowFactAttribute : FactAttribute
    {
        public WindowFactAttribute() => Skip = SkipReason;
    }

    private sealed class WindowTheoryAttribute : TheoryAttribute
    {
        public WindowTheoryAttribute() => Skip = SkipReason;
    }

    private static readonly string[] StaticFiles =
        ["/", "/style.css", "/main.js", "/dependency.js", "/lazy.css", "/worker.js"];

    /// <summary>The page cannot tell where its files come from. Only the server's log can.</summary>
    [WindowTheory]
    [InlineData("lifecycle", true)]
    [InlineData("asset-root", false)]
    [InlineData("in-process", true)]
    public async Task AWindowLivesThroughMessagesStatesAndARefusedClose(string scenario, bool requestsFiles)
    {
        var (exitCode, output) = await RunHostAsync(scenario);
        Assert.Equal(0, exitCode);
        var requests = output.Where(line => line.StartsWith("request ")).Select(line => line["request ".Length..]).ToHashSet();
        Assert.Superset(new HashSet<string> { "/private.png", "/events", "aborted" }, requests);
        Assert.Equal(requestsFiles ? StaticFiles : [], StaticFiles.Where(requests.Contains));
        Assert.Equal(scenario == "in-process" ? ["port open=False"] : [], output.Where(line => line.StartsWith("port ")));
        var lines = output.Where(line => !line.StartsWith("request ") && !line.StartsWith("port ")).ToArray();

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
            ["large"] = "5000000 true",
            ["aborted"] = "AbortError",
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
        Assert.Equal(["closed", "run threw a handler failed"], lines.Where(line => !line.StartsWith("request ")).TakeLast(2));
    }

    [WindowFact]
    public async Task ABackgroundShowsBeforeThePage()
    {
        if (!OperatingSystem.IsWindows())
            return;
        var (exitCode, lines) = await RunHostAsync("background");
        Assert.Equal(0, exitCode);
        Assert.Contains("background first=True", lines);
    }

    private static async Task<(int ExitCode, string[] Lines)> RunHostAsync(string scenario)
    {
        var data = Directory.CreateTempSubdirectory("vellium-dotnet-");
        try
        {
            // Same configuration as this assembly, in the sibling project's output.
            var host = AppContext.BaseDirectory.Replace("Vellium.Tests", "Vellium.TestHost");
            // A host that was published as native code runs the same scenarios.
            var native = Environment.GetEnvironmentVariable("VELLIUM_TEST_HOST");
            var start = native is null
                ? new ProcessStartInfo("dotnet", [Path.Combine(host, "Vellium.TestHost.dll"), scenario, data.FullName])
                : new ProcessStartInfo(native, [scenario, data.FullName]);
            start.RedirectStandardOutput = true;
            start.StandardOutputEncoding = System.Text.Encoding.UTF8;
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
