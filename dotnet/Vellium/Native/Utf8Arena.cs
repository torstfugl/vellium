// SPDX-License-Identifier: MIT
using System.Runtime.InteropServices;
using System.Text;

namespace Vellium.Native;

/// <summary>UTF-8 copies of strings that live until the native call has returned.</summary>
internal sealed unsafe class Utf8Arena : IDisposable
{
    private readonly List<nint> _blocks = [];

    /// <summary>Null stays "not set", and an empty string stays empty.</summary>
    public NativeText Add(string? text)
    {
        if (text is null)
            return default;
        var length = Encoding.UTF8.GetByteCount(text);
        var block = (byte*)NativeMemory.Alloc((nuint)length + 1);
        _blocks.Add((nint)block);
        Encoding.UTF8.GetBytes(text, new Span<byte>(block, length));
        return new NativeText { Data = block, Length = (nuint)length };
    }

    public void Dispose()
    {
        foreach (var block in _blocks)
            NativeMemory.Free((void*)block);
        _blocks.Clear();
    }
}
