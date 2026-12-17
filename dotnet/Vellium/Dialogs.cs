// SPDX-License-Identifier: MIT
namespace Vellium;

/// <summary>A named group of file types.</summary>
/// <param name="Name">What the dialog shows.</param>
/// <param name="Extensions">Extensions without a dot, such as <c>png</c>.</param>
public sealed record FileFilter(string Name, params IReadOnlyList<string> Extensions);

/// <summary>What a dialog for opening files shows.</summary>
public sealed record OpenFileOptions
{
    /// <summary>The dialog's title, or null for the system's.</summary>
    public string? Title { get; init; }

    /// <summary>The folder it starts in.</summary>
    public string? Directory { get; init; }

    /// <summary>Whether the user can pick more than one file.</summary>
    public bool Multiple { get; init; }

    /// <summary>The file types to choose from. Empty for all files.</summary>
    public IReadOnlyList<FileFilter> Filters { get; init; } = [];
}

/// <summary>What a dialog for saving a file shows.</summary>
public sealed record SaveFileOptions
{
    /// <summary>The dialog's title, or null for the system's.</summary>
    public string? Title { get; init; }

    /// <summary>The folder it starts in.</summary>
    public string? Directory { get; init; }

    /// <summary>The suggested name.</summary>
    public string? FileName { get; init; }

    /// <summary>The file types to choose from. Empty for all files.</summary>
    public IReadOnlyList<FileFilter> Filters { get; init; } = [];
}

/// <summary>The icon beside a message.</summary>
public enum MessageIcon
{
    /// <summary>Information.</summary>
    Info = 0,

    /// <summary>A warning.</summary>
    Warning = 1,

    /// <summary>An error.</summary>
    Error = 2,
}

/// <summary>The buttons under a message.</summary>
public enum MessageButtons
{
    /// <summary>OK.</summary>
    Ok = 0,

    /// <summary>OK and Cancel.</summary>
    OkCancel = 1,

    /// <summary>Yes and No.</summary>
    YesNo = 2,

    /// <summary>Yes, No and Cancel.</summary>
    YesNoCancel = 3,
}

/// <summary>The button the user chose.</summary>
public enum MessageResult
{
    /// <summary>OK.</summary>
    Ok = 0,

    /// <summary>Cancel, or the message was dismissed.</summary>
    Cancel = 1,

    /// <summary>Yes.</summary>
    Yes = 2,

    /// <summary>No.</summary>
    No = 3,
}
