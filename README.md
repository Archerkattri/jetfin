<p align="center">
  <img src="packaging/linux/icons/kattri.svg" width="96" height="96" alt="Jetfin logo">
</p>

<h1 align="center">Jetfin</h1>

<p align="center">
  <strong>Native Rust desktop &amp; TV client for Jellyfin.</strong><br>
  No WebView. Hardware-accelerated <code>libmpv</code> playback.
</p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/actions/workflows/rust-client-ci.yml"><img src="https://github.com/Archerkattri/jetfin/actions/workflows/rust-client-ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/latest"><img src="https://img.shields.io/github/v/release/Archerkattri/jetfin?label=stable&color=2ea043" alt="Stable release"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases"><img src="https://img.shields.io/github/v/release/Archerkattri/jetfin?include_prereleases&label=dev%2Fnightly&color=d97706" alt="Dev / Nightly pre-release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="License: GPL-3.0-only"></a>
</p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-x64.msi"><img src="https://img.shields.io/badge/Download-Windows%20(x64)-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Windows x64"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-macos-universal.dmg"><img src="https://img.shields.io/badge/Download-macOS%20(Universal)-111111?style=for-the-badge&logo=apple&logoColor=white" alt="macOS Universal"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-linux-x64.AppImage"><img src="https://img.shields.io/badge/Download-Linux%20(AppImage)-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="Linux AppImage"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-arm64-v8a.apk"><img src="https://img.shields.io/badge/Download-Android%20TV%20(ARM64%20APK)-3DDC84?style=for-the-badge&logo=android&logoColor=black" alt="Android TV ARM64 APK"></a>
</p>

<p align="center">
  <a href="#install">All installers</a>
  &middot; <a href="#channels">Stores and availability</a>
  &middot; <a href="#tour">Screenshot tour</a>
  &middot; <a href="#benchmarks">Benchmarks</a>
  &middot; <a href="#showcase">Watch the showcase</a>
  &middot; <a href="https://github.com/Archerkattri/jetfin/releases">Releases</a>
</p>

