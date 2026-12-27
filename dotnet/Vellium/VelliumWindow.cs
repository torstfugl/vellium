// SPDX-License-Identifier: MIT
using System.ComponentModel;
using System.Drawing;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.ExceptionServices;
using System.Runtime.InteropServices;
using Vellium.Native;

namespace Vellium;

/// <summary>
/// A native window that runs a web page without a WebView. <see cref="Run"/> opens it and blocks its thread until it
/// closes, once per process. Events arrive on that thread. Every other member works from any thread while the window
/// is open, and takes effect after it returns.
/// </summary>
public sealed unsafe partial class VelliumWindow : IDisposable
{
    private readonly WindowSafeHandle _handle;
    private readonly WindowOptions _options;
    private Uri? _page;
    private string? _html;
    private string? _cookies;
    private int _started;
    private volatile bool _closed;
    private volatile Snapshot? _state;
    private int _threadId;
    private string _title;
    private ExceptionDispatchInfo? _failure;

    /// <summary>Prepares a window. <see cref="Run"/> opens it.</summary>
    public VelliumWindow(WindowOptions? options = null)
    {
        _options = options ?? new WindowOptions();
        _title = _options.Title;
        _handle = WindowSafeHandle.Create();
    }

    private sealed record Snapshot(
        nint Handle, WindowState State, bool Focused, SizeF Size, Point Location, double Scale);

    /// <summary>The native window exists and is still hidden.</summary>
    public event EventHandler? Created;

    /// <summary>The page's first frame is on screen.</summary>
    public event EventHandler? Shown;

    /// <summary>Something wants to close the window. Set <see cref="CancelEventArgs.Cancel"/> to keep it open.</summary>
    public event EventHandler<CancelEventArgs>? Closing;

    /// <summary>The window is gone. <see cref="Run"/> returns once its threads have stopped.</summary>
    public event EventHandler? Closed;

    /// <summary>
    /// The macOS app menu asked the app to quit. Set <see cref="CancelEventArgs.Cancel"/> to refuse. Otherwise
    /// <see cref="Closing"/> follows.
    /// </summary>
    public event EventHandler<CancelEventArgs>? ShutdownRequested;

    /// <summary><see cref="State"/> changed.</summary>
    public event EventHandler? StateChanged;

    /// <summary><see cref="Size"/> or <see cref="Scale"/> changed.</summary>
    public event EventHandler? SizeChanged;

    /// <summary><see cref="Location"/> changed.</summary>
    public event EventHandler? LocationChanged;

    /// <summary><see cref="IsFocused"/> changed.</summary>
    public event EventHandler? FocusChanged;

    /// <summary>The page called <c>window.external.sendMessage</c>.</summary>
    public event EventHandler<MessageReceivedEventArgs>? MessageReceived;

    /// <summary>Whether the window exists: from <see cref="Created"/> until <see cref="Closed"/>.</summary>
    public bool IsOpen => _state is not null;

    /// <summary>Whether the window was open and has closed.</summary>
    public bool IsClosed => _closed;

    /// <summary>
    /// The HWND, NSView, X11 window or wl_surface. Zero while the window is not open.
    /// </summary>
    public nint WindowHandle => _state?.Handle ?? 0;

    /// <summary>The size of the page area in logical pixels.</summary>
    public SizeF Size => _state?.Size ?? _options.Size;

    /// <summary>The top left corner in physical pixels. Wayland does not tell.</summary>
    public Point Location => _state?.Location ?? default;

    /// <summary>Physical pixels per logical pixel.</summary>
    public double Scale => _state?.Scale ?? 1;

    /// <summary>Whether the window has the keyboard.</summary>
    public bool IsFocused => _state?.Focused ?? false;

    /// <summary>How the window occupies the screen.</summary>
    public WindowState State => _state?.State ?? _options.State;

    /// <summary>The title this app set last. The page's own title is not reflected.</summary>
    public string Title
    {
        get => _title;
        set
        {
            ArgumentNullException.ThrowIfNull(value);
            using var text = new Utf8Arena();
            NativeMethods.Check(NativeMethods.vellium_window_set_title(_handle, text.Add(value)));
            _title = value;
        }
    }

    /// <summary>
    /// Loads the graphics drivers in the background. Call it first thing in an app that starts a server or a database
    /// before its window, and the window opens sooner.
    /// </summary>
    public static void Prepare() => NativeMethods.Check(NativeMethods.vellium_prepare());

    /// <summary>
    /// Chooses the page. Its scripts, data and storage belong to the URL's origin, so serve it from the app's own
    /// loopback server, or without one through <see cref="HandleRequests"/>.
    /// </summary>
    public void Load(Uri page)
    {
        ArgumentNullException.ThrowIfNull(page);
        if (!page.IsAbsoluteUri || (page.Scheme != Uri.UriSchemeHttp && page.Scheme != Uri.UriSchemeHttps))
            throw new ArgumentException("The page needs an absolute http or https URL.", nameof(page));
        if (_started != 0)
            throw new InvalidOperationException("An open window cannot load another page.");
        _page = page;
        _html = null;
        _cookies = null;
    }

    /// <summary>
    /// Chooses the page and supplies its HTML, so the window does not wait for the server's first answer, which is
    /// usually its slowest. The HTML must be what the server would send.
    /// </summary>
    /// <param name="page">The page's URL, as for <see cref="Load(Uri)"/>.</param>
    /// <param name="html">The page itself.</param>
    /// <param name="setCookies">The <c>Set-Cookie</c> header values the server would send with it.</param>
    public void Load(Uri page, string html, params IReadOnlyList<string> setCookies)
    {
        ArgumentNullException.ThrowIfNull(html);
        if (setCookies.Any(value => value.AsSpan().ContainsAny('\r', '\n')))
            throw new ArgumentException("A cookie cannot contain a line break.", nameof(setCookies));
        Load(page);
        _html = html;
        _cookies = string.Join('\n', setCookies);
    }

