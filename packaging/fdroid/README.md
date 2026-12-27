# F-Droid packaging notes (draft, disabled)

This directory contains draft F-Droid main-repository metadata and an unvalidated
source-only offline recipe for the Android TV app `org.jetfin.tv`.

- `org.jetfin.tv.yml` and `recipes/proposed-build-metadata.yml` are parsed-equal
  draft metadata pinned to `v1.0.14` / `versionCode 1000014`. Both are disabled at
  top level (`Disabled:`) and build level (`disable:`), and have not been validated
  with `fdroid lint` or `fdroid build`/the F-Droid buildserver.
- `recipes/` contains the source build steps and static tests; see
  [`recipes/README.md`](recipes/README.md) for pins, research and caveats.

## Implemented locally

1. **Unsigned APK output.** `packaging/android-tv/build.py --signing unsigned`
   skips debug/release keystores and `apksigner`, emits an aligned
   `target/android-tv/Jetfin-TV-<version>-<abi>-unsigned.apk`, and never prints
   a signer fingerprint. F-Droid's buildserver is expected to sign this unsigned
   APK with the F-Droid key. Unit-tested; no full unsigned APK build was run on
   this host.
2. **Offline cache support in `build.py`.** `--offline` (or
   `CARGO_NET_OFFLINE=true`) forbids artifact downloads and passes `--offline`
   to every `cargo rustc`. `--artifact-dir DIR` (or
   `JETFIN_ANDROID_ARTIFACT_DIR=DIR`) serves SHA-256-verified cached artifacts
   before any network fetch. Normal debug/release defaults remain unchanged.
3. **Source-only offline recipe.**
   - `recipes/verifier/build_verifier_aar.py` rebuilds
     `rustls-platform-verifier-0.2.0.aar` from pinned upstream Kotlin/resource
     source at commit `252e25161a91af476cbea620e29d277592d27ec7` using pinned
     Kotlin compiler `2.2.10`; it no longer needs the raw GitHub AAR.
   - `recipes/libmpv/build_libmpv_android.sh` drives the pinned MIT
     `jason-yau/mpv-prebuilt` harness to build LGPL libmpv/FFmpeg/libplacebo/
     dav1d etc. from SHA-256-pinned source tarballs, checks ARM ELF/16 KiB
     `PT_LOAD` alignment, and stages the archive names `build.py` expects.
   - `recipes/fetch_kotlin_stdlib.sh` stages pinned Maven Central
     `kotlin-stdlib-2.2.20.jar`.
   - `recipes/bootstrap_sources.sh --with-kotlin` fetches the pinned upstream
     checkouts and Kotlin compiler; it now locates the compiler regardless of
     whether the zip extracts to `kotlinc/` or `kotlin-2.2.10/`.
   - `recipes/vendor_cargo.sh` runs `cargo vendor --locked --versioned-dirs`
     and writes `target/fdroid/cargo-home/config.toml` so `CARGO_HOME` points
     `--offline` Cargo at vendored crates.
   - `recipes/build_offline.py` replaces `build.py`'s `fetch()` with a
     network-free adapter backed by staged `SHA256SUMS`, injects `--offline`,
     `--artifact-dir` and `--signing unsigned`, and rejects any other signing
     mode.
4. **Metadata integration.** Both metadata files reference the source recipe
   commands, Cargo vendoring (`CARGO_HOME=...`), unsigned output and
   `output: target/android-tv/Jetfin-TV-1.0.14-arm64-v8a-unsigned.apk`. They
   run from the repository root (no `subdir`). A draft `sudo:` apt package list
   is included for native build tools but is unvalidated.
5. **Validator scope.** `recipes/validate_recipes.py` checks only the F-Droid
   recipe/metadata plus relevant `android-tv` pins; it no longer reads or
   depends on `packaging/snap` or `packaging/stores/nix`.

## Local commands

```sh
python packaging/fdroid/recipes/validate_recipes.py
python -m unittest discover -s packaging/fdroid/recipes/tests -p "test_*.py" -v
python -m unittest discover -s packaging/android-tv -p "test_*.py" -v
```

Static validation on this Windows host (2026-12-26) passed: `26` Android TV
unit tests, `17` recipe unit tests, and the validator (`5 passed, 0 failed,
3 notes`; notes are the commit placeholder and unrun fdroidserver lint/build).
As an additional local check, `cargo vendor --locked --versioned-dirs --offline`
staged the full `Cargo.lock` crate set into a temporary ignored directory and
`cargo metadata --offline --locked` succeeded with a temporary vendored-source
`CARGO_HOME`; the temporary vendor directory was then removed. The shell
scripts were syntax-checked with `bash -n`. No Android NDK/SDK, Kotlin
compiler, F-Droid build, or APK build was run.

