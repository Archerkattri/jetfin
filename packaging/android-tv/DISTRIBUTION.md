# Android TV distribution runbook

This runbook covers Android TV packaging, signing, GitHub APK/checksum publication
configuration, sideloading instructions, Fastlane metadata and store feasibility for
Jetfin. It is scoped to Android packaging; it does not change the desktop GitHub
checksum updater or make the deferred production signed-update-manifest decision.

Requirement checks below were performed on 2026-12-15; store rules change, so recheck the
linked primary sources before submitting.

## Status

| Item | State |
| --- | --- |
| Debug-signed APK path | Preserved as the default (`--signing debug`). Output name still ends in `-debug.apk`. Debug APKs from `4490648` (1.0.13, ARM64 and x86-64) were rebuilt, signature-checked, and exercised on the API 36 TV emulator; the UI uses the shared desktop egui components in TV mode. The older `v1.0.12-dev` preview APK predates this UI and is stale. |
| Owner-signed release APK path | Implemented in `packaging/android-tv/build.py` for `arm64-v8a` and universal `arm64-v8a` + `armeabi-v7a` release builds using an owner keystore outside the checkout. Validated locally with an ephemeral test key outside tracked files; GitHub Actions run [`53004627166`](https://github.com/Archerkattri/jetfin/actions/runs/53004627166) published the owner-signed 1.0.16 APKs. |
| Stable app ID and device data | Application ID remains `org.jetfin.tv`; JNI entry point and manifest package are unchanged. In-place updates with the same certificate keep app data. |
| Monotonic versioning | Stable `X.Y.Z` versions map to `major * 1_000_000 + minor * 1_000 + patch`. For workspace `1.0.16`, `versionCode` is `1000016` (legacy preview formula produced `10011`). Signed TV previews use a separate package and `baseVersionCode * 100 + devNumber`. |
| GitHub APK + checksum workflow | Configured in `.github/workflows/release-android-tv.yml`; `53004627166` succeeded and produced `Jetfin-TV-1.0.16-arm64-v8a.apk` (29,628,943 bytes, SHA-256 `1ae276052da97a48d86f36f1c30bdf2ee247af2b88e180f10091d37fcd2963cc`) and `Jetfin-TV-1.0.16-universal.apk` (44,382,968 bytes, SHA-256 `491440b46cc1e6208cb5f1649271fef589e0cad527d5568f0fcc87c5f4146e9e`), each with `.sha256`, attached to `v1.0.16`. Certificate signer SHA-256: `3c6dc267010bbf7ce8aafe12dd1e41678e8afd59eaeb3d69a499786139aeacb2`. |
| Fastlane metadata | Text, 512x512 icon, 1024x500 feature graphic, 1280x720 TV banner, 6 Android TV emulator screenshots in `images/tvScreenshots/`, and changelog `1000016.txt` (older changelogs kept for earlier preview codes) are in `fastlane/metadata/android/en-US/`. Physical TV hardware screenshots are still missing. |
| Obtainium / Downloader | Instructions below. No short code was registered. |
| Store submissions / AAB / Vega / phone-tablet | Not implemented. See blockers and feasibility notes below. |

## App identity, signing and version rules

- **App ID is permanent for data compatibility:** `org.jetfin.tv` is used by
  `AndroidManifest.xml`, `JetfinActivity.java`, the JNI symbol
  `Java_org_jetfin_tv_JetfinActivity_requestNativeShutdown` and Android's private data
  directory. Do not rename it to separate debug/store variants without accepting a data
  migration.
- **On-device data:** `proofs/egui-gl-host/src/android.rs` initializes app storage from
  the Activity's internal files directory. `crates/kattri-platform/src/app_dirs.rs` puts
  settings and the `device-id` file under `files/config` and other data under `files/data`.
  `android:allowBackup="false"` means there is no Android cloud/device-transfer backup.
  App data survives only an in-place update with the same application ID and signing
  certificate.
- **Certificates are update identity:** Android rejects an update signed by a different
  key (`INSTALL_FAILED_UPDATE_INCOMPATIBLE`). Uninstalling to switch keys removes private
  app data, so the user must sign in again. This applies when moving between debug,
  owner-signed GitHub, Play App Signing, Amazon Appstore and F-Droid-signed builds.
- **Debug builds remain debug-only:** with no `--signing` flag the script still generates
  `target/android-tv/android-tv-debug.keystore` and signs with the public debug
  credentials. Never publish that APK. The debug keystore is local to `target/` and is
  not a shared or durable signing identity.
- **Unsigned builds for external signing:** `--signing unsigned` writes an aligned
  `target/android-tv/Jetfin-TV-<version>-<abi>-unsigned.apk` without creating or reading
  any keystore and without running `apksigner`. It is intended for F-Droid's buildserver
  (which signs with its own key). The local 1.0.15 ARM64 and universal unsigned APKs
  passed `zipalign -c 4` and package metadata checks. Signing is required to install them.
- **Release-signing preconditions:** `--signing release` requires `--profile release`,
  either `--abi arm64-v8a` or `--abi universal`, an owner keystore outside the repository, a key alias and the
  keystore password in the environment. `--expected-signer-sha256` (or
  `JETFIN_ANDROID_CERT_SHA256`) makes the build fail if the certificate is not the
  expected one. Production files are named
  `Jetfin-TV-<version>-arm64-v8a.apk` and `Jetfin-TV-<version>-universal.apk`.
- **Version code:** the formula keeps ordering for stable SemVer releases while allowing
  1,000 patch and 1,000 minor values per major (major <= 2099, code <= 2,100,000,000).
  For stable builds, update the workspace version in
  `Cargo.toml` and add `fastlane/metadata/android/en-US/changelogs/<versionCode>.txt`
  for each release. For previews, dispatch the Android workflow on the
  `vX.Y.Z-dev.N` tag (N from 1 to 99). Verify the artifacts before attaching them
  to the prerelease. Rebuilding the same version overwrites the same output name and
  version code, so it is not an upgrade for installed devices.

## Owner signing key

The owner generates and backs up the production key outside this repository, for example
in a password manager and offline backup. Never commit it, base64-encode it into a file,
paste its password into an issue, or put passwords on a command line.

Example owner-only setup (POSIX shell; use a secret prompt or password manager to populate
the two environment variables, not shell history):

```sh
# Run by the owner, outside the checkout. Pick a strong password in a secret manager.
keytool -genkeypair -storetype PKCS12 \
  -keystore "$HOME/jetfin-keys/jetfin-tv-release.p12" \
  -alias jetfin-tv-release -keyalg RSA -keysize 4096 -validity 10000 \
  -dname "CN=Jetfin TV Release" \
  -storepass:env JETFIN_ANDROID_KEYSTORE_PASSWORD \
  -keypass:env JETFIN_ANDROID_KEY_PASSWORD

keytool -list -v -keystore "$HOME/jetfin-keys/jetfin-tv-release.p12" \
  -alias jetfin-tv-release -storepass:env JETFIN_ANDROID_KEYSTORE_PASSWORD
```

Record the certificate `SHA256:` value (colons optional) as the expected fingerprint and
back up both the keystore and passwords. Losing a sideload signing key means existing
installs cannot be updated; Google Play upload keys can be reset through Play Console
when Play App Signing is used, while a self-managed Play app signing key cannot.

Input names for `build.py` and CI:

| Setting | Command-line option | Environment variable |
| --- | --- | --- |
| Keystore path | `--keystore` | `JETFIN_ANDROID_KEYSTORE` |
| Key alias | `--key-alias` | `JETFIN_ANDROID_KEY_ALIAS` |
| Keystore password | not accepted in argv | `JETFIN_ANDROID_KEYSTORE_PASSWORD` (required) |
| Key password | not accepted in argv | `JETFIN_ANDROID_KEY_PASSWORD` (optional; falls back to keystore password) |
| Expected certificate SHA-256 | `--expected-signer-sha256` | `JETFIN_ANDROID_CERT_SHA256` (optional, recommended) |
| Parallel rustc jobs | not a CLI option | `JETFIN_ANDROID_CARGO_JOBS` (optional; default `2`, use `1` on memory-constrained hosts) |

`apksigner` receives passwords as `env:<name>` references. The script prints the verified
certificate SHA-256, not a password or the keystore contents.

## Build and verify locally

Prerequisites are Python 3.11+ with Pillow (CI pins 12.3.0), JDK 17, Android SDK Platform
34, Build Tools 36.1.0, NDK 27.0.12077973, the Rust toolchain from `rust-toolchain.toml`
and the Android targets (`rustup target add aarch64-linux-android`; add
`x86_64-linux-android` only for emulator builds). Run from the repository
root.

```sh
# Packaging/version/manifest tests
python -m unittest discover -s packaging/android-tv -p "test_*.py" -v

# Existing debug-signed sideload build (default; local debug key)
python packaging/android-tv/build.py --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME"

# x86-64 emulator UI build (debug-signed, no libmpv, cannot play media)
python packaging/android-tv/build.py --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME" \
  --abi x86_64 --profile dev

# x86-64 emulator with native playback (debug signing only)
python packaging/android-tv/build.py --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME" \
  --abi x86_64 --profile dev --emulator-playback

# Unsigned aligned APK for external signing / F-Droid (no keystore, no apksigner)
python packaging/android-tv/build.py --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME" \
  --abi arm64-v8a --profile release --signing unsigned
```

Owner-signed release build:

```sh
export JETFIN_ANDROID_KEYSTORE_PASSWORD="$(secret-tool lookup service jetfin-android-tv)" # or another secret source
# Optional when different from the keystore password:
# export JETFIN_ANDROID_KEY_PASSWORD=...
python packaging/android-tv/build.py \
  --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME" \
  --signing release --profile release --abi arm64-v8a \
  --keystore "$HOME/jetfin-keys/jetfin-tv-release.p12" \
  --key-alias jetfin-tv-release \
  --expected-signer-sha256 "<64-hex certificate SHA-256>"
```

The final stdout line is the APK path under `target/android-tv/`. The build runs
`apksigner verify --verbose --print-certs` and prints the certificate SHA-256. Create
and verify the checksum in the same format the workflow publishes:

```sh
(cd target/android-tv && \
  sha256sum Jetfin-TV-1.0.16-arm64-v8a.apk > Jetfin-TV-1.0.16-arm64-v8a.apk.sha256 && \
  sha256sum -c Jetfin-TV-1.0.16-arm64-v8a.apk.sha256)
```

On Windows PowerShell, `Get-FileHash -Algorithm SHA256 <apk>` gives the same digest; the
published `.sha256` sidecar still uses the `sha256sum` `<hex>  <filename>` layout.

## GitHub APK and checksum publication configuration

`.github/workflows/release-android-tv.yml` is the only publication configuration added.
It is separate from the desktop checksum/release workflows and does not add Android to the
desktop update feed.

- **Triggers:** `workflow_dispatch` builds and uploads a workflow artifact only. A
  `release: published` event triggers only for a non-prerelease release. Nothing runs
  until the owner triggers it or publishes a release.
- **Required repository secrets:** `JETFIN_ANDROID_KEYSTORE_BASE64` (base64 of the
  PKCS12/JKS keystore), `JETFIN_ANDROID_KEYSTORE_PASSWORD` and
  `JETFIN_ANDROID_KEY_ALIAS`. Optional: `JETFIN_ANDROID_KEY_PASSWORD` and repository
  variable `JETFIN_ANDROID_CERT_SHA256`.
- **Version guard:** the release tag must equal `v` plus the workspace version from
  `Cargo.toml`; that version must pass the stable SemVer/versionCode check and have a
  matching Fastlane changelog (tests enforce the current one). Before uploading, the
  workflow verifies the checksum and checks `aapt2 dump badging` for package
  `org.jetfin.tv` (or `org.jetfin.tv.preview` on manual preview builds), version name and version code.
- **Key handling:** the keystore is decoded with mode `0600` under `$RUNNER_TEMP` only
  for the build step and removed in an `always()` step. Missing owner signing secrets
  fail the build; the workflow never falls back to a debug-signed artifact.
- **Publish job:** for a published stable Release, after the build artifact is uploaded,
  a separate job with `contents: write` downloads the artifact, verifies the `.sha256`
  and runs `gh release upload "$RELEASE_TAG" ... --clobber` for the APK and checksum.
  `workflow_dispatch` never enters the publish job.
- **Owner setup (not performed):** store the three required secrets in GitHub Actions
  secrets using a local base64 command without pasting the result into chat or logs
  (for example `base64 -w0 < release.p12` on Linux or PowerShell
  `[Convert]::ToBase64String([IO.File]::ReadAllBytes($path))`, piped directly to the
  secret prompt). Also set the certificate fingerprint variable. Prefer a dedicated
  GitHub environment with required reviewers for releases. No secret was configured
  here.

## Obtainium and Downloader (no registered code)

Both owner-signed APKs and their `.sha256` files are published on the `v1.0.16`
GitHub Release for `https://github.com/Archerkattri/jetfin` (check the canonical
repository before relying on the URL).

### Obtainium

1. Install Obtainium from its own official releases and verify that source.
2. Add the app using the repository URL `https://github.com/Archerkattri/jetfin` (or the
   release page URL) and let Obtainium use the GitHub source.
3. Production assets are `Jetfin-TV-<version>-arm64-v8a.apk` and
   `Jetfin-TV-<version>-universal.apk` plus their `.sha256` sidecars. If the app's
   additional settings expose an APK filter field, use `^Jetfin-TV-[0-9.]+-arm64-v8a\.apk$`
   for ARM64 devices or `^Jetfin-TV-[0-9.]+-universal\.apk$` for 32-bit/universal
   installs, so checksum files, `-debug.apk` files and other assets are ignored. Labels
   and field names vary by Obtainium version.
4. Let Obtainium track stable release tags and install/update from matching assets.
   Auto-update works only while releases keep package `org.jetfin.tv`, the same signing
   certificate and increasing `versionCode`. A device with a debug-signed or differently
   signed build must uninstall it first, which deletes app data.
5. No Obtainium code or short code registration is needed or was performed.

### Amazon Downloader (Fire OS only, not Vega OS)

1. On a Fire TV running Fire OS (not Vega OS), install **Downloader by AFTVnews** from
   the Amazon Appstore. Enable unknown-source installation for Downloader when Fire OS
   asks.
2. Enter the full GitHub Release asset URL directly:
   `https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/Jetfin-TV-1.0.16-arm64-v8a.apk`.
   No Downloader short code was registered.
3. Download and open the APK, then confirm installation. Downloader is not available on
   Vega OS devices, which cannot run APKs at all.
4. To compare the download with the release checksum when ADB is available:
   `adb shell sha256sum /sdcard/Download/Jetfin-TV-1.0.16-arm64-v8a.apk` (the exact
   Downloader folder can vary). Compare with the `.sha256` file from the release.

## Fastlane metadata

Location: `fastlane/metadata/android/en-US/` (supported by F-Droid and configured by URL
for IzzyOnDroid).

| File | Value / requirement |
| --- | --- |
| `title.txt` | `Jetfin` |
| `short_description.txt` | 62 characters (limit 80), plain text, no trailing period |
| `full_description.txt` | Plain text, under 3,500 characters (limits: 4,000 for F-Droid/Play, IzzyOnDroid recommends margin for HTML conversion) |
| `images/icon.png` | 512x512 RGBA PNG, upscaled from `packaging/icons/kattri-128.rgba` |
| `images/featureGraphic.png` | 1024x500 24-bit RGB PNG (no alpha) |
| `images/tvBanner.png` | 1280x720 24-bit RGB PNG (Play store TV banner size; in-APK launcher banner is separately generated at 320x180) |
| `changelogs/1000016.txt` | ASCII, under 500 bytes, matches `versionCode` for workspace `1.0.16` (earlier changelogs remain for published versions) |

Six emulator 16:9 Android TV screenshots are committed under
`images/tvScreenshots/` (`01-tv-home.png` through `06-tv-collections.png`).
**Still missing:** physical-hardware Android TV/Fire TV screenshots (and
`phoneScreenshots/` if IzzyOnDroid's review requires its currently selected
screenshot folder; IzzyOnDroid says it picks `phoneScreenshots` even for TV
listings). The existing `assets/screenshots/*.jpg` are desktop captures and must
not be passed off as TV screenshots. Capture unaltered screenshots on real
Android TV hardware when available before final store verification. The
Fastlane metadata is therefore prepared with emulator screenshots but not yet
hardware-validated.

## Store readiness audit

| Channel | What is viable now | Blockers / decisions before submission |
| --- | --- | --- |
| GitHub Releases + Obtainium | Owner-signed, non-debuggable ARM64 and universal ARM64+ARMv7 APKs + checksums are attached to the `v1.0.16` GitHub Release; Obtainium and Downloader URLs are live. | No real-device/playback validation was done. Debug-preview users must uninstall once to move to the owner key. |
| IzzyOnDroid | Matches the preferred model: developer-signed release APK attached to GitHub Releases, FOSS app, stable package ID, Fastlane metadata, and 6 emulator TV screenshots. The updated ARM64 APK is 29,628,943 bytes (under the 30 MB limit); the universal APK is 44,382,968 bytes and over the limit. It does not require building from source. | **Submitted:** Codeberg issue #1254 is open and awaiting review. **AI policy:** apps fully or partly created by generative AI are rejected, including code; the submission is flagged for LLM review. Physical-device validation and real hardware screenshots are still missing. |
| F-Droid main | Fastlane metadata and FOSS license are suitable starting points. `build.py` now supports `--signing unsigned` (aligned `-unsigned.apk`, no signer key) and `--offline`/`--artifact-dir`; an unvalidated draft source-only recipe and disabled metadata live in `packaging/fdroid/` (source-built libmpv/FFmpeg/libplacebo/dav1d harness, source-built Rustls verifier AAR, Cargo vendoring, SHA-256 offline wrapper). | **Not yet buildable/proven:** the draft metadata is disabled and has not been run through `fdroid lint`/`fdroid build`, a Linux buildserver, NDK, or a real APK build. `build.py`'s default network path still downloads the prebuilt libmpv archive from a GitHub Release (`jason-yau/mpv-prebuilt`) and the Rustls verifier AAR from `raw.githubusercontent.com`; the recipe still needs Linux validation, buildserver network/cache and toolchain confirmation, Cargo source staging, a post-recipe commit SHA, and real device/playback validation. Upgrade tracking stays static/manual because `versionCode` is computed by `build.py` and passed to `aapt2` rather than stored in `AndroidManifest.xml`. F-Droid signs builds with its own key unless reproducible builds are established; switching loses Android app data. No adopted AI-specific rule was found in the published Inclusion Policy; a GitLab proposal exists (see AI section). |
| Amazon Appstore (Fire OS) | Account registered, identity verified, app created (`amzn1.devportal.mobileapp.df832444ac464754b5251ab70c5d7442`), universal ARM64+ARMv7 APK uploaded, and 81 of 106 Fire TV entries selected (all entries Amazon enabled for the APK). Store listing, 6 1920x1080 TV screenshots, 13/13 content rating, privacy label, and free pricing saved. | Fire OS 16 requires `targetSdkVersion` 36, so API 34 is not eligible for Fire OS 16; 22 legacy Fire TV entries were disabled in the console and 3 Vega TV entries require VPKG. The last reported submission state was in review. Confirm the current state in the developer console before resubmitting. Amazon re-signs/wraps the APK; reviewer test credentials/public demo server and physical Fire TV validation remain. No separate AI-code ban was found in the Appstore Policy Center, but Appstore Content Policy still applies. |
| Google Play TV | Target API 34 satisfies the current Play Android TV target requirement. Manifest has Leanback launcher, 320x180 banner, touchscreen and other mobile hardware marked optional, and the universal release path now bundles both ARM64 and ARMv7 native libraries. | **Hard blockers:** (1) Google Play requires an Android App Bundle for new apps and all TV app updates (TV-G1); this repository has no Gradle/AAB pipeline. (2) TV-G6 (effective 2026-08-01) requires both 32-bit and 64-bit architectures plus 16 KB page-size support; the universal APK covers both ABIs, but 16 KB readiness of the 32-bit libmpv and AAB output remain unvalidated. (3) Only emulator Android TV screenshots exist so far. Also needs a Play Console account (US$25 one-time fee), Play App Signing, new-personal-account closed testing with 12 continuous testers for 14 days and production-access review, reviewer sign-in credentials, privacy/data-safety/content-rating declarations. Play re-signing/certificate strategy must be decided before mixing GitHub and Play installs. |
| Google Play phone/tablet | Not targeted. | Manifest requires `android.software.leanback=true`, UI is D-pad/10-foot, and there are no touch layouts. New phone/tablet apps must target API 36+, so a phone build also needs a separate target/API migration and UX validation. |
| Amazon Vega OS | Not supported by an APK. | Vega uses VPKG packages and is a separate client/platform decision; see below. |

### Store AI policies (checked 2026-12-15)

- **Google Play:** the AI-Generated Content policy covers apps whose features generate
  content using AI (for example chatbots or text-to-image), requiring safeguards and
  in-app reporting of offensive AI output. Jetfin's Android client is a Jellyfin media
  client with no generative-AI feature in this build, so the policy is not applicable to
  current functionality. Adding generative-AI features would trigger a new policy
  review. This is an app-content policy, not a ban on AI-assisted development.
- **Amazon Appstore:** no standalone AI-generated-code or AI-development policy was found
  in the Appstore Policy Center/Content Policy pages reviewed. The Content Policy,
  restricted-content, privacy and user-generated-content rules still apply; Amazon's
  submission review can reject apps for quality/content reasons. Do not infer that AI
  authorship is either endorsed or prohibited from the absence of a dedicated policy.
- **F-Droid:** the published Inclusion Policy has no AI-tool clause. A GitLab work item
  (`fdroid/admin#699`) proposes an interim "responsible use" policy modeled on Debian's
  (AI allowed, contributor accountable, review and licensing responsibility, optional
  disclosure). That is a proposal, not a verified adopted inclusion rule; no AI ban was
  found in official F-Droid inclusion documentation.
- **IzzyOnDroid:** explicit AI policy: strongly opposed to apps fully or partly created
  with generative AI. "Vibe-coded apps will be rejected"; README/changelog/documentation
  LLM text is allowed, and read-only research/brainstorming/debugging is acceptable if
  output is not included in app code. This is a real eligibility risk for any
  LLM-authored repository code, and the owner must make the provenance decision before
  requesting inclusion.

## Fire OS, Vega OS, phone/tablet and AAB boundaries

### Fire OS hardware/API compatibility

The APKs declare `minSdkVersion=28`, `targetSdkVersion=34`, `arm64-v8a` (and
`armeabi-v7a` in the universal APK) native ABIs, OpenGL ES 3.0 required,
`android.software.leanback` required, and touchscreen not required. Amazon's API-level table:

| Fire OS | Android base / API | Minimum `targetSdkVersion` for new apps/updates | Current APK |
| --- | --- | --- | --- |
| Fire OS 16 | Android 15/16 (API 35/36) | 36 | **Not eligible** (targets 34) |
| Fire OS 14 | Android 12–14 (API 31–34) | 34 | Eligible on paper if ARM64/ARMv7, API >=28, GLES 3 and device is a Fire TV target |
| Fire OS 8 | Android 10/11 (API 29/30) | 30 | Eligible on paper on ARM64/ARMv7 devices with GLES 3 |
| Fire OS 7 | Android 9 (API 28) | 28 | Eligible on paper on ARM64/ARMv7 devices with GLES 3 |
| Fire OS 6 and older | Android 7.1 (API 25) or older | 25 or lower | Excluded by `minSdkVersion=28` |

Official device identification currently lists 2026 Fire TV Edition smart TVs (for
example Hisense U7 2026, TCL QM64L 2026, Onida 4K 2026 and 2025 MediaTek/Amlogic models)
on Fire OS 14/API 34; those satisfy the manifest's API/leanback requirements on paper.
The universal APK adds 32-bit `armeabi-v7a` native code and `libmpv`, unlocking 81 of the
106 Fire TV entries in Amazon's Developer Console on 2026-12-26; all 81 were selected.
The remaining 22 legacy Fire TV entries were disabled for this APK in the console, and
3 Vega TV entries require a separate VPKG app. Fire Tablets and Automotive targets were
deselected because the UI is designed for TV remotes. Amazon requires
touchscreen-not-required for Fire TV compatibility, manual device selection, and
physical-device testing. No Fire OS TV hardware was available here, so
runtime/remote/GLES/decoder compatibility is **unverified**.

To screen a specific Fire TV before installing, confirm in `adb` that it is Fire OS (not
Vega), its ABI is `arm64-v8a` or `armeabi-v7a`, API is at least 28, and OpenGL ES is at least 3.0
(`0x30000` = 196608); then still test the launcher banner, D-pad, on-screen keyboard,
network/TLS sign-in and libmpv playback on the device:

```sh
adb shell getprop ro.product.cpu.abi          # expect arm64-v8a
adb shell getprop ro.build.version.sdk        # expect >= 28
adb shell getprop ro.opengles.version         # expect >= 196608
adb shell pm list features | grep -E 'leanback|touchscreen'
```

### Vega OS (separate client, not an APK task)

Amazon's official device-identification data lists the **Fire TV Stick 4K (3rd Gen, 2026,
model `AFTCR001`)** and **Fire TV Stick HD (2026, model `AFTCL001`)** as Vega OS 2.0
devices with no Android API level, and the Fire TV Stick 4K Select (2025) is also a Vega
OS device (reported on Amazon's forum and by AFTVnews; confirm the device listing before
purchase). Vega OS does not run Android APKs, and Downloader/sideloading is not a route
to install one. Amazon accepts VPKG binaries for Vega, with the `main` category
(`com.amazon.category.main`) required in the Vega manifest. Amazon's AI-assisted
"Port Your Fire OS App to Vega" path supports WebView, React Native, native Java/Kotlin
(rewritten as React Native for Vega) and URL wrappers; it does not offer a route for a
Rust/egui/OpenGL/libmpv native engine. A Vega client would be a separate architecture
decision: (a) a Vega WebView shell around a Jellyfin web UI, (b) a React Native for Vega
UI plus a Vega-supported video pipeline, or (c) no Vega support. None of these is
implemented or verified here.

