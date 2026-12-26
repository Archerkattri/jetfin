<p align="center">
  <img src="packaging/linux/icons/kattri.svg" width="96" height="96" alt="Jetfin logo">
</p>

<h1 align="center">Jetfin</h1>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/actions/workflows/rust-client-ci.yml"><img src="https://github.com/Archerkattri/jetfin/actions/workflows/rust-client-ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases"><img src="https://img.shields.io/github/v/release/Archerkattri/jetfin?include_prereleases&label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="License: GPL-3.0-only"></a>
</p>

<p align="center"><strong>Fast native Rust desktop client for Jellyfin — no WebView, libmpv playback.</strong></p>

<p align="center">
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/JellyfinKattri-1.0.11-x64.msi"><img src="https://img.shields.io/badge/Download-Windows%20(x64)-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Windows x64"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/kattri-1.0.11-macos-universal.dmg"><img src="https://img.shields.io/badge/Download-macOS%20(Universal)-111111?style=for-the-badge&logo=apple&logoColor=white" alt="macOS Universal"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/kattri-1.0.11-linux-x64.AppImage"><img src="https://img.shields.io/badge/Download-Linux%20(AppImage)-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="Linux AppImage"></a>
  <a href="https://github.com/Archerkattri/jetfin/releases/download/v1.0.12-dev/Jetfin-TV-1.0.12-dev-arm64-v8a-debug.apk"><img src="https://img.shields.io/badge/Preview-Android%20TV%20(APK)-3DDC84?style=for-the-badge&logo=android&logoColor=black" alt="Android TV APK"></a>
</p>

<p align="center">
  <a href="#install">All installers</a>
  · <a href="assets/benchmark/jetfin-showcase.mp4">UI showcase video</a>
  · <a href="assets/benchmark/jetfin-vs-desktop.mp4">4K benchmark video</a>
  · <a href="https://github.com/Archerkattri/jetfin/releases">Releases</a>
</p>

<p align="center">
  <a href="assets/benchmark/jetfin-vs-desktop.mp4"><img src="assets/benchmark/jetfin-vs-desktop.gif" alt="Jetfin vs Jellyfin Desktop benchmark"></a>
</p>

## Highlights

- **Instant native UI** — Built in Rust with `egui` + OpenGL; no browser or WebView engine runs behind the interface.
- **libmpv playback & token isolation** - Hardware decoding policy, audio/subtitle track memory, subtitle styling, and a loopback relay so `libmpv` never sees your Jellyfin token. Windows RTX 4060 NVDEC and HDR10-to-SDR renders are recorded, and a Linux RTX 4060 NVDEC visible video-only run was verified with zero audio output; HDR output/passthrough, macOS playback, and audible output remain unvalidated.
- **Broad Jellyfin workflow** — ClearLogo home hero, LAN + remote server failover, offline downloads with pause/resume, SyncPlay, Live TV guide and DVR UI, music queue, local playlists, and an optional plugin runtime crate with no product plugin UI wired yet. Real-server writes, tuner-backed Live TV and physical controllers remain unvalidated; see `docs/BLOCKERS.md`.
- **10-foot & desktop layouts** — Standard, Large, and TV interface sizes with keyboard, mouse, and gamepad mappings, plus an optional `Jetfin` / `Jellyfin` display-brand toggle in Settings.

| Home | Movies Library |
| --- | --- |
| ![Home](assets/screenshots/home.jpg) | ![Library](assets/screenshots/library.jpg) |

| Series | Collections |
| --- | --- |
| ![Series](assets/screenshots/series.jpg) | ![Collections](assets/screenshots/collections.jpg) |

| Details | Player |
| --- | --- |
| ![Details](assets/screenshots/detail.jpg) | ![Player](assets/screenshots/player.jpg) |

### Themes

| Light | Warm Dark |
| --- | --- |
| ![Light theme](assets/screenshots/home-light.jpg) | ![Warm Dark theme](assets/screenshots/home-warm.jpg) |

| Custom Colors | Settings |
| --- | --- |
| ![Custom theme](assets/screenshots/settings-custom.jpg) | ![Settings](assets/screenshots/settings.jpg) |

## Benchmarks

Historical medians recorded in the 2026-11 benchmark snapshots across 5 runs after 1 warmup launch against `Jellyfin Desktop 2.0.0-dev` (Windows/Linux) and `Jellyfin Media Player 1.12.0` (macOS). These numbers are historical, not a measurement of the current tree; see `docs/validation/` and `.local/` for the recorded logs.

