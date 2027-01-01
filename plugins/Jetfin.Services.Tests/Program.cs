using System.Net;
using System.Security.Claims;
using System.Text;
using Jetfin.Services;
using MediaBrowser.Common.Api;
using Microsoft.AspNetCore.Authentication.Cookies;

static WebApplicationBuilder Fixture()
{
    var builder = WebApplication.CreateBuilder();
    builder.Logging.ClearProviders();
    builder.WebHost.UseUrls("http://127.0.0.1:0");
    return builder;
}

var api = Fixture();
api.Services.AddControllers().AddApplicationPart(typeof(ServicesController).Assembly);
api.Services.AddAuthentication(CookieAuthenticationDefaults.AuthenticationScheme).AddCookie(options =>
{
    options.Events.OnRedirectToLogin = options.Events.OnRedirectToAccessDenied = ctx =>
    {
        ctx.Response.StatusCode = 403;
        return Task.CompletedTask;
    };
});
api.Services.AddAuthorization(o => o.AddPolicy(Policies.RequiresElevation, p => p.RequireRole("admin")));
await using var host = api.Build();
host.UseAuthentication();
host.Use(async (ctx, next) =>
{
    if (ctx.Request.Headers.Authorization == "fixture")
        ctx.User = new ClaimsPrincipal(new ClaimsIdentity([new Claim(ClaimTypes.Role, "admin")], "fixture"));
    await next();
});
host.UseAuthorization();
host.MapControllers();

var secret = Guid.NewGuid().ToString("N");
int calls = 0;
await using var upstream = Fixture().Build();
upstream.Run(async ctx =>
{
    Interlocked.Increment(ref calls);
    if (ctx.Request.Headers["X-Api-Key"] != secret || ctx.Request.Headers.ContainsKey("Authorization")
        || ctx.Request.Headers.ContainsKey("Cookie") || !ctx.Request.Path.StartsWithSegments("/base/api/v3"))
    {
        ctx.Response.StatusCode = 401;
        return;
    }
    if (ctx.Request.Path.Value!.EndsWith("/queue"))
    {
        ctx.Response.Redirect("/base/api/v3/movie");
        return;
    }
    if (ctx.Request.Path.Value.EndsWith("/calendar"))
    {
        ctx.Response.StatusCode = 500;
        await ctx.Response.WriteAsync(secret);
        return;
    }
    await ctx.Response.WriteAsJsonAsync(new[] { new { id = 8, title = "Sample", apiKey = secret,
        overview = secret, downloadUrl = "https://example.invalid/private", path = "/private/library" } });
});
await upstream.StartAsync();
foreach (var service in new[] { "RADARR", "SONARR" })
{
    Environment.SetEnvironmentVariable($"JETFIN_{service}_URL", upstream.Urls.Single() + "/base");
    Environment.SetEnvironmentVariable($"JETFIN_{service}_API_KEY", secret);
}
await host.StartAsync();
using var http = new HttpClient { BaseAddress = new Uri(host.Urls.Single() + "/Jetfin/Services/") };
async Task Check(string path, int expected, string method = "GET", string? body = null, string? contains = null)
{
    using var request = new HttpRequestMessage(new HttpMethod(method), path);
    if (body != null) request.Content = new StringContent(body, Encoding.UTF8, "application/json");
    using var response = await http.SendAsync(request);
    var text = await response.Content.ReadAsStringAsync();
    if ((int)response.StatusCode != expected || text.Contains(secret) || text.Contains("private")
        || (contains != null && !text.Contains(contains)))
        throw new InvalidOperationException($"{method} {path}: expected {expected}, got {(int)response.StatusCode} or invalid content");
    Console.WriteLine($"PASS {method} {path} {expected}");
}
await Check("", 403);
await Check("sonarr/api/v3/series", 403);
http.DefaultRequestHeaders.Add("Authorization", "fixture");
http.DefaultRequestHeaders.Add("Cookie", "fixture=1");
await Check("", 200, contains: "\"radarr\":true");
await Check("radarr/api/v3/movie", 200, contains: "Sample");
await Check("sonarr/api/v3/series", 200, contains: "Sample");
await Check("sonarr/api/v3/queue", 502);
await Check("radarr/api/v3/calendar?start=2027-01-01&end=2027-02-01", 502);
await Check("radarr/api/v3/command", 200, "POST", """{"name":"MoviesSearch","movieIds":[7]}""");
await Check("sonarr/api/v3/command", 200, "POST", """{"name":"SeasonSearch","seriesId":1,"seasonNumber":0}""");
await Check("sonarr/api/v3/seasonpass", 200, "POST", """{"series":[{"id":1,"seasons":[{"seasonNumber":1,"monitored":true}]}]}""");
await Check("radarr/api/v3/movie/editor", 200, "PUT", """{"movieIds":[7],"monitored":false}""");
await Check("sonarr/api/v3/series/editor", 200, "PUT", """{"seriesIds":[7],"monitored":true}""");
await Check("sonarr/api/v3/config/host", 400);
await Check("radarr/api/v3/movie?x=1", 400);
await Check("radarr/api/v3/command", 400, "POST", """{"name":"Shutdown","movieIds":[7]}""");
await Check("radarr/api/v3/command", 400, "POST", """{"name":42,"movieIds":[7]}""");
await Check("radarr/api/v3/movie/editor", 400, "PUT", """{"movieIds":[7],"monitored":true,"moveFiles":true}""");
await Check("sonarr/api/v3/seasonpass", 400, "POST", "{");
if (calls != 9) throw new InvalidOperationException("Unexpected upstream calls");
Environment.SetEnvironmentVariable("JETFIN_SONARR_URL", "http://example.invalid/");
await Check("", 200, contains: "\"sonarr\":false");
await Check("sonarr/api/v3/series", 404);
