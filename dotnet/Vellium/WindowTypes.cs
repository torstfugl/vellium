// SPDX-License-Identifier: MIT
namespace Vellium;

/// <summary>How the window occupies the screen.</summary>
public enum WindowState
{
    /// <summary>A movable window.</summary>
    Normal = 0,

    /// <summary>Out of sight on the taskbar or Dock.</summary>
    Minimized = 1,

    /// <summary>As large as the work area.</summary>
    Maximized = 2,

    /// <summary>Covers the whole screen.</summary>
    FullScreen = 3,
}

/// <summary>A window edge or corner, clockwise from the top.</summary>
public enum WindowEdge
{
    /// <summary>The top edge.</summary>
    Top = 0,

    /// <summary>The top right corner.</summary>
    TopRight = 1,

    /// <summary>The right edge.</summary>
    Right = 2,

    /// <summary>The bottom right corner.</summary>
    BottomRight = 3,

    /// <summary>The bottom edge.</summary>
    Bottom = 4,

    /// <summary>The bottom left corner.</summary>
    BottomLeft = 5,

    /// <summary>The left edge.</summary>
    Left = 6,

    /// <summary>The top left corner.</summary>
    TopLeft = 7,
}

/// <summary>A message from the page's <c>window.external.sendMessage</c>.</summary>
public sealed class MessageReceivedEventArgs(string message) : EventArgs
{
    /// <summary>The string the page sent.</summary>
    public string Message { get; } = message;
}
