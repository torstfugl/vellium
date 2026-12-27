// SPDX-License-Identifier: MIT
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.AspNetCore.Http.Features;

namespace Vellium.AspNetCore;

/// <summary>
/// Passes a window's requests to an ASP.NET Core app in the same process, without a port. Give it to the app with
/// <see cref="VelliumServerExtensions.UseVellium"/> and its <see cref="HandleAsync"/> to
/// <see cref="VelliumWindow.HandleRequests"/>.
/// </summary>
public sealed class VelliumServer : IServer
{
    private readonly TaskCompletionSource<Func<PageRequest, Task>> _app =
        new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly TaskCompletionSource _idle = new(TaskCreationOptions.RunContinuationsAsynchronously);
    // The server itself counts as one until it stops.
    private int _running = 1;
    private int _stopped;

    /// <param name="origin">
    /// The page's origin, such as <c>http://127.0.0.1:5000</c>. It is only a name. The page's storage belongs to it, so
    /// an app that had a server before keeps that address.
    /// </param>
    public VelliumServer(Uri origin)
    {
        ArgumentNullException.ThrowIfNull(origin);
        var addresses = new ServerAddressesFeature();
        addresses.Addresses.Add(origin.GetLeftPart(UriPartial.Authority));
        Features.Set<IServerAddressesFeature>(addresses);
    }

    /// <summary>The largest request body an endpoint accepts unless it sets its own limit. Null for no limit.</summary>
    public long? MaxRequestBodySize { get; set; } = 30_000_000;

    /// <summary>Lets endpoints write their response synchronously, which holds a thread while the page is behind.</summary>
    public bool AllowSynchronousIO { get; set; }

    /// <inheritdoc />
    public IFeatureCollection Features { get; } = new FeatureCollection();

    /// <inheritdoc />
    public Task StartAsync<TContext>(IHttpApplication<TContext> application, CancellationToken cancellationToken)
        where TContext : notnull
    {
        _app.TrySetResult(request => ProcessAsync(application, request));
        return Task.CompletedTask;
    }

    /// <summary>Waits for running requests. They are cancelled once the window has closed.</summary>
    public async Task StopAsync(CancellationToken cancellationToken)
    {
        if (Interlocked.Exchange(ref _stopped, 1) == 0)
            Leave();
        _app.TrySetCanceled(CancellationToken.None);
        await _idle.Task.WaitAsync(cancellationToken).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
    }

    /// <inheritdoc />
    public void Dispose() => _app.TrySetCanceled();

    /// <summary>
    /// Answers one request. Until the app has started, it waits. The window itself waits for its page, so give
    /// <see cref="VelliumWindow.Load(Uri, string, IReadOnlyList{string})"/> the HTML to open it before that.
    /// </summary>
    public async Task HandleAsync(PageRequest request)
    {
        ArgumentNullException.ThrowIfNull(request);
        var app = await _app.Task.WaitAsync(request.Aborted).ConfigureAwait(false);
        Interlocked.Increment(ref _running);
        try
        {
            if (Volatile.Read(ref _stopped) == 0)
                await app(request).ConfigureAwait(false);
            else
                request.Respond(503);
        }
        finally
        {
            Leave();
        }
    }

    private void Leave()
    {
        if (Interlocked.Decrement(ref _running) == 0)
            _idle.TrySetResult();
    }

    private async Task ProcessAsync<TContext>(IHttpApplication<TContext> application, PageRequest request)
        where TContext : notnull
    {
        var exchange = new Exchange(request) { MaxRequestBodySize = MaxRequestBodySize, AllowSynchronousIO = AllowSynchronousIO };
        var context = application.CreateContext(exchange.Features);
        Exception? failure = null;
        try
        {
            await application.ProcessRequestAsync(context).ConfigureAwait(false);
            await exchange.CompleteAsync().ConfigureAwait(false);
        }
        catch (Exception exception)
        {
            failure = exception;
            // The host has logged it.
            exchange.Fail(exception);
            if (request.HasResponded)
                throw;
            request.Respond(exception is Microsoft.AspNetCore.Http.BadHttpRequestException bad ? bad.StatusCode : 500);
        }
        finally
        {
            await exchange.RunCompletedAsync().ConfigureAwait(false);
            application.DisposeContext(context, failure);
        }
    }
}
