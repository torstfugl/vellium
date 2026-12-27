// SPDX-License-Identifier: MIT
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using Vellium.Native;

namespace Vellium;

public sealed unsafe partial class VelliumWindow
{
    private Func<PageRequest, Task>? _requests;

    /// <summary>
    /// Answers the page's requests to its own origin inside the process: the page itself, scripts, images and
    /// <c>fetch</c>. The app then needs no server, and the URL given to <see cref="Load(Uri)"/> is only a name that
    /// no port has to stand behind. WebSockets still go to the network. Call it before <see cref="Run"/>.
    /// </summary>
    /// <param name="handler">
    /// Runs on the thread pool, for several requests at once. If it throws, the page gets status 500 or a body that
    /// breaks off, so log exceptions in the handler.
    /// </param>
    public void HandleRequests(Func<PageRequest, Task> handler)
    {
        ArgumentNullException.ThrowIfNull(handler);
        if (_started != 0)
            throw new InvalidOperationException("Call HandleRequests before Run.");
        _requests = handler;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static nint OnRequest(nint context, nint exchange, NativeRequest* raw)
    {
        var handle = new ExchangeSafeHandle(exchange);
        try
        {
            var handler = ((VelliumWindow)GCHandle.FromIntPtr(context).Target!)._requests!;
            var headers = new KeyValuePair<string, string>[(int)raw->HeaderCount];
            for (var i = 0; i < headers.Length; i++)
            {
                var header = raw->Headers[i];
                headers[i] = new(Encoding.Latin1.GetString(header.Name.Bytes), Encoding.Latin1.GetString(header.Value.Bytes));
            }
            var request = new PageRequest(
                handle, raw->Method.ToString(), new Uri(raw->Url.ToString()), headers, raw->Body.Bytes.ToArray());
            ThreadPool.UnsafeQueueUserWorkItem(
                static work => _ = work.request.AnswerAsync(work.handler), (request, handler), preferLocal: false);
            return Pass(request);
        }
        catch (Exception)
        {
            // An exception must not cross into native code. Freeing the exchange fails the request.
            handle.Dispose();
            return 0;
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnWritable(nint context)
    {
        if (context != 0)
            ((PageRequest)GCHandle.FromIntPtr(context).Target!).Resume();
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnRequestClosed(nint context)
    {
        if (context != 0)
            Take<PageRequest>(context).Close();
    }
}
