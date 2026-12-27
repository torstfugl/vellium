// SPDX-License-Identifier: MIT
using System.Text;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Mvc;
using Microsoft.Extensions.Logging;
using Vellium.AspNetCore;
using Vellium.Native;

namespace Vellium.Tests;

public sealed class VelliumServerTests : IAsyncDisposable
{
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(10);
    private readonly VelliumServer _server = new(new Uri("http://127.0.0.1:5000/"));
    private readonly WebApplication _app;

    public VelliumServerTests()
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseVellium(_server);
        builder.Logging.ClearProviders();
        _app = builder.Build();
    }

    public ValueTask DisposeAsync() => _app.DisposeAsync();

    /// <summary>The page's end of one exchange.</summary>
    private sealed class Page : IExchange
    {
        public readonly TaskCompletionSource<bool> Finished = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public readonly SemaphoreSlim Written = new(0);
        public readonly MemoryStream Bytes = new();
        public int Status;
        public ILookup<string, string> Headers = null!;
        public bool Room = true;

        public string Text => Encoding.UTF8.GetString(Bytes.ToArray());

        public bool Respond(int status, IEnumerable<KeyValuePair<string, string>> headers)
        {
            Status = status;
            Headers = headers.ToLookup(header => header.Key, header => header.Value, StringComparer.OrdinalIgnoreCase);
            return true;
        }

        public bool Write(ReadOnlySpan<byte> bytes, out bool room)
        {
            Bytes.Write(bytes);
            room = Room;
            Written.Release();
            return true;
        }

        /// <summary>The first call counts, as in the native library.</summary>
        public bool Finish(bool whole) => Finished.TrySetResult(whole);

        public void Dispose()
        {
        }
    }

    private (Page Page, PageRequest Request) Send(
        string method, string path, byte[]? body = null, params (string Name, string Value)[] headers)
    {
        var page = new Page();
        var request = new PageRequest(
            page,
            method,
            new Uri("http://127.0.0.1:5000" + path),
            [.. headers.Select(header => KeyValuePair.Create(header.Name, header.Value))],
            body ?? []);
        _ = Task.Run(() => request.AnswerAsync(_server.HandleAsync));
        return (page, request);
    }

    private async Task<Page> AnswerAsync(
        string method, string path, byte[]? body = null, params (string Name, string Value)[] headers)
    {
        var (page, _) = Send(method, path, body, headers);
        await page.Finished.Task.WaitAsync(Patience);
        return page;
    }

    private sealed record Note(string Title);

    [Fact]
    public async Task EndpointsBindAndAnswerAsWithAnotherServer()
    {
        _app.MapPut("/notes/{id}", (string id, string? tag, Note note, HttpContext context) =>
        {
            context.Response.Headers.Append("X-Two", new(["a", "b"]));
            context.Response.Cookies.Append("seen", "1");
            var request = context.Request;
            return Results.Json(
                new { id, tag, note.Title, Host = request.Host.Value, Cookie = request.Cookies["a"], request.Scheme },
                statusCode: 201);
        });
        await _app.StartAsync();
        Assert.Equal(["http://127.0.0.1:5000"], _app.Urls);

        var page = await AnswerAsync(
            "PUT", "/notes/%C3%A6%2Fb?tag=x%20y", """{"title":"Første"}"""u8.ToArray(),
            ("content-type", "application/json"), ("cookie", "a=1; b=2"));
        Assert.True(await page.Finished.Task);
        Assert.Equal(201, page.Status);
        Assert.Equal(["a", "b"], page.Headers["X-Two"]);
        Assert.Equal(["seen=1; path=/"], page.Headers["Set-Cookie"]);
        Assert.Equal(["application/json; charset=utf-8"], page.Headers["Content-Type"]);
        Assert.Equal(
            new { id = "æ%2Fb", tag = "x y", title = "Første", host = "127.0.0.1:5000", cookie = "1", scheme = "http" }.ToString(),
            System.Text.Json.JsonSerializer.Deserialize<Dictionary<string, string>>(page.Text) is { } answer
                ? new
                {
                    id = answer["id"], tag = answer["tag"], title = answer["title"], host = answer["host"],
                    cookie = answer["cookie"], scheme = answer["scheme"],
                }.ToString()
                : null);

        Assert.Equal(400, (await AnswerAsync("PUT", "/notes/1", "{"u8.ToArray(), ("content-type", "application/json"))).Status);
        Assert.Equal(400, (await AnswerAsync("PUT", "/notes/1")).Status);
        Assert.Equal(405, (await AnswerAsync("GET", "/notes/1")).Status);
        Assert.Equal(404, (await AnswerAsync("GET", "/other")).Status);
    }

    [Fact]
    public async Task UploadsArriveAndLargeOnesAreRefused()
    {
        _app.MapPost("/upload", async (IFormFile file) =>
        {
            using var reader = new StreamReader(file.OpenReadStream());
            return $"{file.FileName} {await reader.ReadToEndAsync()}";
        }).DisableAntiforgery();
        _app.MapPost("/small", (Note note) => note.Title).WithMetadata(new RequestSizeLimitAttribute(20));
        await _app.StartAsync();

        using var form = new MultipartFormDataContent { { new StringContent("inside"), "file", "a.txt" } };
        var body = await form.ReadAsByteArrayAsync();
        var page = await AnswerAsync("POST", "/upload", body, ("content-type", form.Headers.ContentType!.ToString()));
        Assert.Equal((200, "a.txt inside"), (page.Status, page.Text));

        (string, string) json = ("content-type", "application/json");
        page = await AnswerAsync("POST", "/small", """{"title":"ok"}"""u8.ToArray(), json);
        Assert.Equal((200, "ok"), (page.Status, page.Text));
        page = await AnswerAsync("POST", "/small", """{"title":"longer than allowed"}"""u8.ToArray(), json);
        Assert.Equal(413, page.Status);
    }

    [Fact]
    public async Task AStreamArrivesPieceByPieceUntilThePageLeaves()
    {
        var ended = new TaskCompletionSource();
        _app.MapGet("/events", async (HttpContext context) =>
        {
            context.Response.ContentType = "text/event-stream";
            await context.Response.WriteAsync("data: first\n\n");
            await context.Response.Body.FlushAsync();
            await Task.Delay(Timeout.Infinite, context.RequestAborted).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            ended.SetResult();
        });
        await _app.StartAsync();
        var (page, request) = Send("GET", "/events");
        Assert.True(await page.Written.WaitAsync(Patience));
        Assert.Equal((200, "data: first\n\n"), (page.Status, page.Text));
        Assert.False(page.Finished.Task.IsCompleted);

        var stopping = _app.StopAsync();
        await Task.Delay(50);
        Assert.False(ended.Task.IsCompleted);
        request.Close();
        await ended.Task.WaitAsync(Patience);
        await stopping.WaitAsync(Patience);
    }

    [Fact]
    public async Task AWriterWaitsForAPageThatIsBehind()
    {
        _app.MapGet("/", async (HttpContext context) =>
        {
            await context.Response.Body.WriteAsync("one"u8.ToArray());
            await context.Response.Body.WriteAsync("two"u8.ToArray());
        });
        await _app.StartAsync();
        var page = new Page { Room = false };
        var request = new PageRequest(page, "GET", new Uri("http://127.0.0.1:5000/"), [], []);
        var answer = request.AnswerAsync(_server.HandleAsync);
        Assert.True(await page.Written.WaitAsync(Patience));
        Assert.False(await page.Written.WaitAsync(50));
        Assert.Equal("one", page.Text);
        request.Resume();
        Assert.True(await page.Written.WaitAsync(Patience));
        request.Resume();
        await answer.WaitAsync(Patience);
        Assert.Equal("onetwo", page.Text);
    }

    [Fact]
    public async Task AFailingEndpointGivesAnErrorOrABrokenBody()
    {
        _app.MapGet("/early", string () => throw new FormatException());
        _app.MapGet("/late", async (HttpContext context) =>
        {
            await context.Response.WriteAsync("part");
            await context.Response.Body.FlushAsync();
            throw new FormatException();
        });
        await _app.StartAsync();
        var early = await AnswerAsync("GET", "/early");
        Assert.Equal((500, "", true), (early.Status, early.Text, await early.Finished.Task));
        var late = await AnswerAsync("GET", "/late");
        Assert.Equal((200, "part", false), (late.Status, late.Text, await late.Finished.Task));
    }

    [Fact]
    public async Task FilesAndCallbacksWork()
    {
        var file = Path.GetTempFileName();
        try
        {
            await File.WriteAllTextAsync(file, new string('x', 100_000));
            var completed = new TaskCompletionSource();
            _app.Use((context, next) =>
            {
                context.Response.OnStarting(() =>
                {
                    context.Response.Headers["X-Late"] = "yes";
                    return Task.CompletedTask;
                });
                context.Response.OnCompleted(() =>
                {
                    completed.SetResult();
                    return Task.CompletedTask;
                });
                return next();
            });
            _app.MapGet("/file", () => Results.File(file, "text/plain"));
            await _app.StartAsync();
            var page = await AnswerAsync("GET", "/file");
            Assert.Equal((200, 100_000), (page.Status, page.Text.Length));
            Assert.Equal(["yes"], page.Headers["X-Late"]);
            Assert.Equal(["100000"], page.Headers["Content-Length"]);
            await completed.Task.WaitAsync(Patience);
        }
        finally
        {
            File.Delete(file);
        }
    }

    [Fact]
    public async Task ThePageHasTheAnswerBeforeCompletedCallbacksEnd()
    {
        var late = new TaskCompletionSource();
        _app.MapGet("/", (HttpContext context) =>
        {
            context.Response.OnCompleted(() => late.Task);
            return "done";
        });
        _app.MapGet("/early", async (HttpContext context) =>
        {
            await context.Response.WriteAsync("done");
            await context.Response.CompleteAsync();
            await late.Task;
        });
        await _app.StartAsync();
        foreach (var path in new[] { "/", "/early" })
        {
            var page = await AnswerAsync("GET", path);
            Assert.Equal((200, "done", true), (page.Status, page.Text, await page.Finished.Task));
        }
        late.SetResult();
    }

    [Fact]
    public async Task AnAppCanAbortARequest()
    {
        _app.MapGet("/", (HttpContext context) => context.Abort());
        _app.MapGet("/stalled", async (HttpContext context) =>
        {
            context.RequestAborted.Register(() => throw new FormatException());
            var write = context.Response.Body.WriteAsync("part"u8.ToArray());
            context.Abort();
            await write;
        });
        await _app.StartAsync();
        var page = await AnswerAsync("GET", "/");
        Assert.False(await page.Finished.Task);

        page = new Page { Room = false };
        var request = new PageRequest(page, "GET", new Uri("http://127.0.0.1:5000/stalled"), [], []);
        await request.AnswerAsync(_server.HandleAsync).WaitAsync(Patience);
        Assert.False(await page.Finished.Task);
        Assert.True(request.Aborted.IsCancellationRequested);
    }

    [Fact]
    public async Task AThrowingAbortCallbackDoesNotEndTheProcess()
    {
        var called = new TaskCompletionSource();
        _app.MapGet("/", async (HttpContext context) =>
        {
            context.RequestAborted.Register(() =>
            {
                called.SetResult();
                throw new FormatException();
            });
            await context.Response.Body.FlushAsync();
            await called.Task;
        });
        await _app.StartAsync();
        var (page, request) = Send("GET", "/");
        while (!request.HasResponded)
            await Task.Delay(5);
        request.Close();
        await called.Task.WaitAsync(Patience);
        await page.Finished.Task.WaitAsync(Patience);
    }

    [Fact]
    public async Task ABodyThatMissesItsDeclaredLengthFails()
    {
        _app.MapGet("/{length}", async (long length, HttpContext context) =>
        {
            context.Response.ContentLength = length;
            await context.Response.WriteAsync("four");
        });
        await _app.StartAsync();
        Assert.True(await (await AnswerAsync("GET", "/4")).Finished.Task);
        Assert.False(await (await AnswerAsync("GET", "/9")).Finished.Task);
        Assert.False(await (await AnswerAsync("GET", "/3")).Finished.Task);
        Assert.True(await (await AnswerAsync("HEAD", "/9")).Finished.Task);
    }

    [Fact]
    public async Task TheServerHasKestrelsLimits()
    {
        _app.MapPost("/", (Note note, HttpContext context) => context.Response.Body.Write("sync"u8));
        await _app.StartAsync();
        var body = "{\"title\":\"a title\"}"u8.ToArray();
        (string, string) json = ("content-type", "application/json");
        Assert.Equal(500, (await AnswerAsync("POST", "/", body, json)).Status);
        _server.AllowSynchronousIO = true;
        Assert.Equal("sync", (await AnswerAsync("POST", "/", body, json)).Text);
        _server.MaxRequestBodySize = 5;
        Assert.Equal(413, (await AnswerAsync("POST", "/", body, json)).Status);
    }

    [Fact]
    public async Task ARequestWaitsForTheAppToStart()
    {
        _app.MapGet("/", () => "ready");
        var (page, _) = Send("GET", "/");
        Assert.NotSame(page.Finished.Task, await Task.WhenAny(page.Finished.Task, Task.Delay(50)));
        await _app.StartAsync();
        Assert.True(await page.Finished.Task.WaitAsync(Patience));
        Assert.Equal("ready", page.Text);
    }
}
