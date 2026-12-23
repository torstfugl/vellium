// SPDX-License-Identifier: MIT
using System.Runtime.InteropServices;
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

    internal static readonly Color Background = Color.FromArgb(10, 120, 200);

    /// <summary>Looks at the window from outside until its background shows, then waits for the page.</summary>
    internal static void ShowsBackground(VelliumWindow window)
    {
        var early = false;
        window.Created += (_, _) =>
        {
            var handle = window.WindowHandle;
            new Thread(() =>
            {
                while (!window.IsClosed && !Volatile.Read(ref early))
                {
                    if (IsWindowVisible(handle))
                    {
                        // The window has one device context, and painting fails while another thread uses it.
                        Thread.Sleep(30);
                        var device = GetDC(handle);
                        // 0x00BBGGRR
                        Volatile.Write(ref early, GetPixel(device, 100, 100) == 0xC8780A);
                        ReleaseDC(handle, device);
                    }
                    Thread.Sleep(1);
                }
            }) { IsBackground = true }.Start();
        };
        window.Shown += (_, _) =>
        {
            Console.WriteLine($"background first={Volatile.Read(ref early)}");
            window.Close();
        };
    }

    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(nint window);

    [DllImport("user32.dll")]
    private static extern nint GetDC(nint window);

    [DllImport("user32.dll")]
    private static extern int ReleaseDC(nint window, nint device);

    [DllImport("gdi32.dll")]
    private static extern uint GetPixel(nint device, int x, int y);
}
