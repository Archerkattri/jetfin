using System.Net.Http.Headers;
using System.Text.Json;
using MediaBrowser.Common.Api;
using MediaBrowser.Common.Plugins;
using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Mvc;

namespace Jetfin.Services;

public sealed class Plugin : BasePlugin
{
    public override Guid Id => new("dc808823-f97f-40b5-bb51-77386178d174");
    public override string Name => "Jetfin Services";
    public override string Description => "Manage Sonarr and Radarr through an administrator session.";
}

[ApiController]
[Authorize(Policy = Policies.RequiresElevation)]
[Route("Jetfin/Services")]
[ResponseCache(NoStore = true, Location = ResponseCacheLocation.None)]
public sealed class ServicesController : ControllerBase
{
    // Isolate upstream credentials from Jellyfin headers, cookies, redirects and HTTP logging.
    private static readonly HttpClient Http = new(new SocketsHttpHandler {
        AllowAutoRedirect = false, UseCookies = false, UseProxy = false,
        ConnectTimeout = TimeSpan.FromSeconds(5), PooledConnectionLifetime = TimeSpan.FromMinutes(5),
        MaxConnectionsPerServer = 8
    }) { MaxResponseContentBufferSize = 8 * 1024 * 1024, Timeout = TimeSpan.FromSeconds(30) };

    private static readonly SemaphoreSlim Slots = new(4);

    [HttpGet]
    public IActionResult Services() => new JsonResult(new {
        version = 1, sonarr = Configured("sonarr", out _, out _), radarr = Configured("radarr", out _, out _)
    });

    private static bool Configured(string service, out Uri? root, out string? key)
    {
        root = null;
        key = null;
        if (service is not ("sonarr" or "radarr")) return false;
        var prefix = "JETFIN_" + service.ToUpperInvariant();
        var raw = Environment.GetEnvironmentVariable(prefix + "_URL");
        key = Environment.GetEnvironmentVariable(prefix + "_API_KEY");
        return key is { Length: >= 16 and <= 128 } && key.All(char.IsAsciiLetterOrDigit)
            && Uri.TryCreate(raw, UriKind.Absolute, out root)
            && (root.Scheme == "https" || (root.Scheme == "http" && root.IsLoopback))
            && root.UserInfo == "" && root.Query == "" && root.Fragment == "";
    }

    [HttpGet("{service}/api/v3/{**path}")]
    [HttpPost("{service}/api/v3/{**path}")]
    [HttpPut("{service}/api/v3/{**path}")]
    [RequestSizeLimit(4096)]
    public async Task<IActionResult> Forward(string service, string path, CancellationToken stop)
    {
        if (!Configured(service, out var root, out var key)) return NotFound();
        if (!Slots.Wait(0)) return StatusCode(429);
        try
        {
            using var request = new HttpRequestMessage { Method = new HttpMethod(Request.Method) };
            if (HttpMethods.IsGet(Request.Method))
            {
                if (!AllowedRead(service, path, Request.Query)) return BadRequest();
            }
            else
            {
                if (Request.Query.Count != 0 || !Request.HasJsonContentType()
                    || Request.ContentLength is not (> 0 and <= 4096)) return BadRequest();
                var body = new byte[(int)Request.ContentLength.Value];
                await Request.Body.ReadExactlyAsync(body, stop);
                try
                {
                    using var parsed = JsonDocument.Parse(body, new JsonDocumentOptions { MaxDepth = 8 });
                    if (!AllowedWrite(service, Request.Method, path, parsed.RootElement)) return BadRequest();
                }
                catch (JsonException) { return BadRequest(); }
                request.Content = new ByteArrayContent(body);
                request.Content.Headers.ContentType = new MediaTypeHeaderValue("application/json");
            }
            request.RequestUri = new Uri(root!.AbsoluteUri.TrimEnd('/') + "/api/v3/" + path + QueryString.Create(Request.Query));
            request.Headers.Add("X-Api-Key", key);
            using var response = await Http.SendAsync(request, stop);
            if (!response.IsSuccessStatusCode) return StatusCode(502);
            var bytes = await response.Content.ReadAsByteArrayAsync(stop);
            if (bytes.Length == 0 && request.Content != null)
                return Content(path == "series/editor" ? "[]" : "{}", "application/json");
            using var data = JsonDocument.Parse(bytes, new JsonDocumentOptions { MaxDepth = 32 });
            using var output = new MemoryStream();
            using (var writer = new Utf8JsonWriter(output)) WritePublic(writer, data.RootElement, key!);
            return File(output.ToArray(), "application/json");
        }
        catch (JsonException) { return StatusCode(502); }
        catch (HttpRequestException) { return StatusCode(502); }
        catch (IOException) { return StatusCode(502); }
        catch (OperationCanceledException) when (!stop.IsCancellationRequested) { return StatusCode(504); }
        finally { Slots.Release(); }
    }

