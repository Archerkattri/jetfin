# Privacy Policy

Effective date: December 31, 2026

Jetfin is an open-source, self-hosted media client for Jellyfin (`GPL-3.0-only`). Jetfin has **no developer-operated backend**, **no analytics**, **no telemetry**, **no crash reporting service**, and **no advertising SDKs**.

## Information Jetfin Handles

### 1. Your Jellyfin Server
When you sign in, Jetfin connects **directly** to the Jellyfin server URL you enter:
- **Authentication:** Your username and password are sent only to your Jellyfin server (`POST /Users/AuthenticateByName`) to obtain a session access token. Jetfin does not store your password.
- **Device Identifier & Metadata:** Jetfin sends a client name, device name, app version, and a locally generated device identifier (`DeviceId`) in the MediaBrowser `Authorization` header so your Jellyfin server can identify and manage the session.
- **Library, Search & Playback Activity:** Search queries, browsing requests, and playback state reports (start, progress, stop, track selection) are sent directly to your configured Jellyfin server (`Sessions/Playing`, `Sessions/Playing/Progress`, `Sessions/Playing/Stopped`) to support Continue Watching, watched status, and session management.

### 2. Optional User-Configured Services
If you explicitly configure external integrations in **Requests & Manage**, Jetfin connects directly to the server URLs you provide:
- **Seerr, Radarr, Sonarr, or Stream Add-ons:** Requests and API keys are sent only to those user-configured endpoints. API keys are held in zeroizing memory and redacted from logs and error messages.

### 3. Optional BitTorrent P2P Streaming
If you explicitly start playback of a magnet URI or torrent stream, the embedded peer-to-peer engine (`librqbit`) connects directly to BitTorrent peers to fetch media segments:
- Peers in the swarm can see your device's IP address (standard BitTorrent protocol behavior).
- Temporary stream buffers are written to the local temporary cache directory (`jetfin-torrent-stream`).

## On-Device Storage & Credentials
- **Desktop Credentials:** On Windows (Credential Manager), macOS (Keychain), and Linux (Secret Service), session tokens are stored in the operating system's credential store. If no OS credential store is available, tokens remain in memory only; Jetfin never falls back to plaintext token files.
- **Android TV Preview:** Session tokens are currently kept in memory only and cleared when the app restarts.
- **Settings, Caches & Downloads:** Application settings, artwork caches, optional offline downloads, and redacted logs are stored locally inside private OS application directories (for example, `~/Library/Application Support/org.Jellyfin.Kattri` and `~/Library/Caches/org.Jellyfin.Kattri` on macOS in published 1.0.15; the 1.0.16 candidate uses `~/Library/Application Support/org.Jetfin.Jetfin` and `~/Library/Caches/org.Jetfin.Jetfin`; private app storage on Android; and standard XDG/AppData folders on Linux/Windows). On desktop, the 1.0.16 candidate copies existing settings, local configuration, and local data once from the legacy `Jellyfin Kattri` directories into the new Jetfin directories; legacy files stay in place, existing destination files are not overwritten, and caches are not copied. Android private storage is unchanged.
- **No Secret Logging:** Passwords, access tokens, API keys, and upstream authenticated URLs are never intentionally written to settings files, download manifests, or logs.

## Your Controls
- Sign out inside the app to clear the active session and remove saved tokens from the OS credential store.
- Remove local settings, caches, and downloads by deleting Jetfin's application data directories or uninstalling the app.
- Because Jetfin never sends data to the developer, there is no developer-side account or database to delete.

## Contact
Questions about this policy can be raised via the public repository: <https://github.com/Archerkattri/jetfin/issues>. For security vulnerabilities, see [SECURITY.md](SECURITY.md).
