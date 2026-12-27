<p align="center">
  <img src="packaging/linux/icons/kattri.svg" width="96" height="96" alt="Jetfin logo">
</p>

<h1 align="center">Jetfin</h1>

<p align="center">
  <strong>Native Rust desktop &amp; TV client for Jellyfin.</strong><br>
  No WebView. Instant startup. Hardware-accelerated <code>libmpv</code> playback.
</p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/actions/workflows/rust-client-ci.yml"><img src="https://github.com/Archerkattri/jetfin/actions/workflows/rust-client-ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases"><img src="https://img.shields.io/github/v/release/Archerkattri/jetfin?include_prereleases&label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="License: GPL-3.0-only"></a>
</p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/JellyfinKattri-1.0.14-x64.msi"><img src="https://img.shields.io/badge/Download-Windows%20(x64)-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Windows x64"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri-1.0.14-macos-universal.dmg"><img src="https://img.shields.io/badge/Download-macOS%20(Universal)-111111?style=for-the-badge&logo=apple&logoColor=white" alt="macOS Universal"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri-1.0.14-linux-x64.AppImage"><img src="https://img.shields.io/badge/Download-Linux%20(AppImage)-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="Linux AppImage"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/Jetfin-TV-1.0.14-arm64-v8a.apk"><img src="https://img.shields.io/badge/Download-Android%20TV%20(ARM64%20APK)-3DDC84?style=for-the-badge&logo=android&logoColor=black" alt="Android TV ARM64 APK"></a>
</p>

<p align="center">
  <a href="#install">All installers</a>
  &middot; <a href="#tour">Screenshot tour</a>
  &middot; <a href="#benchmarks">Benchmarks</a>
  &middot; <a href="assets/benchmark/jetfin-showcase.mp4">UI showcase video</a>
  &middot; <a href="https://github.com/Archerkattri/jetfin/releases">Releases</a>
</p>

<p align="center">
  <img src="assets/screenshots/home.jpg" alt="Jetfin Home screen with rotating hero banner and synced ambient backdrop">
</p>

---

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

Historical medians recorded in the 2026-11 benchmark snapshots (5 runs after 1 warmup launch) against `Jellyfin Desktop 2.0.0-dev` (Windows/Linux) and `Jellyfin Media Player 1.12.0` (macOS).

| Platform | Metric | Jetfin | Official Jellyfin |
| --- | --- | ---: | ---: |
| **Windows x64** | Launch to first window | **57.4 ms** (`1` proc) | 5,418.5 ms (`2` procs) |
| **Windows x64** | Idle memory (WS / Private) | **238.4 / 214.6 MiB** | 440.2 / 364.9 MiB |
| **Linux x64** | Launch to first window | **39.2 ms** (`1` proc) | 577.5 ms (`8` procs) |
| **Linux x64** | Idle RSS | **230.3 MiB** | 641.7 MiB |
| **macOS ARM64** | Launch readiness | **73.5 ms** (`1` proc) | 721.2 ms (`2` procs) |
| **macOS ARM64** | Idle RSS | **63.9 MiB** | 206.0 MiB |

<p align="center">
  <a href="assets/benchmark/jetfin-vs-desktop.mp4"><img src="assets/benchmark/jetfin-vs-desktop.gif" alt="Jetfin vs Jellyfin Desktop benchmark"></a>
</p>

> **Note:** Recent 1.0.12/1.0.13/1.0.14 local checks improved idle CPU and fixed the X11 shutdown path, external stream relay, updater asset matching, and Connect-screen TV keyboard navigation. A 10.3-minute Windows `e7d6de5` soak across 20 playback cycles recorded flat private memory (`+0.085 MiB/min`, final idle `163.05 MiB` WS / `138.74 MiB` Private) with clean exit 0; a Linux X11/Xvfb `4490648` idle check recorded `229.71 -> 229.71 MiB` (`0.00 MiB` delta over 30 s). The figures in the table above are historical snapshots, not measurements of the latest uncommitted tree.

