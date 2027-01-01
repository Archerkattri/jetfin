# Changelog

All notable changes to Jellyfin Kattri are recorded here. The project follows
[Semantic Versioning](https://semver.org/). Dates are release dates on GitHub.
Everything before 0.7.0 was published as a prerelease.

## 1.0.17-dev.3 - Desktop and TV preview

- Show resolution and dynamic range on Home cards, with remaining minutes under in-progress titles. Keep full video and audio details under the runtime, including before playback negotiation. Omit placeholder audio formats.
- Edit subtitle size, weight and outline in an expandable section on Details. Save a separate style for a movie or series without changing global defaults.
- Page through library grids and lists with Page Up and Page Down or the Android TV rewind and fast-forward buttons while browsing.
- Post Android playback display changes to the activity UI thread to avoid a lock conflict during playback.

## 1.0.17-dev.2 - Desktop preview

- Retry saved sign-in after transient startup failures at intervals of 2, 4 and 8 seconds. Manual input cancels the retry.
- Focus the last viewer on each server in the TV profile picker, including after sign-out.
- Use remote Play or Play/Pause on a focused media card to request playback from its saved position.
- Pause loaded on-demand playback when the Android TV surface closes. Resume active playback once the window regains focus. Live streams and pending loads stop on suspend.
- Keep the Android display awake during active playback and release it when paused.

## 1.0.17-dev.1 - 2027-01-01 UTC (development preview)

### Home and media details

- Show resolution, video codec, dynamic range and audio format when the server supplies stream details. The detail header follows the selected version.
- Reduce the delay before Home switches artwork when you settle on a card.

### Server integrations

- Add the optional [Jetfin Services plugin](plugins/Jetfin.Services/README.md) for Jellyfin administrators. Configure Sonarr and Radarr once on the server and use Requests & Manage without copying those API keys to every device. Existing local connections take priority.

### Networking and discovery

- Respond to Jellyfin's session keepalive requests so an idle remote-control connection can stay open while you browse.
- Find saved and local servers automatically in one **Available servers** list. Saved hosts are checked directly against Jellyfin's public identity endpoint while local UDP discovery runs, with no separate cross-VLAN setup section.
- Check server tries HTTPS on 443 and 8920 and HTTP on 80 and 8096 when you omit a port. Explicit HTTPS stays encrypted. A supplied port and base path are preserved, and a failed probe restores the original address.
- Allow HTTP sign-in without a checkbox, including intranet hostnames. Use an explicit `https://` address to keep credentials and traffic encrypted.

### Desktop

- Add platform-specific external player presets: MPC-HC, MPC-BE, PotPlayer, and mpv.net on Windows; IINA on macOS; Celluloid, Haruna, and SMPlayer on Linux. Presets receive only the validated loopback relay URL; custom players and presets no longer get a `--` separator unless they use mpv options.
- Add an independent Home card size slider (80% to 160%) with a reset button, stored only when non-default and applied to Home shelves.
- Handle remote session Next and Previous commands for the active matching music queue or adjacent episode, refusing commands during SyncPlay or playback start.
- Add Night sky and Copper custom theme color presets and label the row Color presets.

### Android TV

- Float the on-screen keyboard as a right-side card and keep the sign-in form in the remaining space, so the keyboard no longer covers the field or the card.
- Use native focus navigation for the saved-profile picker, restore focus after errors and list changes, and keep Done from submitting or dropping the active field unexpectedly.
- Restore D-pad navigation on offline local pages, keep focus on the seek bar while seeking, and focus the first actionable secondary subtitle when primary tracks are absent.
- Keep one focus outline on Devices, move from Refresh to the first available control, and return focus when closing a dialog.
- Show focus on item details and playlist rows. Let playback controls fade after the remote goes idle.
- Permit cleartext at Android's network-security layer so plain HTTP servers are not blocked by the packaged TLS verifier configuration.
- Keep local development APKs on a separate, debuggable `org.jetfin.tv.qa` package for the x86-64 emulator build path.

### Android preview

- Add a debug-only phone preview build flag (`--phone-preview --profile dev --signing debug`). It uses the separate app ID `org.jetfin.handheld.preview`, launcher label Jetfin Preview, its own app data, touchscreen required and Leanback optional, native pixel density, desktop mode with the TV keyboard overlay disabled, and `versionCode = baseVersionCode * 100 + devNumber`. Previews refuse non-dev versions, non-dev profiles, and non-debug signing.

### Validation status

Signed TV previews install separately as Jetfin Preview (`org.jetfin.tv.preview`). Physical Shield, Fire TV, phone and tablet testing remains open.

## 1.0.16-dev.4 - 2026-12-31 UTC (development preview)

### Networking and sign-in

- Accept a bare hostname, IP, or `host:port` in the server address field and probe HTTPS then HTTP automatically. Explicit `http://` or `https://` entries try the typed scheme first, then fall back to the other scheme when it fails and the transport policy allows it.
- Clarify the plain-HTTP opt-in: rename the checkbox to **Allow unencrypted HTTP for this server**, hide it for localhost and private IP literals that do not need it, and explain that plain HTTP to a hostname (including an intranet DNS name) is blocked until enabled.
- Reset the plain-HTTP opt-in when the address is edited so an earlier choice cannot carry over to a different server.
- Explain the plain-HTTP rejection in plain language and point to the checkbox.
- LAN discovery remains local-subnet Jellyfin UDP discovery on port 7359; servers on another VLAN still need their address entered manually.

## 1.0.16 - 2026-12-31 UTC ([release](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.16))

### Home and browsing

- Roll the paper dice in Next Up to get a widescreen Surprise Me pick. Reduced motion reveals the pick immediately. A title that leaves the visible rows can no longer be played from an old pick.
- Fit long hero titles to the available space. Limit retained hero artwork and failed requests to the current candidates.
- Browse responsive poster grids in Requests & Manage. Expand seasons without hiding later shows, move between Calendar months, and filter releases by day. A refresh no longer cancels a simultaneous torrent lookup.
- Use the keyboard to select a viewer and move between sign-in fields. Search results announce the media type once.

### Playback

- Resume short previews during the current session or choose Start over. Leaving playback restores the previous window placement and fullscreen state.
- Search loaded subtitles for a line of dialogue and jump to its timestamp. Escape closes the active search or popup before leaving playback.
- Recognize more intro and credits chapter names and use Credits media segments for the outro button.
- Try opt-in interactive stories with [example subtitles](examples/interactive/Crossroads.srt). Anime Canon Mode skips episodes explicitly tagged as filler and retains mixed canon episodes.
- Limit VLC installation fallbacks to VLC launches.

### Settings and updates

- Keep Settings navigation and the Normal / Advanced switch accessible while scrolling. Find updates under About, and advanced theme colors, diagnostics and TLS options in Advanced mode.
- Reduce glare in the Light theme and improve dialog contrast, profile icons and empty screens.
- Restore a saved Nightly channel that earlier builds placed under `[updates._unknown]`. Stable checks the latest stable release. Nightly selects the highest version among recent releases, including prereleases.
- Show checksum, download and installer progress. On Windows, a switch to an older Stable MSI requires manual removal of the newer nightly. Portable ZIPs open for manual extraction.
- Copy existing desktop settings and local data to the new Jetfin folders on first use, retaining the originals for older builds. Android storage stays unchanged.
- Record the packaged Linux ARM64 executable in release validation. Nightly AppImages no longer direct external updates to the Stable channel.

### Validation status

The two-hour packaged soak is deferred for this release. Physical Fire TV operation, HDR and Dolby Vision output, and end-to-end offline downloads remain unvalidated. Android TV remains a preview.

## 1.0.15 - 2026-12-29 UTC ([release](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.15))

### Browsing and playback

- Find a movie with Surprise Me, filter by genre or runtime, and roll again without leaving the picker.
- View cast information during playback when your server provides it.
- Refresh the experimental Roku channel with episode and live channel cards. Ignore stale photo responses when switching images.

### Performance and showcase

- Defer desktop player initialization at sign-in and limit retained seek-preview textures to 64 MiB. Share decoder scheduling and image bounds checks across artwork loaders.
- Refresh the showcase and [benchmark charts](README.md#benchmarks) with dated comparisons against Jellyfin Desktop and Jellyfin Media Player. In separate December 28 paired runs, Linux sign-in RSS fell from 244.7 to 137.6 MiB and Apple M3 RSS from 82.4 to 76.7 MiB. Windows debug working set changed from 113.7 to 115.0 MiB.

### Updates and installation

- Keep installation progress visible when a second update check is requested.
- Preserve the previous macOS app bundle if the updater cannot restore it after a failed replacement.
- Move Windows upgrades inside the installer rollback transaction. Check the compiled MSI upgrade sequence and checksum before uploading artifacts.
- Embed Windows ARM64 resources when building on x64 and give universal installer components distinct identities.

### Playback and accessibility

- Register the Java VM before Android video initialization and accept the bundled ARMv7 and x86-64 player API.
- Keep text fields focused when tapping the TV keyboard.
- Update the Linux D-Bus dependency to `zbus` 5.19.1 while retaining accessibility and Secret Service integration.

## 1.0.14 - published desktop release (2026-12-26 UTC, tag `f0bf1f7`)

Changes since the published desktop `v1.0.13` tag (`3a47650`, published 2026-12-23 UTC).

### Added

- Android TV launch theme (`@style/JetfinTheme`), expanded `android:configChanges`, updated packaging metadata and Fastlane changelog (`1000013.txt`), and Android TV build verification tests.
- Android 12+ `NotoNaskhArabic-Regular.ttf` fallback font candidate in `proofs/egui-client/src/theme.rs` so Arabic titles render on API 36 Android TV images.
- Roku SceneGraph channel updates (paused; kept local and uncommitted): Jetfin Dark visual polish, rounded capsule pills, Live TV/DVR, Devices/Play On, People, Playlists, Display/Playback settings, and read-only admin Dashboard.

### Security

- Redacted nested `Debug` output on `StreamAddonProxyHeaders` and `StreamAddonBehaviorHints` (`crates/jellyfin-api/src/stream_addon.rs`) so proxy header secrets and filenames cannot leak through debug formatting.
- Stored `StreamAddonStream.url`, `info_hash`, and `StreamAddonProxyHeaders` request/response values in `Zeroizing<String>` and threaded zeroizing storage through `ExternalStreamLaunch`, `WorkerCommand::StartExternalStream`, and `PlaybackSourceRequest::from_external_zeroizing`.

### Fixed

- Separated external-source relay startup (`jellyfin_playback_relay::start_external_relay`) from Jellyfin's authenticated `start_relay` path (`crates/playback-relay/src/lib.rs`, `proofs/egui-client/src/worker.rs`) so headerless/User-Agent-only external and embedded torrent streams open while authenticated Jellyfin playback still requires `Authorization`. Added a real loopback byte-range (`206 Partial Content`) and `Authorization`-stripping regression test.
- Explicit multi-file torrent episode selection: `choose_video_file` (`crates/kattri-torrent-stream/src/lib.rs`) fails closed on invalid indices and ambiguous multi-file torrents (`FileSelectionRequired`) instead of silently picking the largest video; the Requests stream picker adds an optional file-index field, removes the stale `"Requires local torrent helper"` label for addon torrent streams, and passes `file_idx` end-to-end.
- Linux updater fallback asset matching (`proofs/egui-client/src/worker/release_check.rs`) now recognizes the published `_amd64.deb` / `.x86_64.rpm` (and `_arm64.deb` / `.aarch64.rpm`) filename patterns alongside the existing hyphenated patterns.
- Reduced Home hero rotation progress redraw frequency (`ROTATION_PROGRESS_REDRAW`: 250 ms → 1000 ms in `proofs/egui-client/src/ui/hero.rs`) and skipped `painter.clear` / `painter.paint_and_update_textures` in `proofs/egui-gl-host/src/host.rs` when a frame is neither presented, updating textures, nor capturing a screenshot.
- Android TV fixed 10-foot TV mode: `toggle_tv_mode` keeps TV mode active on Android and hides the desktop-mode toggle in the profile menu.
- Android TV Connect vertical form focus traversal (`input_with_form_mode` in `proofs/egui-gl-host/src/tv_keyboard.rs`), with a regression test covering the saved-server Connect layout (top-bar `Downloads`, saved server button, URL editor, optional HTTP checkbox, `Check server`, `Quit`, and `Select` opening the TV keyboard).
- Android TV on-screen keyboard dock height and bottom overscan reservation (`proofs/egui-gl-host/src/tv_keyboard.rs`), with a regression test covering 1280x720, 1280x640, and 960x360 TV layouts.
- Regenerated `NOTICE` and `THIRD_PARTY_LICENSES.md` from `Cargo.lock` (722 external crates) via `scripts/update_notices.py`, and gated `packaging/android-tv/build.py` and `packaging/android-tv/test_build.py` on notice freshness.
- X11 shutdown texture-delta panic fix (`finish_without_painter` in `proofs/egui-gl-host/src/host.rs`) discarding unapplied `epaint` texture deltas when a queued redraw runs after painter teardown, with a regression test.
- Cleared all four Android-target-only compiler warnings (`unused_imports` / `dead_code`) in `settings_media.rs`, `release_check.rs`, and `report_handoff.rs`.
- Reconciled `README.md` direct download links to the published `v1.0.13` desktop release assets (omitting the unpublished macOS `.pkg` and preview Android APK) and staged Fastlane changelog `1000014.txt`.

### Not yet provisioned or validated

- Workspace version bumped to **`1.0.14`** (`Cargo.toml`, `Cargo.lock`, and local `packaging/roku/manifest`).
- Physical Android TV, Fire TV, and Roku hardware, audible playback, and real-server write workflows remain unvalidated.
- Fresh idle-CPU re-measurement on Linux software GL (comparing `present` paint guard + 1000 ms redraw interval), Windows first-frame latency/presentation and packaged isolated memory soak, Android TV idle-emulator playback seek/stop/resume (`DEVICE_IN_USE` held by another session during this audit), and macOS interactive playback check remain pending.

## 1.0.13 - published desktop release (2026-12-23 UTC, tag `3a47650`)

Desktop release published on GitHub (`v1.0.13`, 23 assets, no Android APK). Historical unreleased notes from 2026-12-17 follow below for provenance.

## 1.0.12 - unreleased hardening (2026-12-17)

### Added

- Android TV / Fire TV preview packaging: owner-signed ARM64 release APK path (`--signing release` with an external keystore, expected-certificate check, and monotonic SemVer `versionCode`), Fastlane metadata and 1.0.12 changelog, `.github/workflows/release-android-tv.yml` APK/checksum publication configuration, and a distribution/signing/store-feasibility runbook. No owner signing key or store submission exists, and no APK has been published. An API 36 x86-64 Android TV emulator with ARM64 translation installed and launched the final debug APK and exercised local-mock sign-in, Home, search text/caret editing, episode details, and Back; playback and hardware remote-only focus remain unvalidated. Fire OS 7/8/14 ARM64 devices are eligible on paper; Fire OS 16 (target API 36), 32-bit Fire TV hardware, and Vega OS are unsupported.
- Roku sideload package version 1.0.12: manifest `build_version=12` is now checked against the workspace `Cargo.toml` version by the packaging script, and the deterministic ZIP is `packaging/roku/dist/jetfin-roku-1.0.12.zip`. No physical-device, developer-signing, or store validation exists.
- Samsung Tizen TV feasibility runbook and unsigned `.wgt` packaging probe under `packaging/tizen-tv/`. Retail Tizen accepts only Web (`.wgt`) or .NET (`.tpk`) apps, so the native Rust/egui client cannot be shipped unchanged; a genuine client requires an explicit architecture decision.

### Security

- Explicit Sign out and Disconnect now clear saved OS-store tokens; remote thumbnail fetches use a DNS-validated, pinned, credential-free HTTP client; private CA and mTLS identities now reach the session WebSocket and playback relay; unsafe remote provider redirects and unspecified-IP targets are refused.
- Roku source no longer persists access tokens, rejects unsafe plain HTTP hosts, fetches artwork through authenticated tasks, and validates the sideload package more strictly.

### Fixed

- Playback: resumed start fallback when duration settles before file load, proxy-bypass environment setup on single-threaded desktop startup (preserving non-UTF-8 exclusions; Android startup no longer mutates the process environment from its JVM-hosted entry point), non-selected external subtitles, quality-switch reporting and recovery state, remembered audio/subtitle selections, burn-in subtitle memory, subtitle task cleanup, audio-filter deduplication, display-mode restore, fullscreen/PiP window geometry with rapid PiP toggle coalescing, relay acceptance of server-required `Accept-Encoding: identity`, and input-map consistency.
- SyncPlay: participant updates, paused-group playback, membership reconciliation, reconnect recovery, stale clock/sample expiry, stale group-list protection, and future command scheduling.
- Downloads, profiles and settings: capped-206 continuation, restored queued/needs-auth resume, truncated-temp fail-closed behavior, orphan temp sweeps, cross-instance downloads lock, profile delete/create crash journals, and non-blocking settings writer failure/timeout recovery.
- UI and performance: virtualized playlist lists, cached custom-theme palettes, bounded visible-artwork protection, requested-key-only artwork scans, selectable Light theme with softened tinted surfaces and a longer hero fade with readable carousel dots, accessible hero dots and focus rings, lazy-loaded CJK fallback fonts, Android TV on-screen keyboard space reservation with newest-character field preview and Done submission, and a bounded synthetic navigation/render regression budget. A worker-event repaint guard stops idle frame-rate redraws when the worker mailbox is empty (added regression test; Windows idle CPU fell from 0.203 to 0.094 s per 3 s first-window and 0.242 to 0.070 s late-window in the final randomized 10-pair UI set, 8/10 and 10/10 pairs lower). In the final Windows sets, idle working set/private memory were 9/10 pairs lower with differing default window geometry (not geometry-controlled); matched-geometry playback CPU/seek were inconclusive, not parity (5 pairs; CPU CI upper +0.703 s vs the 0.15 s margin, seek upper +86.6 ms vs 50 ms); clean-profile sign-in memory/CPU was 5-pair supporting evidence only (memory at best practical non-inferiority inside 4 MiB; CPU quantized to one 15.6 ms tick; geometry not recorded); default-geometry playback CPU was inconclusive (CI -0.609 to +0.265 s per 10 s, upper above the 0.15 s margin) while its working-set/private memory was practically non-inferior (upper bounds +0.40/+0.80 MiB inside the 4 MiB margin, CIs crossing zero); startup peak WS and session peak private were confirmed small increases beyond the 4 MiB margin, session peak WS a confirmed small increase within it, and startup peak private inconclusive. Margins are the historical values; no timestamped predeclaration was retained. No metric is near its 100x target (best decision-set ratio about 3.5x, late idle CPU); no Amdahl constituent trace exists to bound the remaining distance. 1.0.12 is not claimed regression-free. The in-app Browse while watching mini-player was removed; native Picture-in-Picture remains.
- Packaging and docs: macOS `.pkg` and Linux `.run` checksum sidecars, Gatekeeper quarantine preserved, one-click installer launch/error handling, universal installer SBOM collection, same-version MSI upgrade handling, refreshed third-party notices, repository URLs, version/release documentation, and Roku sideload package validation.

### Not yet provisioned or validated

- The final 1.0.12 candidate has not been re-measured on the Linux validation host (SSH host offline); the pre-fix Linux idle RSS regression remains open. A Windows 2 h mixed-workload soak completed 53 cycles and 202 actions with 0 failures, 0 unresponsive samples, 0 diagnostic markers and a clean shutdown, but the debug host's working set/private memory trended upward over the session (final idle 414.4/473.5 MiB vs 257.2/216.3 MiB at startup; least-squares slopes +33.0/+59.2 MiB/h including warmup, +25.1/+45.4 MiB/h after the first 2 min). The release decision remains HOLD pending memory-trend investigation and a release-binary soak.
- No production Android signing key, GitHub Actions secrets, store account, AAB build, 32-bit native libmpv build, or physical Android TV/Fire TV/Roku test was provisioned. The Android emulator pass did not validate playback or remote-only D-pad focus, and physical Samsung Tizen cannot run the native egui client.

## 1.0.11 - 2026-12-13

### Changed

- The macOS bundle is now named `Jetfin.app`, and the DMG update target follows the current
  release asset.

## 1.0.10 - 2026-12-13

### Fixed

- Right-to-left track labels stay readable in left-to-right layouts, and system fallback fonts
  load for subtitle and UI text.

## 1.0.9 - 2026-12-13

### Added

- External subtitle files selected by the server are downloaded and attached to playback.
- The in-app update notification links to the platform installer for the current release.

## 1.0.8 - 2026-12-13

### Added

- Jetfin branding, the nested-fin icon, ClearLogo artwork, and the refreshed product screenshots.
- LAN and remote-server failover for saved servers.

### Changed

- Updated the client, packaging, and repository URLs for the Jetfin rename.

## 1.0.7 - 2026-12-13

### Fixed

- macOS and Linux libmpv builds enable the FFmpeg HTTP protocol and use the verified pinned
  archives.
- macOS no longer requires the Swift runtime for libmpv, and Linux packages carry the verified
  NVDEC archive and NVIDIA notices.

### Changed

- Clean-runner runtime acceptance and packaging checks were hardened.

## 1.0.6 - 2026-12-03

### Fixed

- Applied the architecture audit fixes and corrected the Latest Shows scheduler read-key collision
  and home-row focus highlight.

### Changed

- Updated `wasmtime` to 50.0.4 and `serde_json` to 1.0.157.

## 1.0.5 - 2026-12-03

### Fixed

- Home-shelf polish, quick actions, the FBO resize settle timer, bounded avatar and hero texture
  caches, credential retention, and avatar I/O and clipping fixes.

## 1.0.4 - 2026-12-02

### Added

- DirectPlay quality switching, profile sign-in polish, and refreshed UI behavior.

### Changed

- Replaced `chrono` with `jiff` and updated the Windows libmpv pin.

## 1.0.3 - 2026-12-01

Patch and parity release with DirectPlay quality switching, PGS/subtitle runtime probes, UI performance optimizations, and dependency updates.

### Added

- DirectPlay quality switching in the player bar and worker, preparing a replacement loopback relay and restoring pause/position across reloads (quality replacement is not claimed to reuse the prior relay).
- Runtime probe coverage for PGS/bitmap subtitle switching, secondary subtitle rendering, track identity, reload pause restoration, and repeated playback retention.
- Library pages and search results render poster cards with two-line titles, year, runtime and rating, matching the Home shelves. Search keeps its grouped layout and the card context menu.
- The About page reports the runtime the host actually loaded: libmpv and FFmpeg versions and the GPU identity, alongside the app version, build target, device-ID file and log folder.
- The profile menu now offers signed-in Quick Connect, a server account panel with an explicit
  save action for the Latest watched-items preference, and an administrator-only Metadata Manager.
  The manager searches and pages through items and opens the existing metadata editor.

### Fixed

- UI: Escape dismisses popups; TLS settings save correctly and expose AccessKit labels; stale shuffle
  results are discarded; Live TV pages can be retried.
- Security: update the `url` dependency to 2.5.9 for the applicable advisory; this is separate from
  updater verification or any completed update path.

### Changed

- Update notification is manual-only and reports a version from GitHub release metadata. It is not
  the signed-manifest updater and does not download or install a release.
- Updater: staged-file downloads use incremental hashing and a bounded asynchronous write queue.
  Cancellation releases the temporary file. Unix builds use `statvfs` for staging space checks;
  the probe was tested under Ubuntu on WSL, not on macOS. The desktop worker streams signed
  payloads into the local install store and verifies the staged copy before switching slots.
  The offline test covers download, apply, and rollback; production HTTPS and OS-installed
  package replacement have not been demonstrated.
- Packaging smoke and documentation contract checks were strengthened; Linux/macOS runtime execution
  remains unvalidated on this Windows host.
- Refactor: screen state lives in its own state machines with explicit transitions, the app owns
  that state instead of passing it through handlers, and an epoch boundary discards results that
  arrive after a state change. Evidence: historical `scripts/check.ps1` run passed with 3,083 tests.

### Removed

- The high-contrast appearance toggle was removed; theme presets and the interface-size setting
  cover appearance now. A settings file that still contains `general.high_contrast` keeps that key
  through a load and save, so downgrading to 1.0.1 restores the old preference.

### Not yet provisioned / validated

- No production signing key or endpoint is configured. No actual installed-package replacement has
  been validated, and no actual HTTPS transport acceptance has been completed.

## 1.0.1 - 2026-11-21

### Fixed

- Security: bump `wasmtime` to 50.0.3, which clears RUSTSEC-2026-0566 through RUSTSEC-2026-0569:
  unbounded host memory growth through empty writes to `AsyncWriteStream`, an abort in builds
  without the `threads` feature, a stale GC heap base pointer that let a Wasm guest abort the host
  process, and a panic in `Caller::get_module_export`. Evidence:
  `cargo deny check advisories` reports `advisories ok`; `scripts/check.ps1` PASS.

### Added

- A code-rendered benchmark comparison against Jellyfin Desktop in the README, with a 4K video and
  a 1080p GIF. The figures come from driving both clients against the same server and episode.
- The debug harness can dump presented frames as raw RGBA, so a capture run records the application
  correctly even when another window covers it. Debug-only, inert without `KATTRI_DEBUG_DIR`.

## 1.0.0 - 2026-11-16

First stable release. The owner redefined the launch gates for this release (ADR 0011); the
security, credential-isolation and honesty rules are unchanged, and the owner's production server
remains read-only apart from the previously authorized stream-only and test-only scope.

### Added

- Debug-only SyncPlay group diagnostics for the play action, queue updates and command send/receive.

### Fixed

- SyncPlay group commands (pause, unpause, seek) now reach the group while ordinary playback
  reporting is disabled, so stream-only validation no longer silently prevents group control.
- Starting playback from a SyncPlay queue now puts the group into a playing state with a real
  position, so a client joining later lands at the current position instead of the queue start.

### Validation

- Two-client SyncPlay drift measured over a 600 s window on the local SyncPlay simulator: median
  58 ms, p95 77 ms, max 321 ms, zero samples over the 500 ms threshold; pause/unpause/seek
  propagate; a third client joined the same group within ~125 ms
  (`docs/validation/syncplay-mock-drift-20261116.md`).
- Bounded runtime resource measurement on the reference Windows machine: launch to window 0.235 s,
  private memory median 85 MiB, no upward leak trend, zero window hangs, clean shutdown
  (`docs/validation/runtime-perf-20261116.md`).

## 0.8.0 - 2026-11-16

### Added

- Row cards expose their title, media kind and optional progress to accessibility tools, and the
  open-stream-address field has an accessible name.
- Bounded episode pages (48 per page) with Previous/Next and a paginated API fallback.
- Local video files open in the theater player surface, with startup and mid-stream source recovery
  that keeps the current playback generation.
- Acceptance helpers for a two-client SyncPlay run, a Live TV lineup preflight, and a music-queue
  smoke run against the loopback mock; release-validation runtime measurement is more robust.
- A debug-only per-client position-trace emitter writes the CSV schema the SyncPlay analyzer reads,
  so a two-client drift measurement can now be collected; the gate also parses every acceptance
  helper and checks it carries no private address.
- Upgrade-path regression tests: a 0.7.0 settings file keeps every value and unknown key, and a
  newer-schema file is refused read-only with its bytes preserved.
- Typed Dolby Vision handling policy, typed ASS/SSA subtitle override policy (authored styles are
  the default, an explicit user style still wins), and a gated disc-input detector that stays
  closed until a rights decision is recorded.
- More German pilot strings for the connect, browse, media-kind and accessibility labels.

### Changed

- Download transport enforces its own plain-HTTP policy (loopback and private networks by default,
  explicit opt-in for public HTTP) and returns typed containment errors before any rename.
- A disabled Home shelf cancels its in-flight read and rejects a late result instead of applying it.
- Debug builds can give each acceptance process its own device identity and opt into SyncPlay
  status reporting while ordinary playback reporting stays disabled.

### Fixed

- The release profile of the native host now compiles again: the playback-reporting accessor is no
  longer debug-gated even though the release player UI reads it, and the debug-only device-identity
  and SyncPlay-status helpers compile out without unused-item warnings.
- The German pilot catalog registers its expanded message set in `ids::ALL`, so the localization
  consistency tests pass.

## 0.7.0 - 2026-11-05

### Added

- Library tabs for Movies and Shows: Suggestions, and for Shows also Upcoming and
  Episodes, matching Jellyfin Web's library navigation. Suggestions and Upcoming are
  one bounded page; Episodes pages newest first.
- Download all on album pages, through the same bounded batch queue as playlists and
  multi-select.
- Per-title subtitle style overrides, so one movie or show can keep its own font,
  size, colors, outline, background and placement.
- Subtitle burn-in for server transcodes (Settings > Subtitles). Direct play and
  direct stream are not affected.
- Idle screensaver, off by default, with a configurable delay.
- Theme media: an item's server theme video or theme song can be played from its
  detail page.
- Settings keys for the features above, all additive and backward compatible.
- `CHANGELOG.md` and a source security review for 0.7.0.

### Changed

- Subtitle style changes now apply to the running player instead of only the next
  file.
- Mutual-TLS identity buffers are zeroized on drop.
- Download requests bypass system proxies, like the credentialed API client.
- Wasmtime trap diagnostics are redacted and bounded like guest error strings.
- Fullscreen playback hides the mouse cursor after a short idle period.

### Fixed

- Plugin guest diagnostics could quote unredacted text.

## 0.6.0 - 2026-11-02

### Added

- LAN server discovery and `jellyfin://` links on Windows, Linux and macOS.
- Administrator user listing, creation, rename and access-policy editing in the app.
- SyncPlay shared queues and native player status.
- Origin-bound custom request headers for reverse proxies.
- Optional combined Continue Watching/Next Up shelf, per-series hiding from those
  shelves, and custom accent, background and surface colors.
- Signed update manifest fetching with bounded transport.
- Batched download worker that follows the server's download permission policy.
- Playlist Download all and optional Windows-wide playback shortcuts.
- Multi-select with bulk watched, favorite, queue and download actions; `Ctrl+1`
  1:1 window sizing and `Ctrl+2` direct 2x speed.

### Changed

- Wasmtime security advisories patched.
- Plain HTTP to `.local` names refused; only `.localhost` and literal loopback or
  private addresses are trusted.
- Playback redraw, controls and group-speed hardening.

## 0.5.1 - 2026-10-30

### Added

- SF Pro Display typeface, with Inter as the open fallback.
- Automated click-through QA (`scripts/qa_clickthrough.ps1`): every top-level page,
  every settings category, item details, the item menu, search, playback and player
  controls, with a screenshot and report per run.

## 0.5.0 - 2026-10-30

### Added

- Private CA bundles and mutual-TLS client certificates in Settings > Server.
- Window opens maximized instead of fullscreen.
- Redesigned player bar with a loop icon for A-B.

### Changed

- Bundled Inter typeface as the open fallback for the Apple TV look.

## 0.4.1 - 2026-10-30

### Added

- Red Kattri mark and wordmark in the top bar.
- Optional resume rewind before the saved playback position.

## 0.4.0 - 2026-10-30

### Added

- Sleep and display inhibition during playback (Windows first).
- Bold subtitles setting.
- Product README with screenshots, install steps and an honest status section.

## 0.3.1 - 2026-10-30

### Fixed

- Parental controls fail closed for unrated media and cover every media list.
- Expired sessions, paging, card-menu toggles, artwork, episode stills and
  neighbours recover after transient failures.
- Download progress is persisted per job after every synced chunk, so an interrupted
  transfer resumes instead of restarting, and a legal short range response continues
  with the next range.
- Provider thumbnails require public HTTPS by default; the credentialed API client
  bypasses system proxies; HLS rewriting is classified by URL and content type.
- Resize reuses the video texture instead of leaking one per frame.

## 0.2.0 - 2026-10-28

### Added

- Ambient movie and show artwork on Home and library screens with a 300 ms,
  reduced-motion-aware crossfade.
- Server artwork, a local custom JPEG/PNG backdrop, or no backdrop.
- Real-server Home, Movies and item-detail screenshots in the README.
