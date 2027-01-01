<p align="center">
  <img src="packaging/linux/icons/kattri.svg" width="88" height="88" alt="Jetfin logo">
</p>

<h1 align="center">Jetfin</h1>

<p align="center">
  <strong>Native Rust desktop &amp; TV client for Jellyfin.</strong><br>
  Zero WebView. Hardware-accelerated <code>libmpv</code> playback. Built for speed.
</p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/releases"><img src="https://img.shields.io/github/downloads/Archerkattri/jetfin/total?label=GitHub%20downloads&color=2ea043" alt="Total GitHub downloads"></a>
  <a href="https://community.chocolatey.org/packages/jetfin"><img src="https://img.shields.io/chocolatey/dt/jetfin?label=Chocolatey%20downloads&color=80b5e3" alt="Total Chocolatey downloads"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/latest"><img src="https://img.shields.io/github/v/release/Archerkattri/jetfin?label=stable&color=2ea043" alt="Stable release"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/tag/v1.0.17-dev.3"><img src="https://img.shields.io/github/v/release/Archerkattri/jetfin?include_prereleases&label=dev%2Fnightly&color=d97706" alt="Dev / Nightly pre-release"></a>
</p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/JellyfinKattri-1.0.16-x64.msi"><img src="https://img.shields.io/badge/Windows-x64%20MSI-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Windows x64"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri-1.0.16-macos-universal.dmg"><img src="https://img.shields.io/badge/macOS-Universal%20DMG-111111?style=for-the-badge&logo=apple&logoColor=white" alt="macOS Universal"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri-1.0.16-linux-x64.AppImage"><img src="https://img.shields.io/badge/Linux-x64%20AppImage-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="Linux AppImage"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-arm64-v8a.apk"><img src="https://img.shields.io/badge/Android%20TV-ARM64%20APK-3DDC84?style=for-the-badge&logo=android&logoColor=black" alt="Android TV ARM64 APK"></a>
</p>

<p align="center">
  <a href="#features">Features</a>
  &middot; <a href="#install">Stable</a>
  &middot; <a href="#nightly">Dev / Nightly</a>
  &middot; <a href="#channels">Stores</a>
  &middot; <a href="#tour">Screenshots</a>
  &middot; <a href="#benchmarks">Benchmarks</a>
  &middot; <a href="#showcase">80s Showcase</a>
  &middot; <a href="https://github.com/Archerkattri/jetfin/releases">All Releases</a>
</p>

<p align="center">
  <img src="assets/screenshots/home.jpg" alt="Jetfin Home screen with rotating hero banner and synced ambient backdrop">
</p>

<p align="center">
  <strong>Latest published stable:</strong> <a href="https://github.com/Archerkattri/jetfin/releases/tag/v1.0.16"><code>v1.0.16</code></a> (dialogue search, paper dice, Requests and playback improvements) &middot;
  <strong>Latest published Dev / Nightly:</strong> <a href="https://github.com/Archerkattri/jetfin/releases/tag/v1.0.17-dev.3"><code>v1.0.17-dev.3</code></a> (TV and desktop preview with persistent video details, subtitle styles, and playback fixes)<br>
  <a href="#candidate">What changed in 1.0.16</a> &middot; <a href="#install">Download Jetfin</a>
</p>

---

<a id="showcase"></a>
## Jetfin in 80 Seconds

[Watch the 80-second showcase](assets/benchmark/jetfin-showcase.mp4?raw=true) &mdash; a tour of Jetfin 1.0.16 using a fictional library. See the paper dice at `0:16`, Requests at `0:22`, playback at `0:32`, and Light mode at `0:58`. The historical benchmarks from `1:00` measure earlier builds.

## Highlights

