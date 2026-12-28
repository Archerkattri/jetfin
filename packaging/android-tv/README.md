# Jetfin for Android TV

This preview uses Jetfin's Rust egui client and libmpv renderer inside an Android
NativeActivity. It shares the desktop app's theme, top bar, hero, details,
settings, and player components with 10-foot TV zoom and spacing, not a separate
Android UI. It appears in the TV launcher as **Jetfin**. The D-pad and select
button drive the same controls as the desktop keyboard. Press Select in a
focused text field to bring up the remote keyboard. Back dismisses the keyboard
or closes the current view, and leaves Jetfin from the home screen.

## Download

[Jetfin 1.0.14](https://github.com/Archerkattri/jetfin/releases/tag/v1.0.14) includes
two owner-signed APKs with SHA-256 checksums. Choose ARM64 for a 64-bit TV or
universal for a TV with a 32-bit ARM operating system. A debug build uses a
different signing key. Moving from debug to release requires an uninstall and
removes local app data.

This checkout targets 1.0.15. See [stores and availability](../../README.md#channels)
for submission status.

## Build a sideloadable APK

Install Python 3.11 or newer with Pillow, JDK 17, Android SDK Platform 34,
Build Tools 36.1.0, and NDK 27.0.12077973. From the repository root:

```sh
rustup target add aarch64-linux-android
python packaging/android-tv/build.py --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME"
```

The default output in `target/android-tv/` is debug-signed for sideloading and targets
64-bit ARM TVs running Android 9 (API 28) or newer. The build caches its downloads
in that same directory and checks their SHA-256 digests before using them.
The libmpv archive carries its license notices in the APK.

For an owner-signed production APK, pass `--signing release --profile release` with
a keystore outside the checkout, key alias and password environment variables; see
[the distribution runbook](DISTRIBUTION.md) for signing inputs, versioning, GitHub
APK/checksum configuration, sideloading and store blockers and feasibility notes.
Pass `--signing unsigned` to emit an aligned unsigned APK named
`Jetfin-TV-<version>-<abi>-unsigned.apk` for an external signer such as F-Droid; no
owner or debug key is read and `apksigner` is not run. The draft F-Droid source recipe
and disabled metadata live in [`../fdroid/`](../fdroid/README.md).

The same ARM64 APK is intended for Fire TV (Fire OS 7, 8, and 14) devices with API 28+,
the Leanback launcher, OpenGL ES 3.0, and 64-bit ARM. Fire TV hardware has not been
validated yet. It is not for Vega OS Fire TV devices, which cannot install Android APKs.
See the distribution runbook for Fire TV installation and compatibility checks.

For a UI build on an x86-64 emulator, install `x86_64-linux-android` with rustup
and pass `--abi x86_64`. The default x86-64 build omits libmpv. Add
`--emulator-playback --signing debug` to bundle native x86-64 libmpv for playback
tests without ARM translation. For offline builds, include `default-x86_64.jar`
from the same media-kit v1.1.11 release as the ARMv7 library in the artifact
directory. The builder checks its SHA-256. This option is limited to debug
signing and leaves the universal APK's ARM targets unchanged.

## Preview limits

Jetfin uses private Android storage for settings and caches. Android credential
storage, app-store distribution, and the desktop update installer are outside
this preview. Expect to sign in again after restarting the app. Playback stops
when Android destroys the application surface during suspension. Jetfin keeps
the current session and page while the EGL context survives. If the driver
cannot retain or restore that context, Jetfin starts a fresh UI.