    /// <summary>
    /// Opens the window and blocks until it has closed. Call it on the process's main thread, marked
    /// <see cref="STAThreadAttribute"/> for Windows. An exception from an event handler closes the window and comes
    /// out here.
    /// </summary>
    public void Run()
    {
        var page = _page ?? throw new InvalidOperationException("Call Load before Run.");
        if (OperatingSystem.IsWindows() && Thread.CurrentThread.GetApartmentState() != ApartmentState.STA)
            throw new InvalidOperationException("Run needs a single-threaded apartment. Mark Main with [STAThread].");
        if (Interlocked.Exchange(ref _started, 1) != 0)
            throw new InvalidOperationException("A window runs once.");

        _threadId = Environment.CurrentManagedThreadId;
        using var text = new Utf8Arena();
        var options = new NativeOptions
        {
            Url = text.Add(page.AbsoluteUri),
            Html = text.Add(_html),
            Cookies = text.Add(_cookies),
            AppName = text.Add(_options.AppName ?? Assembly.GetEntryAssembly()?.GetName().Name),
            Title = text.Add(_options.Title),
            Icon = text.Add(_options.IconPath),
            DataDirectory = text.Add(_options.DataDirectory),
            AssetRoot = text.Add(_options.AssetRoot),
            TestControl = text.Add(_options.TestControlPath),
            Width = (uint)_options.Size.Width,
            Height = (uint)_options.Size.Height,
            MinWidth = (uint)_options.MinSize.Width,
            MinHeight = (uint)_options.MinSize.Height,
            Mode = (uint)_options.State,
            DevToolsPort = _options.DevToolsPort ?? -1,
            Center = ToByte(_options.Center),
            Chromeless = ToByte(_options.Chromeless),
            Resizable = ToByte(_options.Resizable),
            Activate = ToByte(_options.Activate),
            Background = _options.Background is { } color ? color.ToArgb() & 0xFFFFFF : -1,
        };
        var self = GCHandle.Alloc(this);
        NativeStatus status;
        try
        {
            var context = GCHandle.ToIntPtr(self);
            var backend = new NativeBackend
            {
                Context = context, Request = &OnRequest, Writable = &OnWritable, Closed = &OnRequestClosed,
            };
            status = NativeMethods.vellium_window_run(
                _handle, &options, _requests is null ? null : &backend, &OnEvent, context);
        }
        finally
        {
            self.Free();
            _state = null;
            _closed = true;
        }
        _failure?.Throw();
        NativeMethods.Check(status);
    }

    /// <inheritdoc />
    public void Dispose() => _handle.Dispose();

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static int OnEvent(nint context, NativeEvent kind, NativeWindowInfo* info, NativeText text)
    {
        var window = (VelliumWindow)GCHandle.FromIntPtr(context).Target!;
        try
        {
            return window.Dispatch(kind, *info, text) ? 1 : 0;
        }
        catch (Exception exception)
        {
            // An exception must not cross into native code. Run throws it.
            window.Fail(exception);
            return 1;
        }
    }

    private void Fail(Exception exception)
    {
        _failure ??= ExceptionDispatchInfo.Capture(exception);
        _ = NativeMethods.vellium_window_close(_handle);
    }

    /// <summary>Returns false to refuse a close or a shutdown.</summary>
    private bool Dispatch(NativeEvent kind, in NativeWindowInfo info, NativeText text)
    {
        // Once a handler has failed the window only closes.
        var failed = _failure is not null;
        switch (kind)
        {
            case NativeEvent.Created:
                _state = Read(info);
                Created?.Invoke(this, EventArgs.Empty);
                break;
            case NativeEvent.Shown:
                Shown?.Invoke(this, EventArgs.Empty);
                break;
            case NativeEvent.Changed when !failed:
                Update(Read(info));
                break;
            case NativeEvent.Message when !failed:
                MessageReceived?.Invoke(this, new MessageReceivedEventArgs(text.ToString()));
                break;
            case NativeEvent.Closing:
                return failed || Allows(Closing);
            case NativeEvent.ShutdownRequested:
                return failed || Allows(ShutdownRequested);
            case NativeEvent.Closed:
                _state = null;
                _closed = true;
                Closed?.Invoke(this, EventArgs.Empty);
                break;
        }
        return true;
    }

    private bool Allows(EventHandler<CancelEventArgs>? handler)
    {
        var args = new CancelEventArgs();
        handler?.Invoke(this, args);
        return !args.Cancel;
    }

    private void Update(Snapshot next)
    {
        var last = _state;
        _state = next;
        if (last is null)
            return;
        if (last.State != next.State)
            StateChanged?.Invoke(this, EventArgs.Empty);
        if (last.Size != next.Size || last.Scale != next.Scale)
            SizeChanged?.Invoke(this, EventArgs.Empty);
        if (last.Location != next.Location)
            LocationChanged?.Invoke(this, EventArgs.Empty);
        if (last.Focused != next.Focused)
            FocusChanged?.Invoke(this, EventArgs.Empty);
    }

    private static Snapshot Read(in NativeWindowInfo info) => new(
        info.Handle,
        (WindowState)info.Mode,
        info.Focused != 0,
        new SizeF((float)info.Width, (float)info.Height),
        new Point(info.X, info.Y),
        info.Scale);

    private static byte ToByte(bool value) => value ? (byte)1 : (byte)0;
}
