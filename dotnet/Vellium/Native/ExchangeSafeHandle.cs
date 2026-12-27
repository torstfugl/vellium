// SPDX-License-Identifier: MIT
using System.Runtime.InteropServices;
using System.Text;

namespace Vellium.Native;

/// <summary>How a <see cref="PageRequest"/> sends its answer.</summary>
internal interface IExchange : IDisposable
{
    /// <summary>These return false when nobody waits for the answer any more.</summary>
    bool Respond(int status, IEnumerable<KeyValuePair<string, string>> headers);

    bool Write(ReadOnlySpan<byte> bytes, out bool room);

    bool Finish(bool whole);
}

/// <summary>Frees the exchange once no call uses it.</summary>
internal sealed unsafe class ExchangeSafeHandle : SafeHandle, IExchange
{
    // Browsers read header bytes as Latin-1. Other characters throw.
    private static readonly Encoding HeaderEncoding =
        Encoding.GetEncoding("iso-8859-1", EncoderFallback.ExceptionFallback, DecoderFallback.ExceptionFallback);

    internal ExchangeSafeHandle(nint handle) : base(0, ownsHandle: true) => SetHandle(handle);

    public override bool IsInvalid => handle == 0;

    public bool Respond(int status, IEnumerable<KeyValuePair<string, string>> headers)
    {
        var bytes = new List<byte>();
        var lengths = new List<(int Name, int Value)>();
        foreach (var (name, value) in headers)
        {
            bytes.AddRange(HeaderEncoding.GetBytes(name));
            bytes.AddRange(HeaderEncoding.GetBytes(value));
            lengths.Add((name.Length, value.Length));
        }
        var native = new NativeHeader[lengths.Count];
        fixed (byte* data = CollectionsMarshal.AsSpan(bytes))
        fixed (NativeHeader* first = native)
        {
            var at = data;
            for (var i = 0; i < native.Length; i++)
            {
                native[i].Name = new NativeText { Data = at, Length = (nuint)lengths[i].Name };
                at += lengths[i].Name;
                native[i].Value = new NativeText { Data = at, Length = (nuint)lengths[i].Value };
                at += lengths[i].Value;
            }
            return Open(NativeMethods.vellium_exchange_respond(this, (uint)status, first, (nuint)native.Length));
        }
    }

    public bool Write(ReadOnlySpan<byte> bytes, out bool room)
    {
        byte hasRoom = 1;
        bool open;
        fixed (byte* data = bytes)
        {
            var text = new NativeText { Data = data, Length = (nuint)bytes.Length };
            open = Open(NativeMethods.vellium_exchange_write(this, text, &hasRoom));
        }
        room = hasRoom != 0;
        return open;
    }

    public bool Finish(bool whole) => Open(NativeMethods.vellium_exchange_finish(this, whole ? (byte)1 : (byte)0));

    protected override bool ReleaseHandle() => NativeMethods.vellium_exchange_free(handle) == NativeStatus.Ok;

    private static bool Open(NativeStatus status)
    {
        if (status == NativeStatus.NotOpen)
            return false;
        NativeMethods.Check(status);
        return true;
    }
}
