<p align="center">
  <img src="packaging/linux/icons/kattri.svg" width="88" height="88" alt="Jetfin logo">
</p>

<h1 align="center">Jetfin</h1>

<p align="center">
  <strong>Native Rust desktop &amp; TV client for Jellyfin.</strong><br>
  Zero WebView. Hardware-accelerated <code>libmpv</code> playback. Built for speed.
</p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/actions/workflows/rust-client-ci.yml"><img src="https://github.com/Archerkattri/jetfin/actions/workflows/rust-client-ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/latest"><img src="https://img.shields.io/github/v/release/Archerkattri/jetfin?label=stable&color=2ea043" alt="Stable release"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/tag/v1.0.16-dev.2"><img src="https://img.shields.io/github/v/release/Archerkattri/jetfin?include_prereleases&label=dev%2Fnightly&color=d97706" alt="Dev / Nightly pre-release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="License: GPL-3.0-only"></a>
</p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-x64.msi"><img src="https://img.shields.io/badge/Windows-x64%20MSI-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Windows x64"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-macos-universal.dmg"><img src="https://img.shields.io/badge/macOS-Universal%20DMG-111111?style=for-the-badge&logo=apple&logoColor=white" alt="macOS Universal"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-linux-x64.AppImage"><img src="https://img.shields.io/badge/Linux-x64%20AppImage-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="Linux AppImage"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-arm64-v8a.apk"><img src="https://img.shields.io/badge/Android%20TV-ARM64%20APK-3DDC84?style=for-the-badge&logo=android&logoColor=black" alt="Android TV ARM64 APK"></a>
</p>

<p align="center">
  <a href="#install">Stable</a>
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
  <strong>Latest stable:</strong> <a href="https://github.com/Archerkattri/jetfin/releases/tag/v1.0.15"><code>v1.0.15</code></a> (Surprise Me, cast details, lower Linux/macOS sign-in memory) &middot;
  <strong>Dev / Nightly:</strong> <a href="https://github.com/Archerkattri/jetfin/releases/tag/v1.0.16-dev.2"><code>v1.0.16-dev.2</code></a> (release channels, instant Resume, fullscreen restore, 115 locales)
</p>

---

<a id="showcase"></a>
## Jetfin in 80 Seconds

[Watch the showcase](assets/benchmark/jetfin-showcase.mp4?raw=true) &mdash; search, Surprise Me, Watch Together, and player controls in Jetfin's native UI (fictional library). Benchmarks start at `1:00` (launch), `1:05` (idle memory), and `1:10` (December Windows comparison).

## Highlights

| | |
| --- | --- |
| **Pure native Rust** | Built with `egui` + OpenGL. No Electron, no Chromium, no WebView. |
| **`libmpv` playback** | Hardware decoding, track memory, subtitle styling, intro/credit skip, and a loopback relay that keeps your Jellyfin token out of `libmpv`. |
| **Synced ambient UI** | Hero and ambient glow rotate in lockstep and follow hover or D-pad focus across browse rows. |
| **Full Jellyfin suite** | Movies, Series, Music queue, Collections, Playlists, Live TV guide, Watch Together (SyncPlay), Devices, Requests &amp; Manage, Downloads, and Search. |
| **Desktop &amp; 10-foot TV** | Standard, Large, and TV scale with keyboard, mouse, and gamepad/D-pad controls plus Light, Dark, Warm Dark, and custom themes. |
| **Security first** | Zeroized secrets, redacted logs, remote plain HTTP refused unless opted in, OS credential store. |

---

<a id="tour"></a>
## Screenshot Tour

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

### Package Managers

```powershell
# Windows — Scoop (x64 & ARM64, v1.0.15)
scoop bucket add jetfin https://github.com/Archerkattri/scoop-jetfin
scoop install jetfin/jetfin

# Windows — Chocolatey (v1.0.14 approved; v1.0.15 pending moderation)
choco install jetfin
```

```sh
# macOS — Homebrew Cask (Universal, v1.0.15)
brew install --cask archerkattri/jetfin/jetfin
```

### Stable Downloads (`v1.0.15`)

Every download includes a `.sha256` sidecar. Windows MSIs are **unsigned** (SmartScreen warning expected); macOS DMGs are **ad-hoc signed** (not notarized).

| Platform | Downloads |
| --- | --- |
| **Windows x64** | [MSI](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-x64.msi) &middot; [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-x64-portable.zip) |
| **Windows ARM64** | [MSI](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-arm64.msi) &middot; [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-arm64-portable.zip) |
| **Windows Universal** | [MSI (x64 + ARM64)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-universal.msi) |
| **macOS Universal** | [DMG](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-macos-universal.dmg) &middot; [PKG](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15.pkg) |
| **Linux x64** | [AppImage](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-linux-x64.AppImage) &middot; [.deb](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri_1.0.15-1_amd64.deb) &middot; [.rpm](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-1.x86_64.rpm) &middot; [Flatpak](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-linux-x64.flatpak) &middot; [.run](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-linux.run) |
| **Android TV / Fire OS** | [ARM64 APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-arm64-v8a.apk) ([SHA-256](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-arm64-v8a.apk.sha256)) &middot; [Universal APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-universal.apk) ([SHA-256](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-universal.apk.sha256)) |

