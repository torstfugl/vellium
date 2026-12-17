// SPDX-License-Identifier: MIT
namespace Vellium.Tests;

public class FileFilterTests
{
    [Fact]
    public void FiltersBecomeOneLineEach()
    {
        Assert.Null(VelliumWindow.FormatFilters([]));
        Assert.Equal(
            "Images|png|jpg\nText|txt",
            VelliumWindow.FormatFilters([new FileFilter("Images", "png", "jpg"), new FileFilter("Text", "txt")]));
    }

    [Theory]
    [InlineData("A|B", "png")]
    [InlineData("Images", "*.png")]
    [InlineData("Images", ".png")]
    [InlineData("Images", "")]
    public void FiltersThatWouldBreakTheFormatAreRefused(string name, string extension) =>
        Assert.Throws<ArgumentException>(() => VelliumWindow.FormatFilters([new FileFilter(name, extension)]));
}