| Platform | Metric | Jetfin | Official Jellyfin |
| --- | --- | ---: | ---: |
| **Windows x64** | Launch to first window | **57.4 ms** (`1` proc) | 5,418.5 ms (`2` procs) |
| **Windows x64** | Idle memory (WS / Private) | **238.4 / 214.6 MiB** | 440.2 / 364.9 MiB |
| **Linux x64** | Launch to first window | **39.2 ms** (`1` proc) | 577.5 ms (`8` procs) |
| **Linux x64** | Idle RSS | **230.3 MiB** | 641.7 MiB |
| **macOS ARM64** | Launch readiness | **73.5 ms** (`1` proc) | 721.2 ms (`2` procs) |
| **macOS ARM64** | Idle RSS | **63.9 MiB** | 206.0 MiB |

On Windows x64, an early 1.0.12 build restored a window partly off-screen at a display state reported as 150% scaling (DPI is not recorded in the benchmark JSON), raising CPU time during playback; the work-area fix keeps the restored window on-screen. A later idle-loop fix stops a per-frame repaint request when the worker mailbox is empty. In the December 17 local candidate against 1.0.11, randomized 10-pair UI runs lowered idle CPU from 0.203 s to 0.094 s per 3 s in the first window (8/10 pairs) and 0.242 s to 0.070 s late (10/10 pairs), and idle working set/private memory fell 269.8 -> 235.3 MiB and 247.0 -> 211.5 MiB (9/10 pairs lower); default window geometry differed (1.0.11 started maximized, 1.0.12 restored a windowed size), so idle memory is not geometry-controlled. Startup, Home, navigation, details and search-result medians were inconclusive, not parity (their CIs crossed zero; startup and Home upper bounds exceeded the 100 ms margin and search results its 58.1 ms margin); search-input median moved +12.3 ms (95% CI +1.0 to +74.4 ms), inside the 50 ms/10% margin (historical margin values; no timestamped predeclaration was retained) and resolving an earlier 5-pair +67.8 ms conflict, although the CI lower bound +1.0 ms is a confirmed small regression under the strict rule. Startup/session peak memory: startup peak WS +2.3 MiB (CI +0.1 to +7.2) and session peak private +2.0 MiB (CI +1.1 to +4.6) were small increases whose upper confidence bounds exceeded the 4 MiB margin, session peak WS +2.7 MiB (CI +0.8 to +3.7) a confirmed small increase within it, and startup peak private +1.7 MiB (CI -0.1 to +6.0) inconclusive. Clean-profile sign-in was 5 pairs only (supporting, below the 10-pair decision minimum): memory upper bounds stayed inside the 4 MiB margin (practical non-inferiority at best), CPU was quantized at one 15.6 ms tick, and no geometry or DPI was recorded, so parity is not established. Default-geometry 10-pair playback measured working set/private memory medians 2.4/2.6 MiB lower (7/10 pairs lower; CIs crossed zero but upper bounds +0.40/+0.80 MiB stayed inside the 4 MiB margin, so this is practical non-inferiority by the margin rule) and CPU 1.609 -> 1.531 s per 10 s (paired median difference -0.023 s, CI -0.609 to +0.265, inconclusive above the 0.15 s margin); earlier default 5-pair working set/private memory was lower in 5/5 pairs (267.7 -> 261.3 and 246.2 -> 240.9 MiB). Matched-geometry 5-pair playback with the same synthetic H.264/AAC clip and libmpv measured CPU 1.516 -> 1.781 s (paired median difference -0.016 s, CI -0.610 to +0.703; the upper bound is 4.7x the 0.15 s margin) and seek +2.4 ms (CI -55.3 to +86.6; upper bound above the 50 ms margin): both inconclusive, not parity. 1.0.12 is not claimed regression-free or leak-free: a 2 h mixed-workload soak on the final debug host completed 53 cycles and 202 actions with 0 failures, 0 unresponsive samples and 0 diagnostic markers, but working-set/private memory trended upward over the session (quarterly averages 414.2/447.8 -> 455.0/533.1 MiB; final idle 414.4/473.5 MiB vs 257.2/216.3 MiB at startup). 5-pair sets (clean sign-in, matched playback, earlier default playback) are supporting only: the execution rules require at least 10 valid pairs per decision workload, and a CI crossing zero never establishes parity. No metric is near its 100x target: the best decision-set ratio is about 3.5x (late idle CPU 0.242 -> 0.070 s), startup is slightly worse (306.7 -> 328.4 ms), and no constituent-cost trace exists to bound the remaining distance with Amdahl's law.

