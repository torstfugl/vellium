# .NET apps

`dotnet/Vellium` opens a Vellium window inside a .NET process. The app keeps
its own server, updater and crash handling, and the page runs unmodified.

```csharp
[STAThread]
static void Main()
{
    using var window = new VelliumWindow(new WindowOptions { Title = "Notes", Size = new(1200, 800) });
    window.MessageReceived += (_, e) => window.SendMessage($"You said {e.Message}");
    window.Load(new Uri("http://127.0.0.1:5000/"));
    window.Run(); // returns when the window has closed
}
```

[`samples/HelloDotnet`](../samples/HelloDotnet/Program.cs) is a complete app with a Kestrel server, a React page and its own title
bar.

## The page

`Load` takes an `http` or `https` URL, normally the app's own loopback server.
Vellium fetches the HTML with its stylesheets and preloaded fonts before it
opens the window. The page then loads modules, images, workers and data from
the same server, with relative URLs, streaming responses and cookies. Cookies
belong to that server only and last until the process ends.

Set `WindowOptions.AssetRoot` to the folder the server takes its static files
from to skip those requests. Vellium reads scripts, styles, fonts and images
there under the same URLs, and asks the server for the page, other HTML files
and anything the folder lacks.

Two things differ from a WebView. `document.cookie` is empty, and the page's
`Content-Security-Policy` is not enforced. Vellium only connects to the page's
own origin.

`WindowOptions.DataDirectory` holds localStorage, IndexedDB and compiled
scripts. Storage belongs to the origin, port included, so keep the port the
same between launches.

## Without a server

The app can answer the page's requests itself, so nothing listens on a port.
`dotnet/Vellium.AspNetCore` does this for an ASP.NET Core app. Endpoints,
middleware, uploads, cookies and streams work as they do on Kestrel:

```csharp
var server = new VelliumServer(new Uri("http://127.0.0.1:5000"));
builder.WebHost.UseVellium(server);
window.HandleRequests(server.HandleAsync);
window.Load(new Uri("http://127.0.0.1:5000/"));
```

The address is only a name. An app that had a server before keeps its old
address, port included, and with it the page's storage. Requests that come
before the app has started wait for it. The window waits for its page too,
unless `Load` got the HTML.

Without ASP.NET Core, pass a handler to `HandleRequests`:

```csharp
window.HandleRequests(async request =>
{
    request.Respond(200, [new("content-type", "text/plain")]);
    await request.WriteAsync("Hello"u8.ToArray(), request.Aborted);
});
```

Only the window's own page, its workers and its images reach the app this way.
Another program or a browser cannot, and neither can the app's own
`HttpClient`. WebSockets still need a server.

## Messages

The page gets `window.external` before any of its scripts run:

```js
window.external.receiveMessage(text => console.log(text));
window.external.sendMessage("hello");
```

`SendMessage` does not wait for a page that has not registered a callback, so
let the page speak first.

## Threads

`Run` blocks the main thread and raises every event on it. Any other thread can
use the window while it is open, and calls take effect after they return. Use
`Invoke` or `InvokeAsync` to run code on the window's thread. File dialogs and
messages are asynchronous, so the page keeps running behind them.

A process can run one window, once. Windows needs `[STAThread]` on `Main`, and
macOS needs the main thread.

## Startup

Call `VelliumWindow.Prepare()` before the app starts its server. The graphics
drivers then load while it does.

A server's first answer is its slowest. If the app has the page's HTML at hand,
pass it with `Load(url, html)` and the window does not wait for that answer.
With `AssetRoot` it opens without a single request.

The window waits until the page has drawn. On Windows, `WindowOptions.Background`
opens it earlier, filled with one color.

## Native code

`Vellium` and `Vellium.AspNetCore` work with .NET's Native AOT. The app then
compiles to one executable that starts without the .NET runtime, and ASP.NET
Core can stay. Set `PublishAot` in the app's project:

```xml
<PublishAot>true</PublishAot>
```

The app's own code has to allow it too. JSON types need a
`JsonSerializerContext`, COM interfaces need `[GeneratedComInterface]`, and code
that finds types by reflection has to name them instead. `dotnet publish` warns
about each place.

## Memory on Windows

The page uses less memory when the process runs on the segment heap. The
setting has to be in the app's own exe. Add
[`app.manifest`](../samples/HelloDotnet/app.manifest) to the project and name it
in the `ApplicationManifest` property. Windows before 10 version 2004 ignores
the setting.

## The native library

`cargo build --release -p vellium-ffi` builds `vellium_ffi.dll`,
`libvellium_ffi.so` or `libvellium_ffi.dylib`. The project copies it from `target/release`, or from the
path in the `VelliumNativePath` property. A package takes one library for each
platform from `dotnet/Vellium/runtimes/<rid>/native`.

The library installs no crash handler, updater or single-instance check, and no
signal handler of its own. `crates/vellium-ffi/src/abi.rs` documents its C ABI
for other languages.

## Tests

```
cargo test -p vellium-ffi
dotnet test dotnet/Vellium.Tests
```

Set `VELLIUM_WINDOW_TESTS=1` to include the tests that open windows. To run
those against native code, publish the test host and name it:

```
dotnet publish dotnet/Vellium.TestHost -p:PublishAot=true -o build/native-host
VELLIUM_TEST_HOST=$PWD/build/native-host/Vellium.TestHost dotnet test dotnet/Vellium.Tests
```

A test can also drive the page through Vellium's test-control protocol with
`WindowOptions.TestControlPath`.
