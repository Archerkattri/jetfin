# Archived Tizen packaging-feasibility probe (not a supported target)

**Status: not supported. The project owner decided not to pursue a Tizen client;
no installable Jetfin client package exists or is planned.** This directory is
retained only as a historical packaging-feasibility record and unsigned `.wgt`
probe. The only supported retail Samsung TV application types
are Tizen Web (`.wgt`, HTML/CSS/JavaScript) and Tizen .NET (`.tpk`, C#). Native
Rust/egui is not a supported TV application runtime, and there is no supported
way to ship Jetfin's current egui client unchanged on a retail Samsung TV.

This directory contains the evidence record and an **unsigned packaging probe**
that exercises the supported `.wgt` container and manifest without pretending
to be a Jetfin client.

## Official Samsung/Tizen evidence (checked 2026-12-14)

| Topic | Official statement | Source |
| --- | --- | --- |
| Retail application types | TV Seller Office accepts **Tizen web applications (`.wgt`)** and **Tizen .NET applications (`.tpk`)** only. | [Registering Applications](https://developer.samsung.com/tv-seller-office/guides/applications/registering-application.html) |
| Package requirements | `.wgt` must contain `config.xml` with Tizen ID, package version (`x.y.z`), API version, title and screen-size feature, plus valid `author-signature.xml` and `signature1.xml`. Web and .NET are the only listed package formats. | [Registering Applications](https://developer.samsung.com/tv-seller-office/guides/applications/registering-application.html) |
| Install/signing | "Only `.wgt` files can be installed" on a TV through the TV SDK CLI. Packaging uses `tizen package -t wgt -s <cert profile>`. All applications must be signed with a Samsung TV certificate profile created with a Samsung Developers account and the target TV DUID. | [Command Line Interface](https://developer.samsung.com/smarttv/develop/getting-started/using-sdk/command-line-interface.html), [Creating Certificates](https://developer.samsung.com/smarttv/develop/getting-started/setting-up-sdk/creating-certificates.html) |
| Tizen Web runtime | Samsung TV web apps run HTML/CSS/JavaScript in the TV's Chromium-based web engine: 2026/Tizen 10.0 = Chromium M130, 2025/Tizen 9.0 = M120, 2024/Tizen 8.0 = M108, 2020/Tizen 5.5 = M69. | [Web Engine Specifications](https://developer.samsung.com/smarttv/develop/specifications/web-engine-specifications.html) |
| WebAssembly on TV | Supported from Tizen 5.5 (2020 models) onwards, **inside a Tizen Web application**: an `index.html`, `config.xml` and `.wasm` module loaded by JavaScript. Tooling is the Samsung Emscripten SDK plus the Tizen Studio TV Extension. | [WebAssembly](https://developer.samsung.com/smarttv/develop/extension-libraries/webassembly/webassembly.html) |
| Tizen .NET TV | C#/.NET (Tizen 10.0/2026: .NET 8, TizenFX 13) using **Tizen.NUI or Xamarin.Forms** UI models with TizenFX TV APIs. Supported since Tizen 4.0 (2018 TVs); not available on 2015–2017 models. | [Tizen .NET TV Basics](https://developer.samsung.com/smarttv/develop/tizen-net-tv/guides/basics.html), [General Specifications](https://developer.samsung.com/smarttv/develop/specifications/general-specifications.html) |
| Native libraries in .NET TV | `DllImport` cannot call TizenFX native libraries. Calling signed native `.so` libraries inside an application package requires membership in a Seller Office partner group. This is a library interop exception, not a native Rust application/UI host. | [Tizen .NET TV Q&A](https://developer.samsung.com/smarttv/develop/faq/tizen-net-tv.html) |
| Current TV SDK | TV Extension 10.0.0 (released 2026-02-26) for Windows, Ubuntu and macOS; emulator uses Chromium M130 and .NET 8/TizenFX TV API 12.12.0. Tizen Studio + Samsung Certificate Extension are still the official toolchain. | [TV Extension Download](https://developer.samsung.com/smarttv/develop/tools/tv-extension/download.html), [Tizen Studio](https://developer.samsung.com/smarttv/develop/tools/tizen-studio.html) |

NaCl is not an alternative: Samsung documents it as available only for
2015–2021 products and superseded by WebAssembly from 2020 models
([NaCl overview](https://developer.samsung.com/smarttv/develop/extension-libraries/nacl/overview.html)).

## Repository constraints and why egui cannot be deployed unchanged

- `README.md` defines Jetfin as a native Rust `egui` + OpenGL client with
  "no WebView, libmpv playback".
- `proofs/egui-client/Cargo.toml` pins `egui = 0.37.0` and depends on native
  `reqwest` (rustls), `tokio`, `libc`, local `kattri-player`/relay/settings/
  updater crates. Its optional `eframe` feature only enables `glow` with
  `wayland`/`x11`; there is no `wasm32` target or web host.
- `proofs/egui-gl-host/Cargo.toml` builds the desktop host with `winit 0.30`,
  `glutin 0.32`, `egui_glow` and `glow`, and the Android TV host as a `cdylib`
  NativeActivity (`proofs/egui-gl-host/src/android.rs`). Platform code covers
  Windows, macOS, Linux and Android only; there is no Tizen backend.
- The Android TV preview keeps the same egui client and libmpv renderer inside
  an Android NativeActivity (`packaging/android-tv/README.md`). Retail Tizen
  TVs expose no equivalent native application package type for that host.
- On this host, `rustc --print target-list` (Rust 1.99.1) contains no Tizen
  target, and Tizen Studio/`tizen`/`sdb` are not installed.

Consequences:

1. A native Rust binary cannot be submitted as a Samsung TV app. `.wgt` is
   HTML/CSS/JS and `.tpk` is managed .NET; neither loads a winit/glutin/egui
   executable. The .NET signed-`.so` partner exception does not provide an egui
   window/GL host or an App Store-distributable path for this repo.
2. Compiling Rust to WebAssembly does not preserve the current client. On TV,
   WebAssembly still runs inside a Tizen Web application with an HTML/JS host;
   egui would need a new web canvas/browser shell, the native worker/tokio/
   reqwest stack would need a web rewrite, and libmpv is unavailable (Tizen Web
   playback uses AVPlay, `<video>` / MSE). That is a new web UI architecture,
   not the repo's native egui client.
3. Flutter/other cross-platform toolkits or a C# NUI rewrite are likewise new
   architectures outside the egui policy; no such work was started.

**Shortest supported route if the owner changes the toolkit constraint:** a
Tizen Web `.wgt` application (HTML/CSS/JS UI plus AVPlay/HTML5 video
playback, and optional Rust→WASM modules for shared pure logic via the Samsung
Emscripten toolchain), signed with a Samsung TV certificate profile. A Tizen
.NET `.tpk` (C#/Tizen.NUI or Xamarin.Forms) is the other accepted type but
excludes 2015–2017 TVs and still replaces egui. Both require an explicit
architecture decision and a new client UI.

## Packaging probe (explicitly not a client)

`probe/` is a minimal Tizen Web widget that checks the only supported `.wgt`
container and manifest shape without crossing into a new Jetfin web UI:

- `probe/config.xml` — Tizen Web widget manifest (`tv-samsung` profile,
  screen-size feature, package `kattrijetf`, application `JetfinProbe`,
  `required_version="5.5"`). The version is stamped from `Cargo.toml`.
- `probe/index.html` + `probe/main.js` — static page stating this is not the
  Jetfin client, plus remote-key echo to confirm D-pad/Back key delivery on a
  future emulator/TV run. No network access, no Jellyfin API code, no
  playback, no egui code.
- `icon.png` — generated deterministically from the existing
  `packaging/icons/kattri-128.rgba` icon.

`build_probe.py` (Python 3.11+, standard library only) validates the manifest
and version rules (including TV Seller Office version bounds), writes a
reproducible zip-based `.wgt` into `target/tizen-tv/`, and can verify an
existing probe archive.

```sh
python packaging/tizen-tv/build_probe.py
python packaging/tizen-tv/build_probe.py --verify target/tizen-tv/jetfin-tizen-probe-1.0.15.wgt
python -m unittest discover -s packaging/tizen-tv -p "test_*.py" -v
```

Historical build recorded on 2026-12-17 (workspace version was then `1.0.12`; the
current builder stamps the workspace version, currently `1.0.15`):

- Package: `target/tizen-tv/jetfin-tizen-probe-1.0.12.wgt`
- SHA-256: `aa3b2630640a02b4c0ef8aab2a3722869a770a925c6cb1963b4fcebe98603791`
- Entries: `config.xml`, `icon.png`, `index.html`, `main.js` (no
  `author-signature.xml`, no `signature1.xml`)
- Checks: probe unit tests 6/6 passed, including byte-identical rebuilds,
  manifest checks, rejection of missing entries/non-zip input and CLI
  build-then-verify.

### What is not verified / not possible here

- The `.wgt` is **unsigned**. Tizen policy and TV Seller Office pre-test
  require valid `author-signature.xml` and `signature1.xml`; it cannot be
  installed on a retail TV or uploaded to Seller Office.
- No Tizen Studio, TV Extension, `tizen` CLI, `sdb`, Java, Samsung Developer
  account, certificate profile, TV emulator or physical TV is available in
  this environment. Signing, emulator launch, D-pad behavior on-device and TV
  install are unverified.
- With Tizen Studio + Samsung certificates installed, the official CLI flow is
  (not run here): create a TV certificate profile in Certificate Manager, then
  `tizen build-web -- packaging/tizen-tv/probe` (or stage the generated files)
  and `tizen package -t wgt -s <cert-profile> -- <build-result-dir>`, followed
  by `tizen install` to a permitted connected TV/emulator. The probe is still
  not a Jetfin client even when signed.

## Decision (final)

Tizen is **not a supported target**. Do not advertise Samsung TV/Tizen support
or treat this probe as a Jetfin client. Revisit only if the project owner later
approves a separate Tizen Web or Tizen .NET client plus Samsung signing.