**[Download Jetfin 1.0.15](#install)** for Windows, macOS, Linux and Android TV. [This release](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.15) adds Surprise Me, cast details during playback and lower sign-in memory use on Linux and macOS.

<p align="center">
  <img src="assets/screenshots/home.jpg" alt="Jetfin Home screen with rotating hero banner and synced ambient backdrop">
</p>

---

<a id="showcase"></a>
## Jetfin in 80 seconds

[Watch the 80-second showcase](assets/benchmark/jetfin-showcase.mp4?raw=true) for a tour of search, Surprise Me, Watch Together and player controls. The film uses Jetfin’s native interface with a fictional library. The [benchmarks](#benchmarks) start at 1:00 for launch time, 1:05 for idle memory and 1:10 for the December Windows comparison.

## Why Jetfin

| Feature | What you get |
| --- | --- |
| **Pure native UI** | Written in Rust with `egui` + OpenGL. Zero browser engine, zero Electron, zero WebView. |
| **Synced ambient backdrop** | Home hero and ambient glow rotate in lockstep, follow mouse hover and TV D-pad focus across browse rows, and stay calm on settings and utility pages. |
| **`libmpv` playback** | Hardware decoding policy, audio/subtitle track memory, subtitle styling, intro/credit skip, and a loopback relay so `libmpv` never sees your Jellyfin token. |
| **Complete Jellyfin workflow** | Home hero, Movies, Series, Music queue, Collections, Playlists, Live TV guide, Watch Together (SyncPlay), Devices, Requests &amp; Manage, offline Downloads, and Search. |
| **Desktop &amp; 10-foot TV** | Standard, Large, and TV interface sizes with full keyboard, mouse, and gamepad/D-pad navigation, plus Light, Dark, Warm Dark, and custom color themes. |
| **Security first** | Zeroized secrets, redacted logs, remote HTTP refused unless explicitly opted in, and OS-isolated credential handling. |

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

### Jetfin vs. Jellyfin Desktop

[![Animated launch and memory comparisons with Jellyfin Desktop on Windows and Linux and Jellyfin Media Player on macOS](assets/benchmark/jetfin-vs-desktop.gif)](assets/benchmark/jetfin-vs-desktop.mp4)

**Windows x64 · December 27, 2026**. These figures measure the first window and idle memory. They do not measure how long a movie takes to start.

| Metric | Jetfin test build | Jellyfin Desktop |
|---|---:|---:|
| First window handle | 77.8 ms | 2,224.3 ms |
| Working set after 20 s | 118.0 MiB | 342.5 MiB |
| Private memory after 20 s | 90.8 MiB | 289.2 MiB |

Five measured launches per client followed one warmup. The harness polled every 50 ms and sampled the process tree. The optimized Jetfin build (`0f58e00f`) used isolated profiles. Jellyfin Desktop (`980c376c`) reported video initialization warnings. These conditions limit the comparison to this run.

<details>
<summary>November 2026 cross-platform comparisons shown in the video</summary>

Five measured runs followed one warmup. Windows and Linux used Jellyfin Desktop 2.0.0-dev. macOS used Jellyfin Media Player 1.12.0 with a different readiness signal. These measurements predate 1.0.15.

| Platform | Metric | Jetfin | Official Jellyfin |
| --- | --- | ---: | ---: |
| **Windows x64** | Launch to first window | **57.4 ms** (`1` proc) | 5,418.5 ms (`2` procs) |
| **Windows x64** | Idle memory (WS / Private) | **238.4 / 214.6 MiB** | 440.2 / 364.9 MiB |
| **Linux x64** | Launch to first window | **39.2 ms** (`1` proc) | 577.5 ms (`8` procs) |
| **Linux x64** | Idle RSS | **230.3 MiB** | 641.7 MiB |
| **macOS ARM64** | Launch readiness | **73.5 ms** (`1` proc) | 721.2 ms (`2` procs) |
| **macOS ARM64** | Idle RSS | **63.9 MiB** | 206.0 MiB |

</details>

### Jetfin 1.0.15 sign-in measurements

On December 28, 2026, the Linux build opened its window **55.3 ms sooner** and used **107.1 MiB less memory** at sign-in. On the Mac, memory fell by 5.7 MiB and launch time was nearly unchanged. Windows showed no clear gain between optimization passes.

| Platform | Runs per build | First visible window, earlier → later | Memory at sign-in, earlier → later |
|---|---:|---:|---:|
| Linux x64 · RTX 4060 | 8 | 295.2 → **240.0 ms** | 244.7 → **137.6 MiB** RSS |
| macOS · Apple M3 | 5 | 180.2 → **180.3 ms** | 82.4 → **76.7 MiB** RSS |
| Windows x64 · debug | 5 | 126.2 → **128.2 ms** | 113.7 → **115.0 MiB** working set |

Each value is a median after one warmup per build with disposable profiles. Linux compared the initial and optimized release builds with audio disabled. macOS compared the previous package with the universal app running natively on Apple Silicon. Both Windows debug builds already deferred player startup. Packaging checks overlapped the first measured Windows launches.

Compare builds within each row. Window visibility can precede readiness for input. These samples predate the seek-preview cache and decoder refactor. In three separate Linux video launches per build, median RSS stayed near 265 MiB (265.3 → 265.0 MiB) and the window appeared in 305.3 → 315.9 ms.

<details>
<summary>Artwork, audio filters and seek previews</summary>

These tests isolate individual operations. Allocation counts describe calls to the allocator, so they do not predict the app's total memory use.

| Operation | Earlier | Later |
| --- | ---: | ---: |
| Draw a Windows row with 9 of 1,000 posters visible | 7,065 allocations/frame | 68 allocations/frame |
| Find artwork for 9 of 1,000 loaded items on Linux | 2,077 allocations/call | 39 allocations/call |
| Recheck unchanged equalizer settings on Linux | 31 allocations/call | 0 allocations/call |
| Keep 3,200 × 1,800 seek previews after visiting four sheets | 87.89 MiB | 43.95 MiB |

The row test used 100 measured frames after 10 warmups. The Linux release harness alternated six pairs. The preview figure counts retained pixel data only. A 64 MiB budget now fits two sheets of that size, so revisiting a distant scene may require a new fetch. Three real-server samples matched the original decoder across 14,080,000 pixels.

</details>

---

<a id="install"></a>
## Install

### Install with a package manager

**Windows (Scoop)** &mdash; dedicated bucket [`Archerkattri/scoop-jetfin`](https://github.com/Archerkattri/scoop-jetfin) (x64 &amp; ARM64):

```powershell
scoop bucket add jetfin https://github.com/Archerkattri/scoop-jetfin
scoop install jetfin/jetfin
```

**macOS (Homebrew Cask)** &mdash; dedicated tap [`Archerkattri/homebrew-jetfin`](https://github.com/Archerkattri/homebrew-jetfin) (universal):

```sh
brew install --cask archerkattri/jetfin/jetfin
```

### Direct Downloads (`v1.0.15`, latest stable release)

Each installer, APK and portable archive includes a matching `.sha256` sidecar file for verification. Windows MSIs are currently **unsigned** (SmartScreen warning expected); the macOS DMG is **ad-hoc signed** (not Apple-notarized).

> **Stable vs. Dev / Nightly release channels:**
> - **Stable** (default): tested releases published as GitHub **Latest** (for example `v1.0.15`). Stable installs never offer pre-release builds automatically.
> - **Dev / Nightly** (opt-in): early pre-release builds marked **Pre-release** on [GitHub Releases](https://github.com/Archerkattri/jetfin/releases) (for example `v1.0.16-dev.1`). Switch anytime in **Settings → General → Updates → Release channel** (`Stable` or `Dev / Nightly`), or pass `-Channel nightly` to `scripts/update-jetfin.ps1`.
>
> **Updating from 1.0.12 or 1.0.13?** Run a 1.0.15 installer once to restore in-app updates. You can then use **Update now** in the banner or check for updates under **Settings → General → Updates** or **Settings → About → Updates**.
>
> Or run the one-time Windows updater from PowerShell — it downloads the latest MSI, verifies its SHA-256, and launches the installer:
> ```powershell
> Invoke-WebRequest -Uri "https://raw.githubusercontent.com/Archerkattri/jetfin/rust-main/scripts/update-jetfin.ps1" -OutFile "$env:TEMP\update-jetfin.ps1"
> powershell -ExecutionPolicy Bypass -File "$env:TEMP\update-jetfin.ps1"
> ```

| Platform | Packages |
| --- | --- |
| **Windows x64** | [Installer (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-x64.msi) &middot; [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-x64-portable.zip) |
| **Windows ARM64** | [Installer (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-arm64.msi) &middot; [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-arm64-portable.zip) |
| **Windows Universal** | [Universal (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-universal.msi) |
| **macOS (Universal)** | [Disk Image (.dmg)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-macos-universal.dmg) &middot; [Installer (.pkg)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15.pkg) |
| **Linux x64** | [AppImage](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-linux-x64.AppImage) &middot; [.deb](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri_1.0.15-1_amd64.deb) &middot; [.rpm](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-1.x86_64.rpm) &middot; [Flatpak](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-linux-x64.flatpak) &middot; [.run](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/JellyfinKattri-1.0.15-linux.run) |
| **Android TV / Fire OS (ARM64)** | [Signed APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-arm64-v8a.apk) &middot; [SHA-256](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-arm64-v8a.apk.sha256) |
| **Android TV / Fire OS (Universal ARM64 + ARMv7)** | [Universal APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-universal.apk) &middot; [SHA-256](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-universal.apk.sha256) |

<a id="channels"></a>
### Stores and availability

Checked December 28, 2026. [GitHub Releases](https://github.com/Archerkattri/jetfin/releases/latest) is the source for stable downloads and SHA-256 checksums. Store reviews run independently.

| Where to get Jetfin | Availability |
| --- | --- |
| [Scoop](https://github.com/Archerkattri/scoop-jetfin) · Windows | **Available** in our bucket for x64 and ARM64. |
| [Homebrew](https://github.com/Archerkattri/homebrew-jetfin) · macOS | **Available** in our tap for Apple Silicon and Intel. |
| [AppImageHub](https://appimage.github.io/Jetfin/) · Linux | **Listed**. Download the x64 AppImage from GitHub. |
| Flatpak · Linux | **Direct download**. Run `flatpak install --user ./kattri-1.0.15-linux-x64.flatpak` from your download folder. No Flathub listing. |
| Android TV and Fire OS | **Direct download**. Use the signed APK above or track releases with Obtainium. |
| [Chocolatey](https://community.chocolatey.org/packages/jetfin/1.0.14) · Windows | Awaiting moderation. Use the MSI or Scoop while the package is under review. |
| [WinGet](https://github.com/microsoft/winget-pkgs/pull/520367) · Windows | Submission open for `Archerkattri.Jetfin` `1.0.15`. |
| [IzzyOnDroid](https://codeberg.org/IzzyOnDroid/repodata/issues/1254) · Android TV | Inclusion request open. |
| [Amazon Appstore](packaging/android-tv/DISTRIBUTION.md) · Fire TV | Last reported in review. Public availability unconfirmed. |
| [AUR](packaging/stores/aur/PKGBUILD) · [Snap](packaging/snap/README.md) · [Nix](packaging/stores/nix/README.md) | Local packaging recipes only. Snap and Nix builds were checked in CI. |
| [F-Droid](packaging/fdroid/README.md) · Google Play TV | Offline build recipe in progress for F-Droid. No Play Store release. |
| [Roku](packaging/roku/README.md) | Experimental sideload build. Physical-device testing and store certification pending. |
| [Samsung Tizen](packaging/tizen-tv/README.md) | Archived feasibility probe. No Jetfin app available. |


### TV Platforms

- **Android TV / Fire TV (sideload):** runs the same native Rust/`egui` client and `libmpv` playback engine with 10-foot zoom, on-screen TV keyboard, and D-pad focus navigation. Download [`Jetfin-TV-1.0.15-arm64-v8a.apk`](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-arm64-v8a.apk) (owner-signed `arm64-v8a`, API 28+, target API 34; SHA-256 `3352ea9a67804c4d11b090fa49d722ef929f1386a8e2f8044631f7dce94e07b8`) or the [`Jetfin-TV-1.0.15-universal.apk`](https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin-TV-1.0.15-universal.apk) (owner-signed `arm64-v8a` + `armeabi-v7a` for 32-bit Fire TV hardware; SHA-256 `24d016ef0267e2d706ac33909653d31f263578ac85059db8ce88700914842e4d`). For automatic updates via **Obtainium**, add `https://github.com/Archerkattri/jetfin` with asset filter `^Jetfin-TV-[0-9.]+-arm64-v8a\.apk$` (or `^Jetfin-TV-[0-9.]+-universal\.apk$` on 32-bit devices). Sideloading on Fire OS is untested on physical hardware and does not apply to Vega OS. See [packaging/android-tv/README.md](packaging/android-tv/README.md) and [DISTRIBUTION.md](packaging/android-tv/DISTRIBUTION.md).
- **Roku:** [experimental channel](packaging/roku/README.md) (SceneGraph/BrightScript sideload only; Roku does not support native Rust).
- **Samsung TV (Tizen):** unsupported (retail Tizen restricts third-party apps to Web `.wgt` / .NET `.tpk`).

---

## Build from source

The desktop and Android TV downloads come from [`v1.0.15`](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.15) at [`d235dd6`](https://github.com/Archerkattri/jetfin/commit/d235dd6eaf4d1f8976c5e8a221ed8dcfbc528c08). Build with Rust 1.99.1 as pinned in `rust-toolchain.toml`.

```sh
cargo test --workspace --locked
cargo run -p egui-gl-host-proof --bin jellyfin-kattri
```

For a quick local pass, run `python scripts/test_changed.py --dry-run` to preview
the Cargo command, then omit `--dry-run` to run it. The default compares staged,
unstaged and untracked files with HEAD. Use `--base origin/rust-main` to include
branch changes. Only Rust edits under package `src/` and `tests/` select individual
packages. Other changes or an empty diff select the full workspace. This fast pass
does not cover downstream packages. Keep the full workspace gate before merging.

---

## Screenshot Artwork Attribution

Product screenshots are captured against a disposable local loopback showcase server using public Creative Commons and Public Domain cinema artwork — no private server data is used:

- *Sintel*, *Cosmos Laundromat*, *Tears of Steel*, *Big Buck Bunny*, *Spring*, and *Sprite Fright* &copy; Blender Foundation / Blender Studio (CC-BY).
- *Metropolis* (1927), *Night of the Living Dead* (1968), *The General* (1926), *Nosferatu* (1922), and *Charade* (1963) &mdash; Public Domain.

## Privacy, Security &amp; License

- [Privacy Policy](PRIVACY.md)
- [Security Policy](SECURITY.md)
- `GPL-3.0-only` &mdash; see [LICENSE](LICENSE) and [NOTICE](NOTICE). Jetfin is an independent client and is not affiliated with the Jellyfin project.
