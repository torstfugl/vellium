// SPDX-License-Identifier: MIT
using System.Drawing;
using Microsoft.Extensions.FileProviders;
using Vellium;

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
        var server = StartServer();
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
                "lifecycle" or "asset-root" => Scenarios.Lifecycle,
                "handler-throws" => Scenarios.HandlerThrows,
                "background" => Scenarios.ShowsBackground,
                _ => throw new ArgumentException($"Unknown scenario {args[0]}."),
            };
            scenario(window);
            var url = new Uri(server.Urls.First());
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

    private static WebApplication StartServer()
    {
        var builder = WebApplication.CreateBuilder();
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
        Task.Run(() => app.StartAsync()).GetAwaiter().GetResult();
        return app;
    }
}