### Phone/tablet

The current manifest is TV-only (`android.software.leanback` required) and the UI is
designed around 5-way D-pad navigation. Marking mobile hardware as not required improves
TV filtering; it does not add phone/tablet support. A phone/tablet release would need a
non-Leanback manifest/track, touch layouts, back/inset handling, API 36 targeting for new
Google Play phone apps, and its own Play listing/testing. That is a separate product
decision, not a packaging flag change.

### AAB blocker

The custom Python pipeline compiles Java with `javac`, dexes with `d8`, links resources
and manifest with `aapt2`, packs `lib/` and assets with `zipfile`, aligns with `zipalign`
and signs with `apksigner`. It does not use Gradle or `bundletool`, so it cannot emit an
AAB. Google Play requires AABs for new apps and TV updates, and TV-G6 additionally
requires 32-bit + 64-bit native support. That would require adding an AAB build path
(typically a Gradle base module or a tested custom bundle builder using `bundletool` with
a base module, manifest, dex, resources and native libraries) plus a 32-bit libmpv and
Rust/NDK target. AAB output has not been attempted or validated.

## Dependencies and build constraints

- **Pinned toolchain:** Python 3.11+ with Pillow (pinned 12.3.0 in CI), JDK 17,
  Android SDK Platform 34 (`platforms/android-34/android.jar`), Build Tools 36.1.0
  (`aapt2`, `d8`, `zipalign`, `apksigner`), NDK 27.0.12077973 (Clang wrapper and
  `llvm-strip`), Rust 1.99.1 from `rust-toolchain.toml`, plus `aarch64-linux-android`
  (and `x86_64-linux-android` for emulator builds).
