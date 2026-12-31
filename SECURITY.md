# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| `1.0.15` (latest published stable) | Yes |
| `1.0.16` (release candidate) | Not yet published &mdash; pending QA |
| `< 1.0.15` | No &mdash; please upgrade |

`1.0.16-dev.3` remains the latest published Dev / Nightly pre-release.

## Reporting a Vulnerability

Please report security vulnerabilities privately using GitHub Security Advisories:

- <https://github.com/Archerkattri/jetfin/security/advisories/new>

Do **not** post vulnerabilities, server credentials, access tokens, API keys, or authenticated URLs in public GitHub issues.

When reporting, include:
1. Jetfin version, OS/platform, and package type (MSI, portable ZIP, DMG, AppImage, deb/rpm, Flatpak, or APK).
2. A concise description of the issue and potential impact.
3. Minimal reproduction steps (using disposable data or loopback fixtures where possible).

## Security Architecture Summary

- **Loopback Relay Isolation:** `libmpv` never receives Jellyfin credentials, API keys, or upstream `Authorization` headers. `jellyfin-playback-relay` binds to `127.0.0.1`, generates a random 32-byte per-session capability token, binds requests to the expected origin, and caps relayed HLS manifests at 2 MiB and 32,768 lines.
- **Zeroized Secrets & Redacted Diagnostics:** Passwords, access tokens, and integration API keys are stored in `Zeroizing<...>` buffers with redacted `Debug` implementations. Desktop session tokens use the OS credential store via `keyring-core` (Windows Credential Manager, macOS Keychain, Linux Secret Service) with no plaintext file fallback.
- **TLS by Default:** Plain HTTP requests to non-loopback hosts are refused unless explicitly opted in via `ClientConfig::with_insecure_remote_http`.
- **Bounded External Inputs:** Image downloads, image decoding, and relay manifests enforce explicit size limits.
- **Release Checksums & Signing Status:** Every GitHub Release publishes `.sha256` sidecar digests for all packages, and the updater verifies release checksums.
  - **Windows MSIs:** currently **unsigned**.
  - **macOS DMG:** currently **ad-hoc signed** (not Apple-notarized).
  - **Android TV APK (`org.jetfin.tv`):** owner-signed APK (v3 signature).

Always verify downloaded packages against the `.sha256` sidecar files published on the [GitHub Releases](https://github.com/Archerkattri/jetfin/releases) page.
