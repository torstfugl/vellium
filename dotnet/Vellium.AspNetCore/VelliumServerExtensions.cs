// SPDX-License-Identifier: MIT
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.DependencyInjection.Extensions;

namespace Vellium.AspNetCore;

/// <summary>Runs an ASP.NET Core app behind a <see cref="VelliumServer"/>.</summary>
public static class VelliumServerExtensions
{
    /// <summary>Replaces Kestrel. The app gets its requests from the window the server is connected to.</summary>
    public static IWebHostBuilder UseVellium(this IWebHostBuilder builder, VelliumServer server)
    {
        ArgumentNullException.ThrowIfNull(builder);
        ArgumentNullException.ThrowIfNull(server);
        return builder.ConfigureServices(services =>
        {
            services.RemoveAll<IServer>();
            services.AddSingleton<IServer>(server);
        });
    }
}
