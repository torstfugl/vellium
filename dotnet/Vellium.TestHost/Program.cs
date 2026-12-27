// SPDX-License-Identifier: MIT
using System.Drawing;
using Microsoft.Extensions.FileProviders;
using Vellium;
using Vellium.AspNetCore;

namespace Vellium.TestHost;

/// <summary>
/// Opens one window for a test and prints what happens. A process can only run one event loop, and the loop needs the
/// main thread, so each test starts its own copy.
/// </summary>
internal static class Program
{
    private static readonly string PageRoot = Path.Combine(AppContext.BaseDirectory, "page");

    [STAThread]
    private static int Main(string[] args)
    {
        Console.OutputEncoding = new System.Text.UTF8Encoding(false);
        var direct = args[0] == "in-process" ? new VelliumServer(new Uri("http://127.0.0.1:27399")) : null;
        var server = StartServer(direct);
        try
        {
            using var window = new VelliumWindow(new WindowOptions
            {
                Title = "Vellium test",
                Size = new Size(640, 480),
                Chromeless = true,
                Activate = false,
                Background = args[0] == "background" ? Scenarios.Background : null,
                AppName = "VelliumTestHost",
                DataDirectory = args[1],
                AssetRoot = args[0] == "asset-root" ? PageRoot : null,
            });
            Record(window);
            Action<VelliumWindow> scenario = args[0] switch
            {
                "lifecycle" or "asset-root" or "in-process" => Scenarios.Lifecycle,
                "handler-throws" => Scenarios.HandlerThrows,
                "background" => Scenarios.ShowsBackground,
                _ => throw new ArgumentException($"Unknown scenario {args[0]}."),
            };
            scenario(window);
            var url = new Uri(server.Urls.First());
            if (direct is not null)
            {
                window.HandleRequests(direct.HandleAsync);
                var ports = System.Net.NetworkInformation.IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners();
                Console.WriteLine($"port open={ports.Any(port => port.Port == url.Port)}");
            }
            if (args[0] == "asset-root")
                window.Load(url, File.ReadAllText(Path.Combine(PageRoot, "index.html")), "image=secret; HttpOnly; Path=/");
            else
                window.Load(url);
            window.Run();
            Console.WriteLine($"run returned open={window.IsOpen} closed={window.IsClosed}");
        }
        catch (InvalidOperationException exception)
        {
            Console.WriteLine($"run threw {exception.Message}");
        }
        Task.Run(() => server.StopAsync()).GetAwaiter().GetResult();
        return 0;
    }

    private static void Record(VelliumWindow window)
    {
        window.Created += (_, _) => Console.WriteLine($"created handle={window.WindowHandle != 0}");
        window.Shown += (_, _) => Console.WriteLine("shown");
        window.StateChanged += (_, _) => Console.WriteLine($"state {window.State}");
        window.MessageReceived += (_, e) => Console.WriteLine($"message {e.Message}");
        window.Closed += (_, _) => Console.WriteLine("closed");
    }

    private static WebApplication StartServer(VelliumServer? direct)
    {
        var builder = WebApplication.CreateBuilder();
        if (direct is not null)
            builder.WebHost.UseVellium(direct);
        else
            builder.WebHost.UseUrls("http://127.0.0.1:0");
        builder.Logging.ClearProviders();
        var app = builder.Build();
        app.Use(async (context, next) =>
        {
            Console.WriteLine($"request {context.Request.Path}");
            if (context.Request.Path == "/")
            {
                context.Response.Headers.ContentSecurityPolicy = "default-src 'self'";
                context.Response.Cookies.Append("image", "secret", new CookieOptions { HttpOnly = true });
            }
            await next();
        });
        var page = new PhysicalFileProvider(PageRoot);
        app.UseDefaultFiles(new DefaultFilesOptions { FileProvider = page });
        app.UseStaticFiles(new StaticFileOptions { FileProvider = page });
        // Only the cookie opens this image, as an <img> cannot send a header.
        app.MapGet("/private.png", (HttpContext context) => context.Request.Cookies["image"] == "secret"
            ? Results.File(Path.Combine(page.Root, "dot.png"), "image/png")
            : Results.Unauthorized());
        app.MapGet("/events", async (HttpContext context) =>
        {
            context.Response.ContentType = "text/event-stream";
            await context.Response.WriteAsync("data: first\n\n");
            await context.Response.Body.FlushAsync();
            // The stream stays open, so the page only passes if it reads chunks as they arrive.
            await Task.Delay(Timeout.Infinite, context.RequestAborted).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
        });
        // More than Vellium queues for a page, so the writes have to wait for it.
        app.MapGet("/large", async (HttpContext context) =>
        {
            for (var at = 0; at < 5_000_000; at += 100_000)
                await context.Response.Body.WriteAsync(Enumerable.Range(at, 100_000).Select(i => (byte)(i % 251)).ToArray());
        });
        app.MapGet("/forever", async (HttpContext context) =>
        {
            await Task.Delay(Timeout.Infinite, context.RequestAborted).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            Console.WriteLine("request aborted");
        });
        Task.Run(() => app.StartAsync()).GetAwaiter().GetResult();
        return app;
    }
}
