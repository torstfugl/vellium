// SPDX-License-Identifier: MIT
using System.Text.Json;
using Vellium;

namespace HelloDotnet;

internal static class Program
{
    [STAThread]
    private static int Main()
    {
        VelliumWindow.Prepare();
        var server = StartServer();
        // The window comes from the app's own server, so the page has one HTTP origin for scripts, data and storage.
        using var window = new VelliumWindow(new WindowOptions
        {
            Title = "Hello .NET",
            Size = new(900, 600),
            MinSize = new(480, 320),
            Chromeless = true,
            AssetRoot = server.Environment.WebRootPath,
            DataDirectory = Environment.GetEnvironmentVariable("HELLO_DATA_DIR"),
            Activate = Environment.GetEnvironmentVariable("HELLO_INACTIVE") is null,
            TestControlPath = Environment.GetEnvironmentVariable("HELLO_TEST_CONTROL"),
        });

        var confirmedClose = false;
        window.MessageReceived += (_, e) => OnMessage(window, e.Message);
        window.StateChanged += (_, _) => SendState(window);
        window.Closing += (_, e) =>
        {
            // The first attempt only asks the page to confirm.
            e.Cancel = !confirmedClose;
            confirmedClose = true;
            if (e.Cancel)
                Send(window, new { type = "confirm-close" });
        };

        window.Load(new Uri(server.Urls.First()));
        window.Run();
        Task.Run(() => server.StopAsync()).GetAwaiter().GetResult();
        return 0;
    }

    private static WebApplication StartServer()
    {
        var builder = WebApplication.CreateBuilder(new WebApplicationOptions
        {
            ContentRootPath = AppContext.BaseDirectory,
        });
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        builder.Logging.ClearProviders();
        var app = builder.Build();
        app.UseDefaultFiles();
        app.UseStaticFiles();
        app.MapGet("/api/greeting", () => new { text = $"Hello from .NET {Environment.Version}" });
        Task.Run(() => app.StartAsync()).GetAwaiter().GetResult();
        return app;
    }

    private static void OnMessage(VelliumWindow window, string text)
    {
        using var message = JsonDocument.Parse(text);
        switch (message.RootElement.GetProperty("type").GetString())
        {
            case "ready":
                SendState(window);
                break;
            case "echo":
                Send(window, new { type = "echo", text = message.RootElement.GetProperty("text").GetString() });
                break;
            case "drag":
                window.BeginDrag();
                break;
            case "resize":
                window.BeginResize(Enum.Parse<WindowEdge>(message.RootElement.GetProperty("edge").GetString()!));
                break;
            case "minimize":
                window.Minimize();
                break;
            case "toggle-maximize":
                if (window.State == WindowState.Maximized)
                    window.Restore();
                else
                    window.Maximize();
                break;
            case "close":
                window.Close();
                break;
        }
    }

    private static void SendState(VelliumWindow window) =>
        Send(window, new { type = "state", maximized = window.State == WindowState.Maximized });

    private static void Send(VelliumWindow window, object message) =>
        window.SendMessage(JsonSerializer.Serialize(message));
}
