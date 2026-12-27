// SPDX-License-Identifier: MIT
using System.Runtime.CompilerServices;
using Vellium.Native;

namespace Vellium.Tests;

public class AbiTests
{
    // crates/vellium-ffi/src/types.rs asserts the same sizes.
    [Fact]
    public void StructsHaveTheSizesTheNativeSideExpects()
    {
        Assert.Equal(16, Unsafe.SizeOf<NativeText>());
        Assert.Equal(16, Unsafe.SizeOf<NativeArea>());
        Assert.Equal(32, Unsafe.SizeOf<NativeHeader>());
        Assert.Equal(64, Unsafe.SizeOf<NativeRequest>());
        Assert.Equal(32, Unsafe.SizeOf<NativeBackend>());
        Assert.Equal(176, Unsafe.SizeOf<NativeOptions>());
        Assert.Equal(48, Unsafe.SizeOf<NativeWindowInfo>());
        Assert.Equal(72, Unsafe.SizeOf<NativeFileDialog>());
        Assert.Equal(40, Unsafe.SizeOf<NativeMessageBox>());
    }

    [Fact]
    public void CallsNeedAnOpenWindow()
    {
        using var window = new VelliumWindow();
        Assert.Throws<InvalidOperationException>(window.Close);
        Assert.Throws<InvalidOperationException>(() => window.SendMessage(""));
        Assert.Throws<InvalidOperationException>(() => window.SetDragRegions([new(0, 0, 10, 10)]));
        Assert.Throws<InvalidOperationException>(() => window.Invoke(() => { }));
        Assert.False(window.IsOpen);
        Assert.False(window.IsClosed);
        Assert.Equal(0, window.WindowHandle);
    }

    [Fact]
    public void BadArgumentsCarryTheNativeMessage()
    {
        using var window = new VelliumWindow();
        var icon = Assert.Throws<ArgumentException>(() => window.SetIcon("missing-ikon-æ.png"));
        Assert.Contains("missing-ikon-æ.png", icon.Message);
        Assert.Throws<ArgumentException>(() => window.SetSize(default));
        Assert.Throws<ArgumentException>(() => window.BeginResize((WindowEdge)8));
    }

    [Fact]
    public async Task DialogsThatCannotOpenFailAtOnce()
    {
        using var window = new VelliumWindow();
        await Assert.ThrowsAsync<InvalidOperationException>(() => window.ShowOpenFileAsync());
        await Assert.ThrowsAsync<InvalidOperationException>(() => window.ShowMessageAsync("Title", "Text"));
    }

    [Fact]
    public void ADisposedWindowRefusesCalls()
    {
        var window = new VelliumWindow();
        window.Dispose();
        Assert.Throws<ObjectDisposedException>(window.Close);
    }
}