- **Java/Android pieces:** `JetfinActivity.java` extends `NativeActivity`; `d8` packages
  the activity plus `rustls-platform-verifier-0.2.0.aar` and
  `kotlin-stdlib-2.2.20.jar`. `Cargo.lock` is checked to keep the verifier at 0.2.0.
  The APK writes its own `network_security_config.xml` with cleartext allowed
  because the Rust client enforces explicit per-server HTTP opt-in; the verifier
  AAR's cleartext-disabled config would block the in-app option.
- **Downloaded artifacts (SHA-256 checked in `build.py`):** verifier AAR from the
  rustls-platform-verifier `maven-archive` branch on `raw.githubusercontent.com`;
  Kotlin stdlib from Maven Central; for `arm64-v8a`, libmpv 0.41.0 from
  `jason-yau/mpv-prebuilt` release `20260906162952`. The libmpv archive is copied into
  the APK with its license notices and source URL; `LICENSE` and `NOTICE` are included as
  APK assets. The x86_64 debug build omits libmpv unless `--emulator-playback`
  selects the pinned media-kit v1.1.11 `default-x86_64.jar`.
- **Native page/alignment:** Rust native code is linked with
  `-Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384`; `extractNativeLibs=true` and
  APK zip alignment are set. libmpv is prebuilt and must be checked separately for 16 KB
  ELF segment alignment (validation section below). NDK 27 is used for linking and
  stripping. Native libraries are compressed in the APK, so Android extracts them at
  install; install-time size and storage need real-device checking.
