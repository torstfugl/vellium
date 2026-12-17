// SPDX-License-Identifier: MIT
using System.Runtime.InteropServices.WindowsRuntime;
using Windows.Graphics.Imaging;
using Windows.Media.Ocr;

namespace BenchWin;

/// <summary>Reads text back out of captured pixels, the same way for every host.</summary>
internal static class Ocr
{
    public static string Read(Capturer c)
    {
        var engine = OcrEngine.TryCreateFromUserProfileLanguages() ?? throw new InvalidOperationException("no OCR language installed");
        var bmp = SoftwareBitmap.CreateCopyFromBuffer(c.Buf.AsBuffer(), BitmapPixelFormat.Bgra8, c.W, c.H, BitmapAlphaMode.Ignore);
        return engine.RecognizeAsync(bmp).AsTask().GetAwaiter().GetResult().Text;
    }
}
