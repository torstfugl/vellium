// SPDX-License-Identifier: MIT
using System.Drawing;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Vellium.Native;

namespace Vellium;

public sealed unsafe partial class VelliumWindow
{
    /// <summary>Raises <see cref="Closing"/>, then closes unless a handler cancels.</summary>
    public void Close() => NativeMethods.Check(NativeMethods.vellium_window_close(_handle));

    /// <summary>Asks the system to put the window in front and give it the keyboard.</summary>
    public void BringToFront() => NativeMethods.Check(NativeMethods.vellium_window_focus(_handle));

    /// <summary>Shows a PNG or ICO file as the window's icon. macOS has no window icons.</summary>
    public void SetIcon(string path)
    {
        ArgumentException.ThrowIfNullOrEmpty(path);
        using var text = new Utf8Arena();
        NativeMethods.Check(NativeMethods.vellium_window_set_icon(_handle, text.Add(path)));
    }

    /// <summary>Resizes the page area, in logical pixels.</summary>
    public void SetSize(SizeF size) =>
        NativeMethods.Check(NativeMethods.vellium_window_set_size(_handle, size.Width, size.Height));

    /// <summary>Limits how small the user can make the window. Empty removes the limit.</summary>
    public void SetMinSize(SizeF size) =>
        NativeMethods.Check(NativeMethods.vellium_window_set_min_size(_handle, size.Width, size.Height));

    /// <summary>Lets the user resize the window, or not.</summary>
    public void SetResizable(bool resizable) =>
        NativeMethods.Check(NativeMethods.vellium_window_set_resizable(_handle, ToByte(resizable)));

    /// <summary>Moves the window to the middle of its screen. Wayland places windows itself.</summary>
    public void Center() => NativeMethods.Check(NativeMethods.vellium_window_center(_handle));

    /// <summary>Maximizes the window.</summary>
    public void Maximize() => SetState(WindowState.Maximized);

    /// <summary>Minimizes the window.</summary>
    public void Minimize() => SetState(WindowState.Minimized);

    /// <summary>Covers the whole screen.</summary>
    public void EnterFullScreen() => SetState(WindowState.FullScreen);

    /// <summary>
    /// Goes one step back: a minimized window returns to what it was, and others leave full screen or maximized.
    /// </summary>
    public void Restore() => SetState(WindowState.Normal);

    private void SetState(WindowState state) =>
        NativeMethods.Check(NativeMethods.vellium_window_set_mode(_handle, (uint)state));

    /// <summary>Moves the window with the pointer until its button is released. Call it when the button goes down.</summary>
    public void BeginDrag() => NativeMethods.Check(NativeMethods.vellium_window_begin_drag(_handle));

    /// <summary>Resizes the window with the pointer, like <see cref="BeginDrag"/>.</summary>
    public void BeginResize(WindowEdge edge) =>
        NativeMethods.Check(NativeMethods.vellium_window_begin_resize(_handle, (uint)edge));

    /// <summary>
    /// Makes parts of the page a title bar, in CSS pixels. A press there moves the window, and a double click
    /// maximizes or restores it. The page does not see either. <paramref name="exclude"/> wins where they overlap.
    /// </summary>
    public void SetDragRegions(ReadOnlySpan<RectangleF> drag, ReadOnlySpan<RectangleF> exclude = default)
    {
        var dragAreas = ToAreas(drag);
        var excludeAreas = ToAreas(exclude);
        fixed (NativeArea* first = dragAreas, second = excludeAreas)
        {
            NativeMethods.Check(NativeMethods.vellium_window_set_drag_regions(
                _handle, first, (nuint)dragAreas.Length, second, (nuint)excludeAreas.Length));
        }
    }

    private static NativeArea[] ToAreas(ReadOnlySpan<RectangleF> rectangles)
    {
        var areas = new NativeArea[rectangles.Length];
        for (var i = 0; i < areas.Length; i++)
        {
            var rectangle = rectangles[i];
            areas[i] = new NativeArea
            {
                X = rectangle.X, Y = rectangle.Y, Width = rectangle.Width, Height = rectangle.Height,
            };
        }
        return areas;
    }

    /// <summary>
    /// Passes a string to the page's <c>window.external.receiveMessage</c> callbacks. A page that has not registered
    /// one yet misses it, so let the page speak first.
    /// </summary>
    public void SendMessage(string message)
    {
        ArgumentNullException.ThrowIfNull(message);
        using var text = new Utf8Arena();
        NativeMethods.Check(NativeMethods.vellium_window_send_message(_handle, text.Add(message)));
    }

    /// <summary>Runs an action on the window's thread and waits for it. On that thread it runs at once.</summary>
    public void Invoke(Action action)
    {
        ArgumentNullException.ThrowIfNull(action);
        if (_started != 0 && Environment.CurrentManagedThreadId == _threadId)
            action();
        else
            InvokeAsync(action).GetAwaiter().GetResult();
    }

    /// <summary>
    /// Queues an action for the window's thread. The task is cancelled if the window closes first.
    /// </summary>
    public Task InvokeAsync(Action action)
    {
        ArgumentNullException.ThrowIfNull(action);
        return InvokeAsync<object?>(() =>
        {
            action();
            return null;
        });
    }

    /// <inheritdoc cref="InvokeAsync(Action)"/>
    public Task<T> InvokeAsync<T>(Func<T> function)
    {
        ArgumentNullException.ThrowIfNull(function);
        // Continuations must not run on the window's thread and stall it.
        var completion = new TaskCompletionSource<T>(TaskCreationOptions.RunContinuationsAsynchronously);
        Action<bool> work = ran =>
        {
            if (!ran)
            {
                completion.TrySetCanceled();
                return;
            }
            try
            {
                completion.TrySetResult(function());
            }
            catch (Exception exception)
            {
                completion.TrySetException(exception);
            }
        };
        NativeMethods.Check(NativeMethods.vellium_window_post(_handle, &OnPost, Pass(work)));
        return completion.Task;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnPost(nint context, int ran) => Take<Action<bool>>(context)(ran != 0);

    /// <summary>Hands an object to native code, which calls back exactly once, even when the call fails.</summary>
    private static nint Pass(object value) => GCHandle.ToIntPtr(GCHandle.Alloc(value));

    private static T Take<T>(nint context)
    {
        var handle = GCHandle.FromIntPtr(context);
        var value = (T)handle.Target!;
        handle.Free();
        return value;
    }
}