- **APK contents/permissions:** only `android.permission.INTERNET` is requested. No
  ads, analytics, in-app billing, Play Services or Firebase dependencies are introduced
  by the Android packaging. `allowBackup=false`; private internal storage only. The Java
  code calls `Process.killProcess` in `onDestroy` after native shutdown because Winit is
  one event loop per process in the dedicated `:tv` process.
- **Size:** the ARM64 APK includes libmpv; `target/android-tv` downloads are cached
  outside git. The workflow limit and IzzyOnDroid's 30 MB per-APK limit are checked
  against the actual build below.

## Platform changes requiring a separate decision (feasibility only)

These are not implemented:

1. **Android App Bundle for Play (and optionally Amazon):** add a Gradle module or
   validated `bundletool`-based builder producing a signed AAB, with
   `bundletool validate`, and install/split testing on TV emulator/device. Keep the
   current owner-signed APK path for direct distribution until AAB parity is verified.
2. **32-bit + 64-bit native support:** add `armeabi-v7a` Rust/NDK build plus an
   armeabi-v7a libmpv (source build or verified prebuilt with matching license notices),
   then produce universal/multi-ABI APK/AAB. Needed for Play TV TV-G6 and older 32-bit
   Fire TV hardware; requires architecture, license and device-testing work.