| | |
| --- | --- |
| **Pure native Rust** | Built with `egui` + OpenGL. Zero Electron, zero Chromium, zero Tauri, zero WebView. |
| **Cross-platform &amp; Pi** | Windows (x64 &amp; ARM64 MSI / portable ZIP), macOS Universal (DMG / PKG), Linux x64 (AppImage, `.deb`, `.rpm`, Flatpak, `.run`), **Raspberry Pi ARM64** (`.deb`, system `libmpv2`), and **signed Android TV / Fire OS APKs**. |
| **`libmpv` playback** | Hardware decoding, Picture-in-Picture, track memory, subtitle styling, intro/outro/credits skip, and a loopback relay that keeps your Jellyfin token out of `libmpv`. Jetfin 1.0.16 adds **Dialogue Search**, **Interactive Stories**, and **Anime Canon Mode**. |
| **Full Jellyfin suite** | Movies, Series, **dedicated Music library + Queue + Lyrics**, Collections, Playlists, **Live TV &amp; 24-hour guide**, **Watch Together (SyncPlay)**, Devices, **Seerr / Radarr / Sonarr Requests &amp; Manage**, Offline Downloads, and global Search. |
| **Multi-server &amp; 115 locales** | Multiple saved servers with linked-server search/handoff, profile avatars &amp; Kids Mode, and **115 interface languages** (including RTL) in 1.0.16, plus desktop copy-forward migration from legacy `Jellyfin Kattri` data directories. |
| **Desktop &amp; 10-foot TV** | Standard, Large, and TV scale with keyboard, mouse, and gamepad/D-pad controls; Light, Dark, Warm Dark, and custom theme colors with a contrast slider (custom colors under Advanced in 1.0.16). |
| **Easy installs &amp; security** | [GitHub Releases](#install) provides 1.0.16. [Package managers](#channels) may carry an earlier version. Updates use SHA-256 checksums. Credentials stay in the OS credential store and logs redact secrets. |

---

<a id="features"></a>
## Feature &amp; Platform Matrix

This table covers 1.0.16. Preview features may have platform or hardware limitations.

| Capability | Status | Notes |
| --- | --- | --- |
| **Zero WebView / pure Rust** | Supported | `egui` + OpenGL UI, runtime `libmpv` playback (no Electron, Chromium, or Tauri). |
| **Windows (x64 &amp; ARM64)** | Supported | MSI, portable ZIP, Scoop (`1.0.16`), Chocolatey. WinGet PR open. |
| **macOS (Universal)** | Supported | DMG, PKG, Homebrew Cask (`1.0.16`). Ad-hoc signed (not notarized). |
| **Linux (x64)** | Supported | AppImage, `.deb`, `.rpm`, Flatpak, `.run`, AppImageHub. |
| **Raspberry Pi (ARM64)** | Supported | `.deb` package using system `libmpv2`. |
| **Android TV &amp; Fire TV (Fire OS)** | Preview | Signed ARM64 &amp; Universal APKs running shared Rust/`egui` + `libmpv`. Download the [1.0.16 APKs](#install). Fire OS sideloading untested on physical hardware; Vega OS not supported. |
| **Intro / outro / credits skip** | Supported | Uses Jellyfin MediaSegments and normalized chapter titles (manual button or auto-skip); chapter matching expanded in 1.0.16. |
| **Trickplay seek previews** | Supported | Bounded 64 MiB preview cache with hover thumbnails. |
| **Dialogue search** | Available | Search loaded subtitle lines and jump straight to the timestamp. |
| **Interactive stories &amp; Anime Canon Mode** | Available | Opt-in in 1.0.16. |
| **Picture-in-Picture (PiP)** | Supported | Remembers window placement and size across sessions. |
| **Automatic refresh-rate switching** | Supported | Platform-dependent display mode matching with restore on exit (`display_switch.rs`). |
| **External players** | Supported | MPV (with IPC progress sync), VLC (resume offset), and Custom executables routed through the credential-isolated loopback relay. Jetfin 1.0.16 limits VLC install fallbacks to the VLC player selection. |
| **Hardware decoding &amp; codecs** | Hardware-dependent | Powered by `libmpv` (HEVC/4K, AV1, ASS subtitles). HDR10, Dolby Vision, TrueHD, and DTS-HD MA depend on OS, GPU, display, and audio receiver; not yet independently benchmarked across all hardware. |
| **Music library, Queue &amp; Lyrics** | Supported | Dedicated Music view, queue management, and synced/plain lyrics. |
| **Live TV &amp; 24-hour guide** | Supported | Channels, EPG grid, and stream playback. |
| **Watch Together (SyncPlay)** | Supported | Native Jellyfin SyncPlay room controls. |
| **Seerr / Radarr / Sonarr** | Supported | Built-in **Requests &amp; Manage** with Discover, Requests, Movies, Series, Calendar, Wanted, and Queue; 1.0.16 adds month navigation, unified grids, and per-tab setup prompts. |
| **Offline downloads** | Preview | Download queue and local storage wired; full end-to-end offline QA remains open. |
| **Custom themes &amp; ambient backdrop** | Supported | Dark, Warm Dark, Light, custom RGB accent overrides, contrast boost, and debounced artwork ambient backdrops. Custom accent overrides are under Advanced in 1.0.16. |
| **Multi-server &amp; failover** | Supported | Multiple saved servers with linked-server search/handoff and profile switcher. |
| **Cross-device preferences** | Supported | Syncs account display preferences through Jellyfin. |
| **Server admin &amp; Metadata Manager** | Supported | Built-in user/admin views and metadata editing for administrator accounts. |
| **Gamepad / D-pad 10-foot TV UI** | Supported | Standard, Large, and TV scale with keyboard, mouse, and controller navigation. |
| **Localization &amp; accessibility** | Supported | 115 interface locales (including RTL) and fallback fonts in 1.0.16; reduced motion, focus rings, and scalable UI. |
| **iOS / Apple TV / Tizen / webOS / Roku / Xbox** | Not supported | Native Rust targets only; Roku and Tizen prototypes are archived. |

---

<a id="tour"></a>
## Screenshot Tour

Screenshots are captured from Jetfin 1.0.16 against the fictional showcase library.

### Browse &amp; Discover

| Movies Library | Series |
| --- | --- |
| ![Movies library](assets/screenshots/library.jpg) | ![Series library](assets/screenshots/series.jpg) |

| Music | Collections |
| --- | --- |
| ![Music library](assets/screenshots/music.jpg) | ![Collections library](assets/screenshots/collections.jpg) |

| Details | Search |
| --- | --- |
| ![Item details](assets/screenshots/detail.jpg) | ![Search](assets/screenshots/search.jpg) |

### More Destinations

| Playlists | Live TV &amp; Guide |
| --- | --- |
| ![Playlists](assets/screenshots/playlists.jpg) | ![Live TV guide](assets/screenshots/live-tv.jpg) |

| Watch Together | Devices |
| --- | --- |
| ![Watch Together](assets/screenshots/syncplay.jpg) | ![Devices](assets/screenshots/devices.jpg) |

| Downloads | Requests &amp; Manage |
| --- | --- |
| ![Downloads](assets/screenshots/downloads.jpg) | ![Requests and Manage](assets/screenshots/requests.jpg) |

### Playback &amp; 10-Foot TV Mode

| Video Player | TV Mode Home |
| --- | --- |
| ![Video player](assets/screenshots/player.jpg) | ![TV Mode Home](assets/screenshots/tv-home.jpg) |

### Settings &amp; Themes

| General Settings | Playback Settings |
| --- | --- |
| ![General settings](assets/screenshots/settings.jpg) | ![Playback settings](assets/screenshots/settings-playback.jpg) |

| Audio | Subtitles |
| --- | --- |
| ![Audio settings](assets/screenshots/settings-audio.jpg) | ![Subtitle settings](assets/screenshots/settings-subtitles.jpg) |

| Video | Input &amp; Gamepad |
| --- | --- |
| ![Video settings](assets/screenshots/settings-video.jpg) | ![Input settings](assets/screenshots/settings-input.jpg) |

| Light Theme | Warm Dark Theme |
| --- | --- |
| ![Light theme](assets/screenshots/home-light.jpg) | ![Warm Dark theme](assets/screenshots/home-warm.jpg) |

---

<a id="benchmarks"></a>
## Benchmarks

[![Launch and memory comparisons against Jellyfin Desktop and Jellyfin Media Player](assets/benchmark/jetfin-vs-desktop.gif)](assets/benchmark/jetfin-vs-desktop.mp4)

**Windows x64 · Dec 27, 2026** (first window &amp; idle memory; not media start time; 5 runs after 1 warmup, 50 ms polling; Jetfin `0f58e00f` isolated profiles, Jellyfin Desktop `980c376c` reported video init warnings):

| Metric | Jetfin | Jellyfin Desktop |
| --- | ---: | ---: |
| First window handle | **77.8 ms** | 2,224.3 ms |
| Working set (after 20 s) | **118.0 MiB** | 342.5 MiB |
| Private memory (after 20 s) | **90.8 MiB** | 289.2 MiB |

<details>
<summary>More benchmarks (Nov 2026 cross-platform, 1.0.15 sign-in, micro-benchmarks)</summary>

**Nov 2026 cross-platform** (5 runs after 1 warmup; pre-1.0.15; Windows/Linux vs. Jellyfin Desktop 2.0.0-dev, macOS vs. Jellyfin Media Player 1.12.0 with a different readiness signal):

| Platform | Metric | Jetfin | Official Jellyfin |
| --- | --- | ---: | ---: |
| **Windows x64** | Launch / Idle WS · Private | **57.4 ms** (`1` proc) / **238.4 · 214.6 MiB** | 5,418.5 ms (`2` procs) / 440.2 · 364.9 MiB |
| **Linux x64** | Launch / Idle RSS | **39.2 ms** (`1` proc) / **230.3 MiB** | 577.5 ms (`8` procs) / 641.7 MiB |
| **macOS ARM64** | Launch / Idle RSS | **73.5 ms** (`1` proc) / **63.9 MiB** | 721.2 ms (`2` procs) / 206.0 MiB |

**Jetfin 1.0.15 sign-in** (Dec 28, 2026; median after 1 warmup, disposable profiles; Linux release audio off, macOS universal native Apple Silicon, Windows debug with deferred player startup &amp; overlapping packaging checks; Linux video RSS stayed ~265 MiB, 265.3 → 265.0 MiB, window 305.3 → 315.9 ms):

| Platform | Runs | First visible window | Memory at sign-in |
| --- | ---: | ---: | ---: |
| Linux x64 · RTX 4060 | 8 | 295.2 → **240.0 ms** | 244.7 → **137.6 MiB** RSS |
| macOS · Apple M3 | 5 | 180.2 → **180.3 ms** | 82.4 → **76.7 MiB** RSS |
| Windows x64 · debug | 5 | 126.2 → **128.2 ms** | 113.7 → **115.0 MiB** WS |

**Isolated operations** (allocator calls do not predict total RSS; seek preview counts retained pixels under a 64 MiB budget; 3 server samples matched across 14,080,000 pixels):

| Operation | Earlier | Later |
| --- | ---: | ---: |
| Draw Windows row (9 of 1,000 posters visible, 100 frames) | 7,065 allocs/frame | **68 allocs/frame** |
| Find artwork (9 of 1,000 loaded items, Linux, 6 pairs) | 2,077 allocs/call | **39 allocs/call** |
| Recheck unchanged equalizer settings (Linux) | 31 allocs/call | **0 allocs/call** |
| Retain 3,200×1,800 seek previews (4 sheets) | 87.89 MiB | **43.95 MiB** |

</details>

---

<a id="install"></a>
## Install

[Download the latest stable release on GitHub](https://github.com/Archerkattri/jetfin/releases/latest) or choose your [installer by platform](#stable-downloads). If your package manager shows an older version, use the matching GitHub installer.

### Package Managers

```powershell
# Windows — Scoop (x64 & ARM64, v1.0.16)
scoop bucket add jetfin https://github.com/Archerkattri/scoop-jetfin
scoop install jetfin/jetfin

# Windows — Chocolatey (x64 & ARM64)
choco install jetfin
```

```sh
# macOS — Homebrew Cask (Universal, v1.0.16)
brew install --cask archerkattri/jetfin/jetfin
```

For the development preview, use `scoop install jetfin/jetfin-dev` after adding the bucket or `brew install --cask archerkattri/jetfin/jetfin@dev`. Close stable before running the preview because they share desktop settings.

<a id="stable-downloads"></a>
### Stable Downloads (`v1.0.16`)

Every download includes a `.sha256` sidecar. Windows MSIs are **unsigned** (SmartScreen warning expected); macOS DMGs are **ad-hoc signed** (not notarized).

| Platform | Downloads |
| --- | --- |
| **Windows x64** | [MSI](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/JellyfinKattri-1.0.16-x64.msi) &middot; [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/JellyfinKattri-1.0.16-x64-portable.zip) |
| **Windows ARM64** | [MSI](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/JellyfinKattri-1.0.16-arm64.msi) &middot; [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/JellyfinKattri-1.0.16-arm64-portable.zip) |
| **Windows Universal** | [MSI (x64 + ARM64)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/JellyfinKattri-1.0.16-universal.msi) |
| **macOS Universal** | [DMG](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri-1.0.16-macos-universal.dmg) &middot; [PKG](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/JellyfinKattri-1.0.16.pkg) |
| **Linux x64** | [AppImage](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri-1.0.16-linux-x64.AppImage) &middot; [.deb](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri_1.0.16-1_amd64.deb) &middot; [.rpm](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri-1.0.16-1.x86_64.rpm) &middot; [Flatpak](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri-1.0.16-linux-x64.flatpak) &middot; [.run](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/JellyfinKattri-1.0.16-linux.run) |
| **Linux ARM64** | [Debian package](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri_1.0.16-1_arm64.deb) (requires system libmpv2) |
| **Android TV / Fire OS** | [ARM64 APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-arm64-v8a.apk) ([SHA-256](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-arm64-v8a.apk.sha256)) &middot; [Universal APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-universal.apk) ([SHA-256](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-universal.apk.sha256)) |

> **Updating from 1.0.12 or 1.0.13?** Install `1.0.16` once to restore in-app updates. Use the **Update now** banner or **Settings → About → Updates**. You can also run the updater directly.
> ```powershell
> Invoke-WebRequest -Uri "https://raw.githubusercontent.com/Archerkattri/jetfin/rust-main/scripts/update-jetfin.ps1" -OutFile "$env:TEMP\update-jetfin.ps1"
> powershell -ExecutionPolicy Bypass -File "$env:TEMP\update-jetfin.ps1"
> ```
>
<a id="candidate"></a>
### What changed in 1.0.16

[Read the release notes](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.16) or [browse the full changelog](CHANGELOG.md).

- **Home** rolls a pair of paper dice for Surprise Me and reveals a widescreen pick. Reduced motion skips the roll.
- **Playback** remembers short previews during the session. Search subtitle dialogue to jump back to a line, or use chapter markers to skip credits.
- **Requests & Manage** fits posters to the window, expands seasons in place, and lets you browse the Calendar by month and day.
- **Settings** keeps navigation visible as you scroll. Open **About** for release channels, or switch to **Advanced** for diagnostics and custom colors.

On Windows, switching to an older Stable MSI requires a manual install. Download the installer, back up your profiles, uninstall the newer nightly, then install Stable. On first launch, Jetfin copies your settings into its new desktop folders. An older build still reads the original folders. Changes made in one folder do not sync back to the other.

Keep a copy of the previous installer and your profile backup until you have verified playback. The GitHub updater does not automatically roll back after a startup failure.

<a id="nightly"></a>
### Dev / Nightly Downloads

**1.0.17-dev.3** adds compact video quality on Home cards, full video and audio formats on Details, per-title subtitle styles, library paging, and the Android TV playback fixes. [Downloads](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.17-dev.3) include the signed TV preview APKs, desktop packages, portable Windows builds, and SHA-256 checksums. The [signed TV preview](packaging/android-tv/README.md#signed-tv-previews) installs alongside stable as **Jetfin Preview** with separate app data. [Stable 1.0.16](#install) remains the recommended release.

Enter a server name or IP address to try the standard HTTPS and HTTP ports. Use `https://` for an encrypted connection with no HTTP fallback. Plain HTTP sends credentials and traffic without encryption.

Jellyfin administrators can configure Sonarr and Radarr once with the optional [Jetfin Services plugin](plugins/Jetfin.Services/README.md). Local connections still work without the plugin.

Stable is the default. Choose a release channel in **Settings > About > Updates**. On Windows, add `-Channel nightly` to the updater command above. The [signed Android TV and Fire OS preview](packaging/android-tv/README.md#signed-tv-previews) installs alongside stable as **Jetfin Preview**.

<a id="channels"></a>
### Stores &amp; Availability

*Checked Jan 1, 2027.* [GitHub Releases](https://github.com/Archerkattri/jetfin/releases/latest) is the canonical source for stable downloads and checksums.

| Channel | Status |
| --- | --- |
| [Scoop](https://github.com/Archerkattri/scoop-jetfin) (Windows x64 &amp; ARM64) | **Available** (`1.0.16`) |
| [Homebrew](https://github.com/Archerkattri/homebrew-jetfin) (macOS Universal) | **Available** (`1.0.16`) |
| [Chocolatey](https://community.chocolatey.org/packages/jetfin) (Windows x64 &amp; ARM64) | **Approved** ([`1.0.15`](https://community.chocolatey.org/packages/jetfin/1.0.15)) · `1.0.16` submitted |
| [AppImageHub](https://appimage.github.io/Jetfin/) (Linux x64) | **Listed** (links to GitHub AppImage) |
| Flatpak (Linux x64) | **Direct download** (`flatpak install --user ./kattri-1.0.16-linux-x64.flatpak`); no Flathub listing |
| Android TV / Fire OS | [ARM64 APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-arm64-v8a.apk) · [Universal APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-universal.apk) · **Obtainium** (`^Jetfin-TV-[0-9.]+-arm64-v8a\.apk$` / `universal`) |
| [WinGet](https://github.com/microsoft/winget-pkgs/pull/520367) (Windows) | **PR open** (`Archerkattri.Jetfin` `1.0.16`) |
| [AUR](packaging/stores/aur/PKGBUILD) · [Snap](packaging/snap/README.md) · [Nix](packaging/stores/nix/README.md) · [F-Droid](packaging/fdroid/README.md) | **Recipes only** (Snap/Nix checked in CI; F-Droid offline recipe WIP; no Play Store release) |

The direct downloads above come from GitHub Releases. Store versions are listed separately.

<details>
<summary>Android TV / Fire TV details &amp; checksums</summary>

Runs the shared Rust/`egui` client + `libmpv` with 10-foot zoom, on-screen TV keyboard, and D-pad navigation (API 28+, target API 34). Choose the [universal APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-universal.apk) for a 32-bit Fire TV or if you are unsure of the device architecture. Sideloading on Fire OS is untested on physical hardware and does not apply to Vega OS. See [packaging/android-tv/README.md](packaging/android-tv/README.md) and [DISTRIBUTION.md](packaging/android-tv/DISTRIBUTION.md).

- **ARM64 (`arm64-v8a`):** SHA-256 `1ae276052da97a48d86f36f1c30bdf2ee247af2b88e180f10091d37fcd2963cc`
- **Universal (`arm64-v8a` + `armeabi-v7a`):** SHA-256 `491440b46cc1e6208cb5f1649271fef589e0cad527d5568f0fcc87c5f4146e9e`

Active development covers Rust-native targets only. Roku and Samsung Tizen are [archived](archive/README.md).

</details>

---

## Build from Source

Stable `v1.0.16` was built from [`2b0811d`](https://github.com/Archerkattri/jetfin/commit/2b0811d0f8027184960431fd8c696679347b744e) with Rust `1.99.1` (`rust-toolchain.toml`).

```sh
cargo test --workspace --locked
cargo run -p egui-gl-host-proof --bin jellyfin-kattri
```

For quick iteration, run `python scripts/test_changed.py` (`--dry-run` to preview, `--base origin/rust-main` for branch diffs); keep the full workspace gate before merging.

---

## Artwork Attribution &amp; License

Screenshots use a disposable local showcase server with CC-BY / Public Domain films (no private server data):
*Sintel*, *Cosmos Laundromat*, *Tears of Steel*, *Big Buck Bunny*, *Spring*, *Sprite Fright* (&copy; Blender Foundation / Blender Studio, CC-BY);
*Metropolis* (1927), *Night of the Living Dead* (1968), *The General* (1926), *Nosferatu* (1922), *Charade* (1963) (Public Domain).

[Privacy Policy](PRIVACY.md) &middot; [Security Policy](SECURITY.md) &middot; `GPL-3.0-only` ([LICENSE](LICENSE), [NOTICE](NOTICE)). Independent client, not affiliated with the Jellyfin project.
