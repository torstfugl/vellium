// SPDX-License-Identifier: MIT
using System.Runtime.InteropServices;

namespace Vellium.Native;

internal sealed class WindowSafeHandle : SafeHandle
{
    private WindowSafeHandle(nint handle) : base(0, ownsHandle: true) => SetHandle(handle);

    public override bool IsInvalid => handle == 0;

    internal static unsafe WindowSafeHandle Create()
    {
        nint window;
        NativeMethods.Check(NativeMethods.vellium_window_new(&window));
        return new WindowSafeHandle(window);
    }

    protected override bool ReleaseHandle() =>
        NativeMethods.vellium_window_free(handle) == NativeStatus.Ok;
}