3. **Target API 36 / Fire OS 16:** compile against Android 16 (platform 36), update
   targetSdk, implement/test edge-to-edge insets and predictive back behavior, verify
   16 KB native libraries, TLS 1.2+ and background/passthrough behavior, then test on a
   Fire OS 16 device. Current API 34 is acceptable for Play TV and Fire OS 7/8/14, but
   not Fire OS 16.
4. **Android credential persistence:** the Android client is currently a preview that is
   expected to require sign-in again after restart. `crates/kattri-platform/src/os_credentials.rs`
   installs Windows, macOS and Linux stores but returns `Unsupported("credential store")`
   for Android, so "stay signed in" tokens are memory-only there. Store-quality TV
   playback and TV-LC guidance expect returning users to stay signed in securely.
   Implement Android Keystore-backed credential storage (not plaintext in private files)
   and test process death, reboot and update before store submission.
5. **Play signing/cross-store strategy:** decide whether to upload the owner key as the
   Play app signing key (keeping one certificate where possible), or distribute the
   Play-signed universal APK from Play Console on GitHub/Izzy, and document that
   Amazon-signed and F-Droid-signed builds are separate certificate identities.
6. **Vega OS client:** separate VPKG app/architecture if desired; see above.
7. **Phone/tablet client variant:** separate UI/manifest/API 36 track if desired.

