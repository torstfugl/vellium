// SPDX-License-Identifier: MIT
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

[assembly: DisableRuntimeMarshalling]

namespace Vellium.Native;

internal static unsafe partial class NativeMethods
{
    internal const uint AbiVersion = 4;

    private const string Library = "vellium_ffi";

    static NativeMethods()
    {
        var version = vellium_abi_version();
        if (version != AbiVersion)
            throw new DllNotFoundException(
                $"The native Vellium library has ABI {version}, and this assembly needs {AbiVersion}. Use both from one release.");
    }

    /// <summary>Turns a failed call into an exception with the library's message.</summary>
    internal static void Check(NativeStatus status)
    {
        if (status == NativeStatus.Ok)
            return;
        var message = LastError();
        throw status switch
        {
            NativeStatus.InvalidArgument => new ArgumentException(message),
            NativeStatus.NotOpen => new InvalidOperationException(message),
            _ => new VelliumException(message),
        };
    }

    private static string LastError()
    {
        var buffer = new byte[(int)vellium_last_error(null, 0)];
        fixed (byte* data = buffer)
            _ = vellium_last_error(data, (nuint)buffer.Length);
        return Encoding.UTF8.GetString(buffer);
    }

    [LibraryImport(Library)]
    private static partial uint vellium_abi_version();

    [LibraryImport(Library)]
    private static partial nuint vellium_last_error(byte* buffer, nuint capacity);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_prepare();

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_new(nint* window);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_free(nint window);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_run(
        WindowSafeHandle window,
        NativeOptions* options,
        NativeBackend* backend,
        delegate* unmanaged[Cdecl]<nint, NativeEvent, NativeWindowInfo*, NativeText, int> callback,
        nint context);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_exchange_respond(
        ExchangeSafeHandle exchange, uint status, NativeHeader* headers, nuint count);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_exchange_write(ExchangeSafeHandle exchange, NativeText bytes, byte* room);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_exchange_finish(ExchangeSafeHandle exchange, byte whole);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_exchange_free(nint exchange);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_info(WindowSafeHandle window, NativeWindowInfo* info);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_close(WindowSafeHandle window);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_focus(WindowSafeHandle window);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_set_title(WindowSafeHandle window, NativeText title);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_set_icon(WindowSafeHandle window, NativeText path);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_set_size(WindowSafeHandle window, double width, double height);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_set_min_size(WindowSafeHandle window, double width, double height);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_center(WindowSafeHandle window);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_set_resizable(WindowSafeHandle window, byte resizable);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_set_mode(WindowSafeHandle window, uint mode);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_begin_drag(WindowSafeHandle window);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_begin_resize(WindowSafeHandle window, uint edge);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_set_drag_regions(
        WindowSafeHandle window, NativeArea* drag, nuint dragCount, NativeArea* exclude, nuint excludeCount);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_send_message(WindowSafeHandle window, NativeText message);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_post(
        WindowSafeHandle window, delegate* unmanaged[Cdecl]<nint, int, void> callback, nint context);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_file_dialog(
        WindowSafeHandle window,
        NativeFileDialog* request,
        delegate* unmanaged[Cdecl]<nint, NativeText*, nuint, void> callback,
        nint context);

    [LibraryImport(Library)]
    internal static partial NativeStatus vellium_window_message_box(
        WindowSafeHandle window,
        NativeMessageBox* request,
        delegate* unmanaged[Cdecl]<nint, int, void> callback,
        nint context);
}
