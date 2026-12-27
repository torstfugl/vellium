// SPDX-License-Identifier: MIT
using Vellium.Native;

namespace Vellium;

/// <summary>
/// A request the page makes to its own origin, for <see cref="VelliumWindow.HandleRequests"/>. Send the head with
/// <see cref="Respond"/> and then the body with <see cref="WriteAsync"/>. The answer is complete when the handler
/// returns or calls <see cref="Finish"/>.
/// </summary>
public sealed class PageRequest
{
    private readonly IExchange _exchange;
    private readonly CancellationTokenSource _aborted = new();
    private readonly SemaphoreSlim _writable = new(0);
    private volatile bool _finished;

    internal PageRequest(
        IExchange exchange, string method, Uri url, IReadOnlyList<KeyValuePair<string, string>> headers, byte[] body)
    {
        _exchange = exchange;
        Method = method;
        Url = url;
        Headers = headers;
        Body = body;
    }

    /// <summary>The HTTP method, such as <c>GET</c>.</summary>
    public string Method { get; }

    /// <summary>The whole URL.</summary>
    public Uri Url { get; }

    /// <summary>The headers, cookies included. Names are lowercase and can repeat.</summary>
    public IReadOnlyList<KeyValuePair<string, string>> Headers { get; }

    /// <summary>The whole body. Empty without one.</summary>
    public ReadOnlyMemory<byte> Body { get; }

    /// <summary>Cancelled when the page gives up on the request or the window closes.</summary>
    public CancellationToken Aborted => _aborted.Token;

    /// <summary>Whether <see cref="Respond"/> was called.</summary>
    public bool HasResponded { get; private set; }

    /// <summary>Sends the status and headers. Call it once, before the body.</summary>
    /// <exception cref="ArgumentException">The status or a header is not valid.</exception>
    public void Respond(int status, IEnumerable<KeyValuePair<string, string>>? headers = null)
    {
        if (HasResponded)
            throw new InvalidOperationException("The request already has a response.");
        // An aborted request takes any answer, like a server whose client has gone.
        _exchange.Respond(status, headers ?? []);
        HasResponded = true;
    }

    /// <summary>
    /// Sends a part of the body. The page gets it at once. Waits while the page is behind, so make one call at a time.
    /// </summary>
    public async ValueTask WriteAsync(ReadOnlyMemory<byte> bytes, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (!HasResponded)
            throw new InvalidOperationException("Call Respond before writing a body.");
        if (_exchange.Write(bytes.Span, out var room) && !room)
            await _writable.WaitAsync(cancellationToken).ConfigureAwait(false);
    }

    /// <summary>Ends a complete answer, for a handler that has more to do afterwards.</summary>
    public void Finish()
    {
        _finished = true;
        _exchange.Finish(whole: true);
    }

    /// <summary>Breaks the answer off. The page sees a failed request.</summary>
    public void Abort()
    {
        _exchange.Finish(whole: false);
        _writable.Release();
        Cancel();
    }

    /// <summary>Runs on the thread pool. The handler reports its own errors.</summary>
    internal async Task AnswerAsync(Func<PageRequest, Task> handler)
    {
        using (_exchange)
        {
            try
            {
                await handler(this).ConfigureAwait(false);
                Finish();
            }
            catch (Exception)
            {
                if (!HasResponded)
                {
                    Respond(500);
                    Finish();
                }
                _finished = true;
                _exchange.Finish(whole: false);
            }
        }
    }

    internal void Resume() => _writable.Release();

    /// <summary>Nobody waits for the answer any more.</summary>
    internal void Close()
    {
        _writable.Release();
        // Callbacks on the token can take long, and this thread serves every request.
        if (!_finished)
            ThreadPool.UnsafeQueueUserWorkItem(static request => request.Cancel(), this, preferLocal: false);
    }

    private void Cancel()
    {
        try
        {
            _aborted.Cancel();
        }
        catch (AggregateException exception)
        {
            // The app's own callbacks threw. On this thread that would end the process.
            System.Diagnostics.Trace.TraceError($"A callback on an aborted request failed: {exception}");
        }
    }
}