## Validation record

Validated locally on Windows on 2026-12-15. No physical Android TV/Fire TV or emulator
was available, and no remote GitHub workflow run or store upload was performed.

**Unit tests:** `python -m unittest discover -s packaging/android-tv -p "test_*.py" -v`
ran 10 tests, all passing (versionCode ordering/rejection, `CARGO_JOBS`, manifest app
ID/TV features, debug and release signing inputs, Fastlane limits/images/changelog).
`python -m py_compile` passed for `build.py` and `test_build.py`.

**Owner-signed path with an ephemeral test key:**

- A throwaway RSA 4096 PKCS12 keystore was generated in
  `%TEMP%\opencode\jetfin-android-test-key/` outside the checkout, used only for this
  validation and deleted afterward. No production key or password was used.
- Command shape: `build.py --signing release --profile release --abi arm64-v8a
  --keystore <external temp path> --key-alias jetfin-tv-test`, with
  `JETFIN_ANDROID_KEYSTORE_PASSWORD`, `JETFIN_ANDROID_KEY_PASSWORD` and
  `JETFIN_ANDROID_CERT_SHA256` in the environment and
  `JETFIN_ANDROID_CARGO_JOBS=1`. The first attempt with the default `-j 2` hit a Windows
  `rustc` memory-allocation failure while other builds were using the host; retrying with
  the new jobs override succeeded. This is a host-memory constraint, not an APK/signing
  failure.
