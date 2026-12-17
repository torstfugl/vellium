// SPDX-License-Identifier: MIT
using System.Drawing;
using System.Drawing.Imaging;

namespace BenchWin;

/// <summary>Reads composed screen pixels, so what it sees is what the display shows.</summary>
internal sealed class Capturer : IDisposable
{
    readonly IntPtr screen, mem, bmp, old;
    Native.BitmapInfoHeader bi;
    public readonly int W, H;
    public readonly byte[] Buf;

    public Capturer(int w, int h)
    {
        W = w; H = h; Buf = new byte[w * h * 4];
        screen = Native.GetDC(IntPtr.Zero);
        mem = Native.CreateCompatibleDC(screen);
        bmp = Native.CreateCompatibleBitmap(screen, w, h);
        old = Native.SelectObject(mem, bmp);
        bi = new Native.BitmapInfoHeader { Size = 40, Width = w, Height = -h, Planes = 1, BitCount = 32 };
    }

    public void Grab(int x, int y)
    {
        Native.BitBlt(mem, 0, 0, W, H, screen, x, y, Native.SrcCopy | Native.CaptureBlt);
        Native.GetDIBits(mem, bmp, 0, (uint)H, Buf, ref bi, 0);
    }

    public void SavePng(string path)
    {
        using var bitmap = new Bitmap(W, H, PixelFormat.Format32bppRgb);
        var data = bitmap.LockBits(new Rectangle(0, 0, W, H), ImageLockMode.WriteOnly, PixelFormat.Format32bppRgb);
        System.Runtime.InteropServices.Marshal.Copy(Buf, 0, data.Scan0, Buf.Length);
        bitmap.UnlockBits(data);
        Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(path))!);
        bitmap.Save(path, ImageFormat.Png);
    }

    public void Dispose()
    {
        Native.SelectObject(mem, old); Native.DeleteObject(bmp); Native.DeleteDC(mem); Native.ReleaseDC(IntPtr.Zero, screen);
    }
}

internal static class Pixels
{
    /// <summary>Share of sampled pixels that differ from the most common colour. A uniform page gives 0.</summary>
    public static double NonBlank(byte[] b)
    {
        var bins = new int[32768];
        var total = 0;
        for (var i = 0; i < b.Length; i += 4 * 7)
        {
            bins[((b[i + 2] >> 3) << 10) | ((b[i + 1] >> 3) << 5) | (b[i] >> 3)]++;
            total++;
        }
        return 1.0 - (double)bins.Max() / total;
    }

    /// <summary>Count of pixels whose colour moved by more than 12 on any channel.</summary>
    public static int Diff(byte[] a, byte[] b, int step = 1)
    {
        var n = 0;
        for (var i = 0; i < a.Length; i += 4 * step)
            if (Math.Abs(a[i] - b[i]) > 12 || Math.Abs(a[i + 1] - b[i + 1]) > 12 || Math.Abs(a[i + 2] - b[i + 2]) > 12) n++;
        return n;
    }
}