---

<a id="install"></a>
## Install

### Live Package Managers

**Windows (Scoop)** &mdash; dedicated bucket [`Archerkattri/scoop-jetfin`](https://github.com/Archerkattri/scoop-jetfin) (x64 &amp; ARM64):

```powershell
scoop bucket add jetfin https://github.com/Archerkattri/scoop-jetfin
scoop install jetfin/jetfin
```

**macOS (Homebrew Cask)** &mdash; dedicated tap [`Archerkattri/homebrew-jetfin`](https://github.com/Archerkattri/homebrew-jetfin) (universal):

```sh
brew install --cask archerkattri/jetfin/jetfin
```

### Direct Downloads (`v1.0.14`, latest stable release)

Every release asset includes a matching `.sha256` sidecar file for verification. Windows MSIs are currently **unsigned** (SmartScreen warning expected); the macOS DMG is **ad-hoc signed** (not Apple-notarized).

> **Updating from 1.0.12 or 1.0.13?** Those builds had the in-app update button accidentally removed during the 1.0.12 release integration. Download and run the `v1.0.14` installer above once; `v1.0.14` restores the banner **Update now** button and **Settings → General → Updates** check/install flow. `rust-main` (for the next release) also adds **Settings → About → Updates → Check for updates**.
>
> Or run the one-time Windows updater from PowerShell — it downloads the latest MSI, verifies its SHA-256, and launches the installer:
> ```powershell
> Invoke-WebRequest -Uri "https://raw.githubusercontent.com/Archerkattri/jetfin/rust-main/scripts/update-jetfin.ps1" -OutFile "$env:TEMP\update-jetfin.ps1"
> powershell -ExecutionPolicy Bypass -File "$env:TEMP\update-jetfin.ps1"
> ```

| Platform | Packages |
| --- | --- |
| **Windows x64** | [Installer (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/JellyfinKattri-1.0.14-x64.msi) &middot; [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/JellyfinKattri-1.0.14-x64-portable.zip) |
| **Windows ARM64** | [Installer (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/JellyfinKattri-1.0.14-arm64.msi) &middot; [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/JellyfinKattri-1.0.14-arm64-portable.zip) |
| **Windows Universal** | [Universal (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/JellyfinKattri-1.0.14-universal.msi) |
| **macOS (Universal)** | [Disk Image (.dmg)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri-1.0.14-macos-universal.dmg) |
| **Linux x64** | [AppImage](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri-1.0.14-linux-x64.AppImage) &middot; [.deb](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri_1.0.14-1_amd64.deb) &middot; [.rpm](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri-1.0.14-1.x86_64.rpm) &middot; [Flatpak](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri-1.0.14-linux-x64.flatpak) &middot; [.run](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/JellyfinKattri-1.0.14-linux.run) |
| **Android TV / Fire OS (ARM64)** | [Signed APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/Jetfin-TV-1.0.14-arm64-v8a.apk) &middot; [SHA-256](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/Jetfin-TV-1.0.14-arm64-v8a.apk.sha256) |
| **Android TV / Fire OS (Universal ARM64 + ARMv7)** | [Universal APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/Jetfin-TV-1.0.14-universal.apk) &middot; [SHA-256](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/Jetfin-TV-1.0.14-universal.apk.sha256) |

### Channel Status (Submissions, Previews &amp; Pending Catalogs)

| Channel | Status | Notes |
| --- | --- | --- |
| **GitHub Releases** | Live | Direct downloads + `.sha256` sidecars for `v1.0.14` |
| **Scoop** (`Archerkattri/scoop-jetfin`) | Live | Dedicated bucket; this repo also mirrors `bucket/jetfin.json` |
| **Homebrew** (`Archerkattri/homebrew-jetfin`) | Live | Dedicated cask tap (`Jetfin.app`) |
| **AppImageHub** | Pending indexing | Source entry merged via [PR #14503](https://github.com/AppImage/appimage.github.io/pull/14503); public catalog page not indexed yet &mdash; use the direct GitHub AppImage above |
| **WinGet** | Submitted | Open [PR #518287](https://github.com/microsoft/winget-pkgs/pull/518287) awaiting merge |
| **AUR (`jetfin-bin`)** | Prepared | `PKGBUILD` and `.SRCINFO` ready locally; AUR registration was temporarily closed |
| **Chocolatey (`jetfin`)** | Ready for review | Validation, verification, and virus scan passed; awaiting human moderator approval: https://community.chocolatey.org/packages/jetfin/1.0.14 |
| **IzzyOnDroid** | Submitted | [Codeberg issue #1254](https://codeberg.org/IzzyOnDroid/repodata/issues/1254) awaiting review |
| **Amazon Appstore** | In Review | Fire TV release submitted with the universal ARM64 + ARMv7 APK |
| **F-Droid** | Recipe prepared | Draft source/offline recipe and disabled metadata in `packaging/fdroid/`; Kotlin verifier AAR built from source locally and recipe/static tests pass; full Linux/F-Droid buildserver validation (including source-built `libmpv`) remains pending before fdroiddata submission |
| **Snapcraft / Nixpkgs** | Packages built | `packaging/snap/` and `packaging/stores/nix/` built in Linux workflow `52050835039`; not submitted to Snap Store/nixpkgs; Snap runtime confinement unvalidated |
| **Flatpak** | Direct download | [Download the Linux x64 `.flatpak` bundle](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri-1.0.14-linux-x64.flatpak) and install it with `flatpak install --user ./kattri-1.0.14-linux-x64.flatpak` |

Flathub store submission is not being pursued; the prepared reference files remain in `packaging/flatpak/flathub/`.

### TV Platforms

- **Android TV / Fire TV (sideload):** runs the same native Rust/`egui` client and `libmpv` playback engine with 10-foot zoom, on-screen TV keyboard, and D-pad focus navigation. Download [`Jetfin-TV-1.0.14-arm64-v8a.apk`](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/Jetfin-TV-1.0.14-arm64-v8a.apk) (owner-signed `arm64-v8a`, API 28+, target API 34; SHA-256 `6b4a9f21c7a603e89688ae2ad5dba2c359b5b321a939529765d2e7b512262fd2`) or the [`Jetfin-TV-1.0.14-universal.apk`](https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/Jetfin-TV-1.0.14-universal.apk) (owner-signed `arm64-v8a` + `armeabi-v7a` for 32-bit Fire TV hardware; SHA-256 `7749b4d4b2dee11a39d6a655fa2f8749b060a6c9589a711cd6606f3db484438f`). For automatic updates via **Obtainium**, add `https://github.com/Archerkattri/jetfin` with asset filter `^Jetfin-TV-[0-9.]+-arm64-v8a\.apk$` (or `^Jetfin-TV-[0-9.]+-universal\.apk$` on 32-bit devices). Sideloading on Fire OS is untested on physical hardware and does not apply to Vega OS. See [packaging/android-tv/README.md](packaging/android-tv/README.md) and [DISTRIBUTION.md](packaging/android-tv/DISTRIBUTION.md).
- **Roku:** paused prototype in `packaging/roku/` (SceneGraph/BrightScript sideload only; Roku does not support native Rust).
- **Samsung TV (Tizen):** unsupported (retail Tizen restricts third-party apps to Web `.wgt` / .NET `.tpk`).

---

## Build from source

The desktop and Android TV downloads above come from `v1.0.14` (desktop builds at `f0bf1f7`; Android TV ARM64/universal APKs rebuilt at `734b49d`, December 26, 2026). Build with Rust 1.99.1 as pinned in `rust-toolchain.toml`.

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