- Output: `target/android-tv/Jetfin-TV-1.0.12-arm64-v8a.apk`,
  **29,215,247 bytes** (29.22 MB decimal, 27.86 MiB), SHA-256
  `0205dee5dcfbfc5326a0e48c8ffb0402c14a02bda0ddd6fd15bf0bcfdc84a2d4`.
- `apksigner verify --verbose --print-certs`: verified; APK Signature Scheme v3 `true`,
  v1/v2/v3.1/v4 `false` (expected default selection with minSdk 28), 1 signer, DN
  `CN=Jetfin TV Ephemeral Test`, RSA 4096, certificate SHA-256
  `4f12e09e79cc5837173c1557de46a8e16f9b14f9ef51d794f46d605fe3feee3a`, matching the
  expected-fingerprint guard.
- `aapt2 dump badging`: package `org.jetfin.tv`, versionCode `1000012`, versionName
  `1.0.12`, minSdk `28`, targetSdk `34`, compileSdk `34`, native-code `arm64-v8a`,
  Leanback launchable activity, `android.software.leanback` required, touchscreen/camera/
  microphone/faketouch/GPS/telephony/NFC/portrait marked not required, only `INTERNET`
  permission.
- `zipalign -c -P 16 4` exited 0 ("Verification successful").
- 16 KB ELF alignment: `llvm-readelf -lW` showed every `LOAD` segment at `Align 0x4000`
  in `libjetfin_tv.so` (AArch64, 4 LOAD segments) and in libmpv 0.41.0 from the pinned
  archive (3 LOAD segments). Both native libraries are deflated in the APK
  (`extractNativeLibs=true`).
- APK contents included `classes.dex`, `lib/arm64-v8a/libjetfin_tv.so`,
  `lib/arm64-v8a/libmpv.so`, `assets/licenses/jetfin.txt`,
  `assets/licenses/rust-crates.txt`, 16 libmpv license/notice files and
  `assets/licenses/libmpv/source.txt`.
- **IzzyOnDroid size:** 29,215,247 bytes is below its 30 MB limit, with only about
  0.78 MB decimal headroom.

