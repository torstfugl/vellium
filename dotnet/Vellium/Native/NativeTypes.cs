// SPDX-License-Identifier: MIT
using System.Runtime.InteropServices;

namespace Vellium.Native;

// These mirror crates/vellium-ffi/src/types.rs field by field.

internal enum NativeStatus
{
    Ok = 0,
    InvalidArgument = 1,
    NotOpen = 2,
    Failed = 3,
    Panic = 4,
}

internal enum NativeEvent : uint
{
    Created = 0,
    Shown = 1,
    Changed = 2,
    Message = 3,
    Closing = 4,
    ShutdownRequested = 5,
    Closed = 6,
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct NativeText
{
    public byte* Data;
    public nuint Length;

    public override readonly string ToString() =>
        Data is null ? "" : System.Text.Encoding.UTF8.GetString(Data, checked((int)Length));
}

[StructLayout(LayoutKind.Sequential)]
internal struct NativeArea
{
    public float X;
    public float Y;
    public float Width;
    public float Height;
}

[StructLayout(LayoutKind.Sequential)]
internal struct NativeOptions
{
    public NativeText Url;
    public NativeText Html;
    public NativeText Cookies;
    public NativeText AppName;
    public NativeText Title;
    public NativeText Icon;
    public NativeText DataDirectory;
    public NativeText AssetRoot;
    public NativeText TestControl;
    public uint Width;
    public uint Height;
    public uint MinWidth;
    public uint MinHeight;
    public uint Mode;
    public int DevToolsPort;
    public byte Center;
    public byte Chromeless;
    public byte Resizable;
    public byte Activate;
    public int Background;
}

[StructLayout(LayoutKind.Sequential)]
internal struct NativeWindowInfo
{
    public nint Handle;
    public double Width;
    public double Height;
    public double Scale;
    public int X;
    public int Y;
    public uint Mode;
    public byte Focused;
}

[StructLayout(LayoutKind.Sequential)]
internal struct NativeFileDialog
{
    public NativeText Title;
    public NativeText Directory;
    public NativeText FileName;
    public NativeText Filters;
    public uint Kind;
    public byte Multiple;
}

[StructLayout(LayoutKind.Sequential)]
internal struct NativeMessageBox
{
    public NativeText Title;
    public NativeText Text;
    public uint Icon;
    public uint Buttons;
}
