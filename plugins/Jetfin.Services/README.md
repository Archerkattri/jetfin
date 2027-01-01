# Jetfin Services

Optional server plugin for Jetfin 1.0.17-dev.2. Built against Jellyfin Server 12.2.0 and .NET 10. The plugin uses Jellyfin's elevated-access policy. It exposes only the Sonarr and Radarr operations used by Requests & Manage. Seerr and the stream addon remain local.

## Server setup

1. Extract the plugin ZIP into a new `Jetfin.Services` directory inside Jellyfin's plugins directory. The DLL goes directly in that directory.
2. Use the server's service manager or secret manager to supply the following environment variables to the Jellyfin process. Set only the pairs you need. Keep keys out of shell history, logs, and source control.
3. Restart Jellyfin and check its plugin list. Sign in to Jetfin as an administrator and open Requests & Manage. Leave the corresponding local service fields empty to use the server configuration.

| Service | Base URL variable | Secret variable |
| --- | --- | --- |
| Sonarr | `JETFIN_SONARR_URL` | `JETFIN_SONARR_API_KEY` |
| Radarr | `JETFIN_RADARR_URL` | `JETFIN_RADARR_API_KEY` |

Use the service root, including any reverse proxy path, without `/api/v3`, credentials, query, or fragment. For example, use `http://127.0.0.1:8989` for Sonarr on the same host, or `https://media.example.org/sonarr` for a separate host. Plain HTTP is limited to loopback. Keys must contain 16 to 128 ASCII letters or digits. Use HTTPS for Jetfin's connection to Jellyfin.

The server reads keys from its environment and sends them only to the configured upstream. Other code running as the Jellyfin process may also access its environment. Restrict plugin installation and operating system access accordingly. Rotate keys by updating the service environment and restarting Jellyfin.

## Access and limitations

Elevated users can view movies, series, calendars, missing items, queues and release metadata, change monitoring, and start movie or season searches. They cannot supply a destination, run arbitrary commands, or fetch service configuration through these routes. Download links, tracker links and local paths are excluded. Configure a direct connection for functions needing those fields. The plugin accepts four concurrent requests and responses up to 8 MiB each.

To disable the bridge remove the environment variables and restart Jellyfin. To uninstall, stop Jellyfin, remove only the Jetfin.Services plugin directory, and restart.

## Build and check

From the repository root with a .NET 10 SDK, run:

```sh
dotnet run --project plugins/Jetfin.Services.Tests -c Release
dotnet build plugins/Jetfin.Services -c Release -warnaserror
```

The test runner uses two disposable loopback servers and a test authorization policy. It does not install a plugin or contact a real media service. For a manual installation copy only `plugins/Jetfin.Services/bin/Release/net10.0/Jetfin.Services.dll` to the plugin directory.
