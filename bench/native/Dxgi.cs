// SPDX-License-Identifier: MIT
using System.Runtime.InteropServices;

namespace BenchWin;

internal readonly record struct DupFrame(long PresentQpc, long DirtyAreaInRegion);

/// <summary>
/// DXGI desktop duplication. A frame carries the time the compositor presented it and the rectangles that changed,
/// so response time is read from the display path and does not depend on how fast we poll.
/// </summary>
internal sealed unsafe class DesktopDup : IDisposable
{
    [StructLayout(LayoutKind.Sequential)]
    struct FrameInfo
    {
        public long LastPresentTime, LastMouseUpdateTime;
        public uint AccumulatedFrames, RectsCoalesced, ProtectedContentMaskedOut;
        public int PointerX, PointerY, PointerVisible;
        public uint TotalMetadataBufferSize, PointerShapeBufferSize;
    }

    [DllImport("d3d11.dll")] static extern int D3D11CreateDevice(IntPtr adapter, int driverType, IntPtr software, uint flags, IntPtr levels, uint nLevels, uint sdk, out IntPtr device, out int level, out IntPtr context);

    static readonly Guid IidDxgiDevice = new("54ec77fa-1377-44e6-8c32-88fd5f44c84c");
    static readonly Guid IidOutput1 = new("00cddea8-939b-4b83-a340-a685226666cc");
    const int DxgiTimeout = unchecked((int)0x887A0027);

    IntPtr device, context, dup;
    readonly Native.Rect output;

    static IntPtr Slot(IntPtr obj, int index) => (*(IntPtr**)obj)[index];
    static void Release(IntPtr obj) { if (obj != IntPtr.Zero) ((delegate* unmanaged[Stdcall]<IntPtr, uint>)Slot(obj, 2))(obj); }
    static void Check(int hr, string what) { if (hr < 0) throw new InvalidOperationException($"{what} failed (0x{hr:X8})"); }

    DesktopDup(int cx, int cy)
    {
        Check(D3D11CreateDevice(IntPtr.Zero, 1, IntPtr.Zero, 0, IntPtr.Zero, 0, 7, out device, out _, out context), "D3D11CreateDevice");
        var iid = IidDxgiDevice;
        IntPtr dxgiDevice;
        Check(((delegate* unmanaged[Stdcall]<IntPtr, Guid*, IntPtr*, int>)Slot(device, 0))(device, &iid, &dxgiDevice), "QueryInterface(IDXGIDevice)");
        IntPtr adapter;
        Check(((delegate* unmanaged[Stdcall]<IntPtr, IntPtr*, int>)Slot(dxgiDevice, 7))(dxgiDevice, &adapter), "GetAdapter");
        for (uint i = 0; ; i++)
        {
            IntPtr o;
            var hr = ((delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)Slot(adapter, 7))(adapter, i, &o);
            if (hr < 0) throw new InvalidOperationException("no display output contains the target window");
            var desc = stackalloc byte[32 * 2 + 16 + 16];
            Check(((delegate* unmanaged[Stdcall]<IntPtr, byte*, int>)Slot(o, 7))(o, desc), "IDXGIOutput.GetDesc");
            var r = *(Native.Rect*)(desc + 64);
            if (cx >= r.Left && cx < r.Right && cy >= r.Top && cy < r.Bottom)
            {
                output = r;
                var iid1 = IidOutput1;
                IntPtr o1, d;
                Check(((delegate* unmanaged[Stdcall]<IntPtr, Guid*, IntPtr*, int>)Slot(o, 0))(o, &iid1, &o1), "QueryInterface(IDXGIOutput1)");
                Check(((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr*, int>)Slot(o1, 22))(o1, device, &d), "DuplicateOutput");
                dup = d;
                Release(o1); Release(o); Release(adapter); Release(dxgiDevice);
                return;
            }
            Release(o);
        }
    }

    public static DesktopDup Open(int screenX, int screenY) => new(screenX, screenY);

    /// <summary>Next presented frame, or null on timeout. Dirty area is the part inside the screen region given.</summary>
    public DupFrame? Next(int timeoutMs, int rx, int ry, int rw, int rh)
    {
        FrameInfo info;
        IntPtr resource;
        var hr = ((delegate* unmanaged[Stdcall]<IntPtr, uint, FrameInfo*, IntPtr*, int>)Slot(dup, 8))(dup, (uint)timeoutMs, &info, &resource);
        if (hr == DxgiTimeout) return null;
        Check(hr, "AcquireNextFrame");
        try
        {
            long area = 0;
            if (info.TotalMetadataBufferSize > 0)
            {
                var buf = Marshal.AllocHGlobal((int)info.TotalMetadataBufferSize);
                try
                {
                    uint needed;
                    Check(((delegate* unmanaged[Stdcall]<IntPtr, uint, Native.Rect*, uint*, int>)Slot(dup, 9))(dup, info.TotalMetadataBufferSize, (Native.Rect*)buf, &needed), "GetFrameDirtyRects");
                    var rects = (Native.Rect*)buf;
                    for (var i = 0; i < needed / sizeof(Native.Rect); i++)
                    {
                        var r = rects[i];
                        var w = Math.Min(r.Right + output.Left, rx + rw) - Math.Max(r.Left + output.Left, rx);
                        var h = Math.Min(r.Bottom + output.Top, ry + rh) - Math.Max(r.Top + output.Top, ry);
                        if (w > 0 && h > 0) area += (long)w * h;
                    }
                }
                finally { Marshal.FreeHGlobal(buf); }
            }
            return new DupFrame(info.LastPresentTime, area);
        }
        finally
        {
            Release(resource);
            ((delegate* unmanaged[Stdcall]<IntPtr, int>)Slot(dup, 14))(dup);
        }
    }

    public void Dispose() { Release(dup); Release(context); Release(device); }
}