    private static bool AllowedRead(string service, string path, IQueryCollection q)
    {
        bool Number(string k, int max = int.MaxValue) => int.TryParse(q[k], out var n) && n > 0 && n <= max;
        bool Date(string k) => DateOnly.TryParseExact(q[k], "yyyy-MM-dd", out _);
        if (q.Any(p => p.Value.Count != 1)) return false;
        bool include = service == "sonarr" && q["includeSeries"] == "true";
        int extra = include ? 1 : 0;
        return path switch {
            "movie" => service == "radarr" && q.Count == 0,
            "series" => service == "sonarr" && q.Count == 0,
            "queue" => q.Count == 0,
            "calendar" => q.Count == 2 + extra && Date("start") && Date("end"),
            "wanted/missing" => q.Count == 1 + extra && Number("pageSize", 200),
            "release" => q.Count == 1 && (service == "radarr" ? Number("movieId") : Number("seriesId") || Number("episodeId")),
            _ => false
        };
    }

    private static bool AllowedWrite(string service, string method, string path, JsonElement body)
    {
        static bool Fields(JsonElement obj, params string[] names) => obj.ValueKind == JsonValueKind.Object
            && obj.EnumerateObject().Count() == names.Length && names.All(n => obj.TryGetProperty(n, out _));
        static bool One(JsonElement arr) => arr.ValueKind == JsonValueKind.Array && arr.GetArrayLength() == 1;
        static bool Id(JsonElement id, int min = 1) => id.ValueKind == JsonValueKind.Number && id.TryGetInt32(out int n) && n >= min;
        static bool Flag(JsonElement row) => row.GetProperty("monitored").ValueKind is JsonValueKind.True or JsonValueKind.False;
        var movie = service == "radarr";
        if (method == "PUT" && path == (movie ? "movie/editor" : "series/editor"))
        {
            var ids = movie ? "movieIds" : "seriesIds";
            return Fields(body, ids, "monitored") && Flag(body) && One(body.GetProperty(ids)) && Id(body.GetProperty(ids)[0]);
        }
        if (method != "POST") return false;
        if (path == "command")
        {
            if (body.ValueKind != JsonValueKind.Object || !body.TryGetProperty("name", out var name)
                || name.ValueKind != JsonValueKind.String) return false;
            if (movie) return Fields(body, "name", "movieIds") && body.GetProperty("name").ValueEquals("MoviesSearch")
                && One(body.GetProperty("movieIds")) && Id(body.GetProperty("movieIds")[0]);
            return Fields(body, "name", "seriesId", "seasonNumber") && body.GetProperty("name").ValueEquals("SeasonSearch")
                && Id(body.GetProperty("seriesId")) && Id(body.GetProperty("seasonNumber"), 0);
        }
        if (movie || path != "seasonpass" || !Fields(body, "series") || !One(body.GetProperty("series"))) return false;
        var show = body.GetProperty("series")[0];
        if (!Fields(show, "id", "seasons") || !Id(show.GetProperty("id")) || !One(show.GetProperty("seasons"))) return false;
        var season = show.GetProperty("seasons")[0];
        return Fields(season, "seasonNumber", "monitored") && Id(season.GetProperty("seasonNumber"), 0) && Flag(season);
    }

    // Never pass arbitrary provider fields, filesystem paths, indexer URLs or trackers back.
    private static readonly HashSet<string> PublicFields = new(StringComparer.Ordinal) {
        "id","name","title","tmdbId","tvdbId","imdbId","year","overview","monitored","hasFile","status",
        "sizeOnDisk","inCinemas","digitalRelease","physicalRelease","records","totalRecords","qualityProfileId",
        "seasons","seasonNumber","statistics","episodeCount","episodeFileCount","totalEpisodeCount",
        "series","seriesId","episodeId","episodeNumber","airDateUtc","movieId","trackedDownloadState",
        "size","sizeleft","sizeLeft","timeleft","indexer","protocol","seeders","leechers","infoHash",
        "approved","rejected","rejections","images","coverType","remoteUrl"
    };

    private static void WritePublic(Utf8JsonWriter writer, JsonElement value, string key)
    {
        switch (value.ValueKind)
        {
            case JsonValueKind.Array:
                writer.WriteStartArray();
                foreach (var item in value.EnumerateArray()) WritePublic(writer, item, key);
                writer.WriteEndArray();
                break;
            case JsonValueKind.Object:
                writer.WriteStartObject();
                foreach (var p in value.EnumerateObject())
                {
                    if (!PublicFields.Contains(p.Name) || p.Value.ValueKind == JsonValueKind.Null) continue;
                    if (p.Name == "remoteUrl" && (p.Value.ValueKind != JsonValueKind.String
                        || !Uri.TryCreate(p.Value.GetString(), UriKind.Absolute, out var u)
                        || u.Scheme != "https" || u.UserInfo != "" || u.Query != "" || u.Fragment != "")) continue;
                    writer.WritePropertyName(p.Name);
                    WritePublic(writer, p.Value, key);
                }
                writer.WriteEndObject();
                break;
            case JsonValueKind.String when value.GetString()!.Contains(key, StringComparison.OrdinalIgnoreCase):
                writer.WriteStringValue("");
                break;
            default: value.WriteTo(writer); break;
        }
    }
}
