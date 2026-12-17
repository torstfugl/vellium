// SPDX-License-Identifier: MIT
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Vellium.Native;

namespace Vellium;

public sealed partial class VelliumWindow
{
    private const uint OpenDialog = 0;
    private const uint SaveDialog = 1;
    private const uint FolderDialog = 2;

    /// <summary>Lets the user pick files. The list is empty when they dismiss the dialog.</summary>
    public Task<IReadOnlyList<string>> ShowOpenFileAsync(OpenFileOptions? options = null)
    {
        options ??= new OpenFileOptions();
        return ShowAsync(OpenDialog, options.Title, options.Directory, null, options.Filters, options.Multiple);
    }

    /// <summary>Lets the user pick where to save. Null when they dismiss the dialog.</summary>
    public async Task<string?> ShowSaveFileAsync(SaveFileOptions? options = null)
    {
        options ??= new SaveFileOptions();
        var paths = await ShowAsync(
            SaveDialog, options.Title, options.Directory, options.FileName, options.Filters, false).ConfigureAwait(false);
        return paths.FirstOrDefault();
    }

    /// <summary>Lets the user pick a folder. Null when they dismiss the dialog.</summary>
    public async Task<string?> ShowOpenFolderAsync(string? title = null, string? directory = null)
    {
        var paths = await ShowAsync(FolderDialog, title, directory, null, [], false).ConfigureAwait(false);
        return paths.FirstOrDefault();
    }

    /// <summary>Shows a message and returns the button the user chose.</summary>
    public unsafe Task<MessageResult> ShowMessageAsync(
        string title, string text, MessageButtons buttons = MessageButtons.Ok, MessageIcon icon = MessageIcon.Info)
    {
        var completion = new TaskCompletionSource<MessageResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var strings = new Utf8Arena();
        var request = new NativeMessageBox
        {
            Title = strings.Add(title),
            Text = strings.Add(text),
            Icon = (uint)icon,
            Buttons = (uint)buttons,
        };
        NativeMethods.Check(NativeMethods.vellium_window_message_box(_handle, &request, &OnMessage, Pass(completion)));
        return completion.Task;
    }

    private unsafe Task<IReadOnlyList<string>> ShowAsync(
        uint kind, string? title, string? directory, string? fileName, IReadOnlyList<FileFilter> filters, bool multiple)
    {
        var completion =
            new TaskCompletionSource<IReadOnlyList<string>>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var strings = new Utf8Arena();
        var request = new NativeFileDialog
        {
            Title = strings.Add(title),
            Directory = strings.Add(directory),
            FileName = strings.Add(fileName),
            Filters = strings.Add(FormatFilters(filters)),
            Kind = kind,
            Multiple = ToByte(multiple),
        };
        NativeMethods.Check(NativeMethods.vellium_window_file_dialog(_handle, &request, &OnFiles, Pass(completion)));
        return completion.Task;
    }

    /// <summary>One <c>name|ext|ext</c> line for each filter.</summary>
    internal static string? FormatFilters(IReadOnlyList<FileFilter> filters)
    {
        if (filters.Count == 0)
            return null;
        foreach (var filter in filters)
        {
            if (filter.Name.AsSpan().IndexOfAny("|\r\n") >= 0)
                throw new ArgumentException($"A filter name cannot contain '|' or a line break: {filter.Name}");
            if (filter.Extensions.Count == 0 ||
                filter.Extensions.Any(e => e.Length == 0 || e.AsSpan().IndexOfAny("*./\\|\r\n") >= 0))
                throw new ArgumentException($"The filter {filter.Name} needs extensions such as \"png\".");
        }
        return string.Join('\n', filters.Select(filter => $"{filter.Name}|{string.Join('|', filter.Extensions)}"));
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnFiles(nint context, NativeText* paths, nuint count)
    {
        var result = new string[(int)count];
        for (var i = 0; i < result.Length; i++)
            result[i] = paths[i].ToString();
        Take<TaskCompletionSource<IReadOnlyList<string>>>(context).TrySetResult(result);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnMessage(nint context, int result) =>
        Take<TaskCompletionSource<MessageResult>>(context).TrySetResult((MessageResult)result);
}