> **Updating from 1.0.12 or 1.0.13?** Install `1.0.15` once to restore in-app updates (**Update now** banner or **Settings → General / About → Updates**), or run:
> ```powershell
> Invoke-WebRequest -Uri "https://raw.githubusercontent.com/Archerkattri/jetfin/rust-main/scripts/update-jetfin.ps1" -OutFile "$env:TEMP\update-jetfin.ps1"
> powershell -ExecutionPolicy Bypass -File "$env:TEMP\update-jetfin.ps1"
> ```

<a id="nightly"></a>
### Dev / Nightly Downloads (`v1.0.16-dev.2`, pre-release)

Stable is the default channel and never offers pre-releases automatically. To test early builds, switch **Settings → General → Updates → Release channel** to **Dev / Nightly**, pass `-Channel nightly` to `scripts/update-jetfin.ps1`, or download from the [latest pre-release page](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.16-dev.2).

| Platform | Pre-release Builds |
| --- | --- |
| **All pre-releases** | [GitHub Pre-release `v1.0.16-dev.2`](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.16-dev.2) *(installers attached after CI builds finish)* |
| **Windows (CLI updater)** | `powershell -ExecutionPolicy Bypass -File "$env:TEMP\update-jetfin.ps1" -Channel nightly` |
| **Android TV / Fire OS** | Stable-only for owner-signed production APKs; see [packaging/android-tv/README.md](packaging/android-tv/README.md) |

<a id="channels"></a>
### Stores &amp; Availability

*Checked Dec 30, 2026.* [GitHub Releases](https://github.com/Archerkattri/jetfin/releases/latest) is the canonical source for stable downloads and checksums.

| Channel | Status |
| --- | --- |
| [Scoop](https://github.com/Archerkattri/scoop-jetfin) (Windows x64 &amp; ARM64) | **Available** (`1.0.15`) |
| [Homebrew](https://github.com/Archerkattri/homebrew-jetfin) (macOS Universal) | **Available** (`1.0.15`) |
| [Chocolatey](https://community.chocolatey.org/packages/jetfin) (Windows x64 &amp; ARM64) | **Available** (`1.0.14` approved; [`1.0.15`](https://community.chocolatey.org/packages/jetfin/1.0.15) submitted, pending moderation) |
| [AppImageHub](https://appimage.github.io/Jetfin/) (Linux x64) | **Listed** (links to GitHub AppImage) |
| Flatpak (Linux x64) | **Direct download** (`flatpak install --user ./kattri-1.0.15-linux-x64.flatpak`); no Flathub listing |
| Android TV / Fire OS | **Direct download** or **Obtainium** (`^Jetfin-TV-[0-9.]+-arm64-v8a\.apk$` / `universal`) |
| [WinGet](https://github.com/microsoft/winget-pkgs/pull/520367) (Windows) | **PR open** (`Archerkattri.Jetfin` `1.0.15`) |
| [IzzyOnDroid](https://codeberg.org/IzzyOnDroid/repodata/issues/1254) (Android TV) | **Inclusion request open** |
| [Amazon Appstore](packaging/android-tv/DISTRIBUTION.md) (Fire TV) | **In review** (public availability unconfirmed) |
| [AUR](packaging/stores/aur/PKGBUILD) · [Snap](packaging/snap/README.md) · [Nix](packaging/stores/nix/README.md) · [F-Droid](packaging/fdroid/README.md) | **Recipes only** (Snap/Nix checked in CI; F-Droid offline recipe WIP; no Play Store release) |

<details>
<summary>Android TV / Fire TV details &amp; checksums</summary>

Runs the shared Rust/`egui` client + `libmpv` with 10-foot zoom, on-screen TV keyboard, and D-pad navigation (API 28+, target API 34). Sideloading on Fire OS is untested on physical hardware and does not apply to Vega OS. See [packaging/android-tv/README.md](packaging/android-tv/README.md) and [DISTRIBUTION.md](packaging/android-tv/DISTRIBUTION.md).

- **ARM64 (`arm64-v8a`):** SHA-256 `3352ea9a67804c4d11b090fa49d722ef929f1386a8e2f8044631f7dce94e07b8`
- **Universal (`arm64-v8a` + `armeabi-v7a`):** SHA-256 `24d016ef0267e2d706ac33909653d31f263578ac85059db8ce88700914842e4d`

Active development covers Rust-native targets only. Roku and Samsung Tizen are [archived](archive/README.md).

</details>

---

## Build from Source

Stable `v1.0.15` was built from [`d235dd6`](https://github.com/Archerkattri/jetfin/commit/d235dd6eaf4d1f8976c5e8a221ed8dcfbc528c08) with Rust `1.99.1` (`rust-toolchain.toml`).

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