Example future source-only build (requires Linux, SDK/NDK, Rust, JDK, etc.):

```sh
bash packaging/fdroid/recipes/bootstrap_sources.sh --with-kotlin
bash packaging/fdroid/recipes/fetch_kotlin_stdlib.sh
bash packaging/fdroid/recipes/vendor_cargo.sh
bash packaging/fdroid/recipes/libmpv/build_libmpv_android.sh --fetch-only --ndk "$ANDROID_NDK_HOME"
python3 packaging/fdroid/recipes/verifier/build_verifier_aar.py \
  --upstream-dir target/fdroid/src/rustls-platform-verifier \
  --kotlinc target/fdroid/tools/kotlin-2.2.10/bin/kotlinc \
  --android-jar "$ANDROID_HOME/platforms/android-34/android.jar"
bash packaging/fdroid/recipes/libmpv/build_libmpv_android.sh \
  --ndk "$ANDROID_NDK_HOME" --arch arm64 --skip-download
(cd target/fdroid/artifacts && sha256sum \
  rustls-platform-verifier-0.2.0.aar \
  kotlin-stdlib-2.2.20.jar \
  libmpv-0.41.0-android-arm64-lgpl-20260906162952.tar.gz > SHA256SUMS)
CARGO_HOME="$PWD/target/fdroid/cargo-home" \
  python3 packaging/fdroid/recipes/build_offline.py \
  --artifacts target/fdroid/artifacts \
  --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME" \
  --profile release --signing unsigned --abi arm64-v8a --offline
```

## Exact remaining blockers (keep disabled until proven)

1. **No Linux/buildserver validation of source builds.** This checkout is on
   Windows without an Android NDK; `build_libmpv_android.sh`,
   `build_verifier_aar.py` against real `kotlinc`/`android.jar`,
   `vendor_cargo.sh`, the SHA-256 offline wrapper and a complete unsigned APK
   build have only had static/unit checks, not end-to-end execution.
2. **Prebuild network/cache policy and toolchain.** `prebuild` fetches GitHub
   checkouts, the ~78 MB Kotlin compiler, Maven Central kotlin-stdlib, crates.io
   Cargo sources and 28 libmpv/FFmpeg sources. The F-Droid buildserver must allow
   these fetches (or they must move to a reviewed srclib/cache), and provide
   Rust `1.99.1` with `aarch64-linux-android`, JDK 17, SDK platform 34,
   build-tools 36.1.0, NDK `27.0.12077973`, meson/ninja/cmake/autoconf/
   automake/libtool/nasm/pkg-config/python3-jinja2/Pillow and `cargo-c` for
   libdovi. The draft `sudo` apt list omits `cargo-c` and is unverified.
3. **Unsigned output/signing path.** `--signing unsigned` is unit-tested only;
   the actual F-Droid unsigned APK handoff, alignment/signing by fdroidserver,
   and APK contents have not been exercised. F-Droid's key is a separate
   certificate from the owner-signed GitHub APK, so switching loses app data
   unless reproducible builds are established.
4. **Native source equivalence/provenance.** Source-rebuilt libmpv/verifier
   artifacts intentionally do not match the prebuilt SHA-256 constants in
   `build.py`; they are verified by staged `SHA256SUMS` in
   `build_offline.py`. Their runtime behavior, ABI/16 KiB alignment, license
   asset contents and exact source tarball availability still need Linux testing.
   The ARMv7/universal source path is not in the draft metadata and
   `build.py`'s ARMv7 `source.txt` still names the old `media-kit` prebuilt
   release.
5. **Revision/update tracking.** `commit:` is an explicit placeholder: recipe
   files are uncommitted and the `v1.0.14` tag predates them, so a new commit/tag
   SHA is required. `versionCode` is computed by `build.py` and passed to
   `aapt2` rather than read from `AndroidManifest.xml`; `UpdateCheckMode: Static`
   /manual build blocks remain until a validated extraction path exists.
6. **Metadata and device validation.** Neither metadata file has been linted or
   built with fdroidserver, and the draft cannot be submitted while disabled.
   Physical Android TV/Fire TV playback and real hardware TV screenshots remain
   missing, and F-Droid's current inclusion/AI policy review should be rechecked
   before submission.
