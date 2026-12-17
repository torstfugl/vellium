// SPDX-License-Identifier: MIT
using System.Drawing;

namespace Vellium.TestHost;

internal static class Scenarios
{
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(20);

    /// <summary>Drives the window from another thread, then closes it twice, the first time in vain.</summary>
    public static void Lifecycle(VelliumWindow window)
    {
        var refused = false;
        window.Closing += (_, e) =>
        {
            e.Cancel = !refused;
            refused = true;
            Console.WriteLine($"closing cancel={e.Cancel}");
        };
        window.MessageReceived += (_, e) =>
        {
            if (e.Message.StartsWith('{'))
                _ = Task.Run(() => DriveAsync(window));
        };
    }

    private static async Task DriveAsync(VelliumWindow window)
    {
        try
        {
            window.SendMessage("ping æ 🎉");
            var onWindow = 0;
            window.Invoke(() => onWindow = Environment.CurrentManagedThreadId);
            Console.WriteLine($"invoke other thread={onWindow != Environment.CurrentManagedThreadId}");
            var error = await window.InvokeAsync<int>(() => throw new FormatException("from the window"))
                .ContinueWith(task => task.Exception!.InnerException!.Message);
            Console.WriteLine($"invoke error={error}");

            window.Maximize();
            await UntilAsync(() => window.State == WindowState.Maximized);
            window.Restore();
            await UntilAsync(() => window.State == WindowState.Normal);
            window.SetSize(new SizeF(700, 500));
            await UntilAsync(() => Math.Abs(window.Size.Width - 700) < 1 && Math.Abs(window.Size.Height - 500) < 1);
            Console.WriteLine("resized");

            window.Close();
            await UntilAsync(() => window.IsOpen);
            // Gives the refused close time to go through before the one that counts.
            await window.InvokeAsync(() => Console.WriteLine($"still open={window.IsOpen}"));
            window.Close();
        }
        catch (Exception exception)
        {
            Console.WriteLine($"failed {exception}");
            Environment.Exit(1);
        }
    }

    /// <summary>An exception in a handler closes the window and comes out of Run.</summary>
    public static void HandlerThrows(VelliumWindow window)
    {
        window.Closing += (_, e) => e.Cancel = true;
        window.Shown += (_, _) => throw new InvalidOperationException("a handler failed");
    }

    private static async Task UntilAsync(Func<bool> condition)
    {
        var deadline = DateTime.UtcNow + Patience;
        while (!condition())
        {
            if (DateTime.UtcNow > deadline)
                throw new TimeoutException("The window did not get there.");
            await Task.Delay(10);
        }
    }
}
