// SPDX-License-Identifier: MIT
using System.Net;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Http.Features;

namespace Vellium.AspNetCore;

/// <summary>One request in the shape ASP.NET Core expects from a server.</summary>
internal sealed class Exchange :
    IHttpRequestFeature,
    IHttpRequestBodyDetectionFeature,
    IHttpMaxRequestBodySizeFeature,
    IHttpBodyControlFeature,
    IHttpRequestLifetimeFeature,
    IHttpResponseFeature
{
    private static long _last;

    private readonly PageRequest _request;
    private readonly RequestBody _requestBody;
    private readonly ResponseBodyFeature _responseBody;
    private readonly Stack<(Func<object, Task> Callback, object State)> _starting = [];
    private readonly Stack<(Func<object, Task> Callback, object State)> _completed = [];
    private int _status = StatusCodes.Status200OK;
    private string? _reason;

    public Exchange(PageRequest request)
    {
        _request = request;
        RequestAborted = request.Aborted;
        _requestBody = new RequestBody(this, request.Body);
        ((IHttpRequestFeature)this).Body = _requestBody;

        // Uri changes some paths, and the app has to see what the page asked for.
        var url = request.Url.OriginalString;
        var path = url.IndexOf('/', url.IndexOf("://", StringComparison.Ordinal) + 3);
        RawTarget = path < 0 ? "/" : url[path..];
        var query = RawTarget.IndexOf('?');
        QueryString = query < 0 ? "" : RawTarget[query..];
        // Like Kestrel: decoded, except for an escaped slash.
        Path = PathString.FromUriComponent(query < 0 ? RawTarget : RawTarget[..query]).Value ?? "/";
        Method = request.Method;
        Scheme = request.Url.Scheme;
        IHeaderDictionary headers = new HeaderDictionary();
        foreach (var (name, value) in request.Headers)
        {
            headers.Append(name, value);
        }
        headers.Host = request.Url.IsDefaultPort ? request.Url.Host : $"{request.Url.Host}:{request.Url.Port}";
        if (request.Body.Length > 0 || Method is "POST" or "PUT" or "PATCH")
            headers.ContentLength = request.Body.Length;
        ((IHttpRequestFeature)this).Headers = headers;

        _responseBody = new ResponseBodyFeature(this, new ResponseBody(this));
        Features.Set<IHttpRequestFeature>(this);
        Features.Set<IHttpRequestBodyDetectionFeature>(this);
        Features.Set<IHttpMaxRequestBodySizeFeature>(this);
        Features.Set<IHttpBodyControlFeature>(this);
        Features.Set<IHttpRequestLifetimeFeature>(this);
        Features.Set<IHttpResponseFeature>(this);
        Features.Set<IHttpResponseBodyFeature>(_responseBody);
        Features.Set<IHttpConnectionFeature>(new HttpConnectionFeature
        {
            ConnectionId = Interlocked.Increment(ref _last).ToString(System.Globalization.CultureInfo.InvariantCulture),
            LocalIpAddress = IPAddress.Loopback,
            LocalPort = request.Url.Port,
            RemoteIpAddress = IPAddress.Loopback,
        });
    }

    public FeatureCollection Features { get; } = new();

    public string Protocol { get; set; } = HttpProtocol.Http11;
    public string Scheme { get; set; }
    public string Method { get; set; }
    public string PathBase { get; set; } = "";
    public string Path { get; set; }
    public string QueryString { get; set; }
    public string RawTarget { get; set; }
    IHeaderDictionary IHttpRequestFeature.Headers { get; set; } = null!;
    Stream IHttpRequestFeature.Body { get; set; } = null!;

    public bool CanHaveBody => _request.Body.Length > 0;

    public bool IsReadOnly => _requestBody.HasStarted;
    public long? MaxRequestBodySize { get; set; }

    public bool AllowSynchronousIO { get; set; }

    public CancellationToken RequestAborted { get; set; }

    public void Abort() => _request.Abort();

    IHeaderDictionary IHttpResponseFeature.Headers { get; set; } = new HeaderDictionary();

    // The body feature replaces it.
    Stream IHttpResponseFeature.Body
    {
        get => _responseBody.Stream;
        set => throw new NotSupportedException("Set IHttpResponseBodyFeature instead.");
    }

    public bool HasStarted { get; private set; }

    public int StatusCode
    {
        get => _status;
        set => _status = HasStarted ? throw Started() : value;
    }

    // Fetch shows the standard text for each status.
    public string? ReasonPhrase
    {
        get => _reason;
        set => _reason = HasStarted ? throw Started() : value;
    }

    public void OnStarting(Func<object, Task> callback, object state)
    {
        if (HasStarted)
            throw Started();
        _starting.Push((callback, state));
    }

    public void OnCompleted(Func<object, Task> callback, object state) => _completed.Push((callback, state));

    private static InvalidOperationException Started() => new("The response has already started.");

    /// <summary>Sends the head once, after the callbacks that may still change it.</summary>
    private async Task StartAsync()
    {
        while (_starting.TryPop(out var entry))
            await entry.Callback(entry.State).ConfigureAwait(false);
        // A callback can have written to the body, which sent the head.
        if (HasStarted)
            return;
        HasStarted = true;
        var headers = ((IHttpResponseFeature)this).Headers;
        _request.Respond(StatusCode, headers.SelectMany(header =>
            header.Value.Select(value => KeyValuePair.Create(header.Key, value ?? ""))));
        if (headers is HeaderDictionary { IsReadOnly: false } dictionary)
            dictionary.IsReadOnly = true;
    }

    /// <summary>Ends the answer. The page then has all of it, while the app may go on.</summary>
    public Task CompleteAsync() => _responseBody.CompleteAsync();

    /// <summary>Drops what the app wrote but never sent.</summary>
    public void Fail(Exception exception) => _responseBody.Writer.Complete(exception);

    public async Task RunCompletedAsync()
    {
        while (_completed.TryPop(out var entry))
        {
            try
            {
                await entry.Callback(entry.State).ConfigureAwait(false);
            }
            catch (Exception exception)
            {
                // The answer is out, and the other callbacks still have to run.
                System.Diagnostics.Trace.TraceError($"A completed response's callback failed: {exception}");
            }
        }
    }

    /// <summary>The body the page sent, held to the size the endpoint allows.</summary>
    private sealed class RequestBody(Exchange exchange, ReadOnlyMemory<byte> bytes) : Stream
    {
        private int _position;

        public bool HasStarted { get; private set; }

        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => throw new NotSupportedException();

        public override long Position
        {
            get => throw new NotSupportedException();
            set => throw new NotSupportedException();
        }

        public override int Read(Span<byte> buffer)
        {
            HasStarted = true;
            if (bytes.Length > exchange.MaxRequestBodySize)
            {
                throw new BadHttpRequestException(
                    "Request body too large. The max request body size is " + exchange.MaxRequestBodySize + " bytes.",
                    StatusCodes.Status413PayloadTooLarge);
            }
            var count = Math.Min(buffer.Length, bytes.Length - _position);
            bytes.Span.Slice(_position, count).CopyTo(buffer);
            _position += count;
            return count;
        }

        public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

        public override ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            if (cancellationToken.IsCancellationRequested)
                return ValueTask.FromCanceled<int>(cancellationToken);
            try
            {
                return ValueTask.FromResult(Read(buffer.Span));
            }
            catch (BadHttpRequestException exception)
            {
                return ValueTask.FromException<int>(exception);
            }
        }

        public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) =>
            ReadAsync(buffer.AsMemory(offset, count), cancellationToken).AsTask();

        public override void Flush() => throw new NotSupportedException();
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }

    private sealed class ResponseBodyFeature(Exchange exchange, ResponseBody body) : StreamResponseBodyFeature(body)
    {
        public override async Task CompleteAsync()
        {
            await base.CompleteAsync().ConfigureAwait(false);
            await exchange.StartAsync().ConfigureAwait(false);
            body.CheckLength();
            exchange._request.Finish();
        }
    }

    /// <summary>The body the app writes. Flushing sends the head.</summary>
    private sealed class ResponseBody(Exchange exchange) : Stream
    {
        private long _written;

        private long? Declared => ((IHttpResponseFeature)exchange).Headers.ContentLength;

        /// <summary>Fails a body shorter than the app declared, so that the page does not take it for a whole one.</summary>
        public void CheckLength()
        {
            if (_written < Declared && exchange.Method != HttpMethods.Head && exchange.StatusCode != StatusCodes.Status304NotModified)
                throw new InvalidOperationException($"The response has {_written} bytes and a Content-Length of {Declared}.");
        }

        public override bool CanRead => false;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => throw new NotSupportedException();

        public override long Position
        {
            get => throw new NotSupportedException();
            set => throw new NotSupportedException();
        }

        public override async ValueTask WriteAsync(
            ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
        {
            await exchange.StartAsync().ConfigureAwait(false);
            _written += buffer.Length;
            if (_written > Declared)
                throw new InvalidOperationException($"The response is longer than its Content-Length of {Declared}.");
            await exchange._request.WriteAsync(buffer, cancellationToken).ConfigureAwait(false);
        }

        public override Task WriteAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) =>
            WriteAsync(buffer.AsMemory(offset, count), cancellationToken).AsTask();

        public override Task FlushAsync(CancellationToken cancellationToken) => exchange.StartAsync();

        // Like Kestrel, which refuses them to keep threads free.
        public override void Write(byte[] buffer, int offset, int count) =>
            Wait(() => WriteAsync(buffer, offset, count, CancellationToken.None));

        public override void Flush() => Wait(() => FlushAsync(CancellationToken.None));

        private void Wait(Func<Task> work)
        {
            if (!exchange.AllowSynchronousIO)
            {
                throw new InvalidOperationException(
                    "Synchronous operations are disallowed. Call WriteAsync or set AllowSynchronousIO to true instead.");
            }
            work().GetAwaiter().GetResult();
        }

        public override int Read(byte[] buffer, int offset, int count) => throw new NotSupportedException();
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
    }
}