The release decision remains HOLD pending memory-trend investigation, final Linux measurement, and platform validation.

On Linux x64 (Ubuntu 24.04, RTX 4060), five alternating pairs compared the published 1.0.11 AppImage payload with an earlier locally built 1.0.12 payload using identical libmpv. Median time to a window was 49.6 ms and 50.0 ms, and idle RSS was 233.4 MiB and 243.4 MiB, respectively. During 10 seconds of verified NVDEC playback of a video-only H.264 fixture, median CPU time was 0.24 s for both builds and median RSS was 274.0 MiB and 273.9 MiB. Audio output was disabled for the run. The idle repaint-loop fix landed after that measurement; the final candidate could not be re-measured on Linux because the SSH host was offline, so the Linux idle regression remains open for final verification.

### TV clients

- **Android TV / Fire TV (preview):** the ARM64 debug APK and an owner-signed release APK build path are in `packaging/android-tv/`, with Fastlane metadata and a configured GitHub APK/checksum workflow. No production owner signing key was created and no APK has been published. An API 36 x86-64 Android TV emulator with ARM64 translation installed and launched the final debug APK and completed local-mock sign-in, Home, search text/caret editing, episode details, and Back; playback and hardware remote-only focus remain unvalidated. Fire OS 7/8/14 ARM64 devices are eligible on paper; Fire OS 16 (requires target API 36), 32-bit Fire TV devices, and Vega OS are not supported. See [the distribution runbook](packaging/android-tv/DISTRIBUTION.md).
- **Roku:** the sideload package source builds `packaging/roku/dist/jetfin-roku-1.0.12.zip` with manifest version 1.0.12 and a workspace-version check; no physical Roku hardware, developer signing key, or store validation exists. See [Roku packaging](packaging/roku/README.md).
- **Samsung TV:** retail Tizen accepts only Tizen Web (`.wgt`) or .NET (`.tpk`) apps, so the native Rust/egui client cannot run unchanged. `packaging/tizen-tv/` records the official evidence and an unsigned packaging probe only; a genuine client requires an explicit architecture decision. See [Tizen feasibility](packaging/tizen-tv/README.md).

## Install

### Windows (Scoop)

```powershell
scoop bucket add jetfin https://github.com/Archerkattri/jetfin
scoop install jetfin/jetfin
```

### Direct Downloads (`v1.0.11`, latest published release)

| Platform | Packages |
| --- | --- |
| **Windows x64** | [Installer (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/JellyfinKattri-1.0.11-x64.msi) · [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/JellyfinKattri-1.0.11-x64-portable.zip) |
| **Windows ARM64** | [Installer (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/JellyfinKattri-1.0.11-arm64.msi) · [Portable (.zip)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/JellyfinKattri-1.0.11-arm64-portable.zip) |
| **Windows Universal** | [Universal (.msi)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/JellyfinKattri-1.0.11-universal.msi) |
| **macOS (Universal)** | [Disk Image (.dmg)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/kattri-1.0.11-macos-universal.dmg) · [Installer (.pkg)](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/JellyfinKattri-1.0.11.pkg) |
| **Linux x64** | [AppImage](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/kattri-1.0.11-linux-x64.AppImage) · [.deb](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/kattri_1.0.11-1_amd64.deb) · [.rpm](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/kattri-1.0.11-1.x86_64.rpm) · [Flatpak](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/kattri-1.0.11-linux-x64.flatpak) · [.run](https://github.com/Archerkattri/jetfin/releases/download/v1.0.11/JellyfinKattri-1.0.11-linux.run) |
| **Android TV (`v1.0.12-dev`)** | [ARM64 Debug APK](https://github.com/Archerkattri/jetfin/releases/download/v1.0.12-dev/Jetfin-TV-1.0.12-dev-arm64-v8a-debug.apk) |

## Build from source

The source tree is version `1.0.12` (unreleased hardening); the download table above links the latest published `v1.0.11` release. Requires the Rust toolchain pinned in `rust-toolchain.toml` (1.99.1):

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

[Android TV preview build instructions](packaging/android-tv/README.md) · [Android TV distribution runbook](packaging/android-tv/DISTRIBUTION.md) · [Roku sideload build instructions](packaging/roku/README.md) · [Samsung Tizen feasibility](packaging/tizen-tv/README.md)

## License

`GPL-3.0-only` — see [LICENSE](LICENSE) and [NOTICE](NOTICE). Jetfin is an independent client and is not affiliated with the Jellyfin project.