**Preserved debug path:** running the default command (`--profile release`, no `--signing`
argument) produced `target/android-tv/Jetfin-TV-1.0.12-arm64-v8a-debug.apk`,
**29,211,151 bytes**, SHA-256
`c2a7530e04ad59b2e061deb2753d2478dda9cd42cd007f44b73f3c33fb4a7ca5`, signed with a newly
generated local debug certificate (DN `CN=Jetfin TV Debug`, RSA 2048, certificate SHA-256
`1f3d81f994ae040ced9b661d279cd9b0a4542667edda3a0fa4622b87d82d1ac2`), same package and
versionCode, `zipalign -c -P 16 4` exit 0. The production and debug APKs have different
certificates, so they cannot update each other.

**Not validated:** installation/launch, remote D-pad, on-screen keyboard, real Jellyfin
TLS/login, libmpv decode/playback or suspend/resume on any Android TV/Fire TV device;
real owner signing key; GitHub Actions execution (secrets, SDK install, checksum upload);
AAB generation; 32-bit native build; Vega OS; real TV screenshots; any store review.

## Primary sources checked (2026-12-15)

- Google Play target API requirements, Android TV table:
  https://support.google.com/googleplay/android-developer/answer/11926878?hl=en
- Google Play AAB requirement for new apps and TV updates:
  https://support.google.com/googleplay/android-developer/answer/9844279?hl=en
- Android multi-platform (TV) quality guidelines, including AAB, screenshots, hardware,
  D-pad and TV-G6 32/64-bit + 16 KB requirement:
  https://support.google.com/googleplay/android-developer/answer/18058043?hl=en
- Android TV app quality tiers (TV-G1..G6, TV-LC, launch/stability):
  https://developer.android.com/docs/quality-guidelines/tv-app-quality
- Google Play preview assets (icon, feature graphic, TV banner, TV screenshots):
  https://support.google.com/googleplay/android-developer/answer/9866151?hl=en
- Google Play App Signing (upload/app signing keys, changes before rollout, universal
  APK for other stores):
  https://support.google.com/googleplay/android-developer/answer/9842756?hl=en
- Play Console registration fee and personal-account testing:
  https://support.google.com/googleplay/android-developer/answer/6112435?hl=en and
  https://support.google.com/googleplay/android-developer/answer/14151465?hl=en
- Google Play AI-Generated Content policy:
  https://support.google.com/googleplay/android-developer/answer/13985936?hl=en and
  https://support.google.com/googleplay/android-developer/answer/14094294?hl=en
- Amazon Appstore submission, signing wrapper and size guidance:
  https://developer.amazon.com/docs/app-submission/understanding-submission
- Amazon Fire OS API-level/targetSdk table and Fire TV filtering:
  https://developer.amazon.com/docs/app-submission/device-filtering-and-compatibility
- Amazon Fire OS versions and devices/identify list:
  https://developer.amazon.com/docs/fire-tv/fire-os-overview and
  https://developer.amazon.com/docs/device-specs/identify-fire-tv-devices
- Amazon Fire OS 16 target/behavior changes:
  https://developer.amazon.com/docs/fire-tv/fire-os-16
- Amazon submission requirements, release tracks, device selection and app bundles:
  https://developer.amazon.com/docs/app-submission/submitting-apps-to-amazon-appstore,
  https://developer.amazon.com/docs/app-submission/add-release-details,
  https://developer.amazon.com/docs/app-submission/presubmission-checklist and
  https://developer.amazon.com/docs/app-submission/app-bundles
- Amazon Vega OS porting limits and submission format:
  https://developer.amazon.com/docs/adbt/port-fire-os-app-to-vega and
  https://developer.amazon.com/docs/app-submission/submitting-apps-to-amazon-appstore
- Amazon Appstore Content Policy (no separate AI-code rule located in the Policy Center):
  https://developer.amazon.com/docs/policy-center/understanding-content-policy and
  https://developer.amazon.com/docs/policy-center/restricted-content
- F-Droid Inclusion Policy and Quick Start (FLOSS toolchain, trusted sources, source
  builds, reproducible-build signing, metadata):
  https://f-droid.org/docs/Inclusion_Policy/ and
  https://f-droid.org/en/docs/Submitting_to_F-Droid_Quick_Start_Guide/
- F-Droid Fastlane metadata:
  https://f-droid.org/docs/All_About_Descriptions_Graphics_and_Screenshots/
- F-Droid build metadata (update checks and version extraction):
  https://f-droid.org/docs/Build_Metadata_Reference/
- F-Droid proposed interim generative-AI policy (proposal, not verified as adopted):
  https://gitlab.com/fdroid/admin/-/work_items/699
- IzzyOnDroid App Inclusion Policy (signing, releases, size, AI policy):
  https://izzyondroid.org/docs/general/AppInclusionPolicy/
- IzzyOnDroid Fastlane and new-inclusion review notes:
  https://izzyondroid.org/docs/general/Fastlane/ and
  https://izzyondroid.org/contributing/NewAppInclusions/
- Obtainium tracking documentation:
  https://wiki.obtainium.imranr.dev/app_tracking/
- Downloader by AFTVnews listing / sideload workflow:
  https://www.amazon.com/AFTVnews-com-Downloader/dp/B01N0BP507 and
  https://www.aftvnews.com/sideload-apk-app-amazon-fire-tv-stick-lite-cube-edition-firestick-downloader/
- `apksigner` password input formats and verification options:
  https://developer.android.com/tools/apksigner
