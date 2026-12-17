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
                AppName = "VelliumTestHost",
                DataDirectory = args[1],
            });
            Record(window);
            Action<VelliumWindow> scenario = args[0] switch
            {
                "lifecycle" => Scenarios.Lifecycle,
                "handler-throws" => Scenarios.HandlerThrows,
                _ => throw new ArgumentException($"Unknown scenario {args[0]}."),
            };
            scenario(window);
            window.Load(new Uri(server.Urls.First()));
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
            if (context.Request.Path == "/")
            {
                context.Response.Headers.ContentSecurityPolicy = "default-src 'self'";
                context.Response.Cookies.Append("image", "secret", new CookieOptions { HttpOnly = true });
            }
            await next();
        });
        var page = new PhysicalFileProvider(Path.Combine(AppContext.BaseDirectory, "page"));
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
