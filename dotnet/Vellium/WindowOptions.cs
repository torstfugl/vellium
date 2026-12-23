// SPDX-License-Identifier: MIT
using System.Drawing;

namespace Vellium;

/// <summary>How a window opens. Sizes are logical pixels.</summary>
public sealed record WindowOptions
{
    /// <summary>The title until the page sets its own.</summary>
    public string Title { get; init; } = "Vellium";

    /// <summary>The size of the page area.</summary>
    public Size Size { get; init; } = new(1024, 768);

    /// <summary>The smallest size the user can make the window. Empty for no limit.</summary>
    public Size MinSize { get; init; }

    /// <summary>Opens in the middle of the screen. Otherwise the system picks a place.</summary>
    public bool Center { get; init; } = true;

    /// <summary>Leaves out the system's title bar and borders so the page can draw its own.</summary>
    public bool Chromeless { get; init; }

    /// <summary>Whether the user can resize the window.</summary>
    public bool Resizable { get; init; } = true;

    /// <summary>Takes the keyboard on opening. Wayland compositors decide this alone.</summary>
    public bool Activate { get; init; } = true;

    /// <summary>The state the window opens in.</summary>
    public WindowState State { get; init; }

    /// <summary>
    /// Opens the window as soon as it exists, filled with this color until the page has drawn. Without one the window
    /// waits for the page. Only Windows does so.
    /// </summary>
    public Color? Background { get; init; }

    /// <summary>A PNG or ICO file.</summary>
    public string? IconPath { get; init; }

    /// <summary>
    /// Names the page's storage and groups the window on the taskbar. Defaults to the entry assembly's name.
    /// </summary>
    public string? AppName { get; init; }

    /// <summary>Holds the page's localStorage, IndexedDB and compiled scripts. Defaults to a per-user folder.</summary>
    public string? DataDirectory { get; init; }

    /// <summary>
    /// The folder your server takes static files from. Vellium then reads scripts, styles, fonts and images there
    /// instead of requesting them, under the same URLs. The server still gets the page itself, every other HTML file
    /// and everything the folder lacks, so middleware does not see the files Vellium reads.
    /// </summary>
    public string? AssetRoot { get; init; }

    /// <summary>
    /// Lets Chrome DevTools attach on this loopback port. 0 picks a free one, printed to stderr. Null turns it off.
    /// </summary>
    public int? DevToolsPort { get; init; }

    /// <summary>
    /// For automated tests: serves Vellium's test-control protocol at this path. File dialogs then answer with
    /// queued paths, messages with Cancel, and the clipboard stays inside the app.
    /// </summary>
    public string? TestControlPath { get; init; }
}
