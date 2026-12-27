# F-Droid recipe plan and scripts for Jetfin (Android TV)

This directory holds the research result and source-build recipe pieces for the
F-Droid blockers identified in `packaging/android-tv/DISTRIBUTION.md`
("F-Droid main" row):

1. `packaging/android-tv/build.py` downloads the
   `rustls-platform-verifier-0.2.0.aar` from `raw.githubusercontent.com`
   (not an F-Droid trusted Maven repository).
2. `build.py` downloads the prebuilt `libmpv` archives from GitHub Releases
   (`jason-yau/mpv-prebuilt` for ARM64, `media-kit/libmpv-android-video-build`
   for ARMv7), which F-Droid will not accept as binaries; they must be built
   from source with the build toolchain.

The Android build now also supports `--signing unsigned` (aligned
`Jetfin-TV-<version>-<abi>-unsigned.apk`, no keystore or `apksigner`) plus
`--offline`/`--artifact-dir`; see `packaging/android-tv/build.py` and
`packaging/android-tv/test_build.py`. Nothing here was submitted to F-Droid.

## Status (read this before claiming anything works)

| Piece | Status in this environment |
| --- | --- |
| `sources.toml` pins | Researched and recorded from repo files, Cargo cache, GitHub release metadata and the pinned upstream harness. Not a build. |
| `verifier/build_verifier_aar.py` | Written and unit-tested for its pure AAR/zip helpers only. **Not run against kotlinc 2.2.10 / android.jar** (no Kotlin compiler or Android SDK on this host). |
| `libmpv/build_libmpv_android.sh` | Written; shell syntax checked with `bash -n`. **Not run**: Windows host, no Android NDK, no meson/ninja, no Linux cross-build. |
| `bootstrap_sources.sh`, `fetch_kotlin_stdlib.sh` | Written; syntax checked with `bash -n`. **Not run** (no network fetch for these toolchains/checkouts was performed). Kotlin extraction handles both common top-level zip layouts. |
| `vendor_cargo.sh` | Written; syntax checked with `bash -n`. The underlying `cargo vendor --locked --versioned-dirs --offline` command staged the `Cargo.lock` set into a temporary ignored dir, and `cargo metadata --offline --locked` succeeded with a temporary vendored-source `CARGO_HOME` on this Windows host; the shell script itself was **not run end-to-end** into an APK/F-Droid build. |
| `build_offline.py` | Wrapper written; checksum-fetch, argument injection (`--offline`, `--artifact-dir`, `--signing unsigned`) and fetch-keyword compatibility unit-tested. **Not run through an actual APK build.** |
| `org.jetfin.tv.yml`, `proposed-build-metadata.yml` | Parsed-equal disabled drafts referencing the source recipe and unsigned output; YAML-parsed and checked by the validator. **Not checked with `fdroid lint`/`fdroid build`.** |
| F-Droid inclusion itself | Not requested; physical TV/Fire TV validation, real TV screenshots and maintainer review are still open. |

The environment is Windows; the only verification done was static Python and
shell/YAML/TOML checks plus the repository tests listed at the end. The
validator intentionally checks only the F-Droid recipe/metadata and relevant
`android-tv` pins; it does not read `packaging/snap` or `packaging/stores/nix`.

## 1. Replacing the rustls-platform-verifier AAR from raw.githubusercontent.com

### What is in the Cargo cache / vendor and what is not

Checked on this host (2026-12-26):

- `~/.cargo/registry/src/index.crates.io-*/rustls-platform-verifier-0.7.1/`
  is the Rust crate (pinned in `Cargo.lock` with checksum
  `1167586491e2b18b8bfbb293e8180ec17c201c4f076d7cb3070ca964e7598f98`). It
  contains `src/android.rs` JNI glue and `src/verification/android.rs`, but no
  AAR and no Kotlin. `Cargo.toml` only depends on
  `rustls-platform-verifier-android = "0.2.0"` for `target_os = "android"`.
- `~/.cargo/registry/src/index.crates.io-*/rustls-platform-verifier-android-0.2.0/`
  (pinned in `Cargo.lock`, checksum
  `eec689c0bc40ff2458a5977b6619cb718087084a18e02a131c599b62d05e1a5f`) contains
  only `src/lib.rs`, which is documentation explaining that the crate is a
  version-sync shim and the actual JVM component is a separately published AAR
  on the upstream repository's `maven-archive` Git branch. It embeds no AAR.
- `.cargo_vcs_info.json` in both cached crates records the same upstream commit,
  `252e25161a91af476cbea620e29d277592d27ec7`.
- `packaging/flatpak/cargo-sources.json` only vendors the two crates.io crates
  above; it does not contain the AAR either.
- Therefore the AAR **cannot** be replaced by extracting it from the Cargo cache
  or Cargo vendor. It must be compiled from the upstream Kotlin/resource source
  at that commit.

The upstream source at `252e25161a91af476cbea620e29d277592d27ec7` contains:

- `android/rustls-platform-verifier/src/main/java/org/rustls/platformverifier/CertificateVerifier.kt`
  (SHA-256 `251031aec27214398328c4755744cd3274c54e9d51e10952712bcd5ba64bc4ed`)
- `android/rustls-platform-verifier/src/main/res/xml/network_security_config.xml`
  (SHA-256 `a81434f9139f3780412c358d1cc782fe25339182d3dc141b35413f23d2b29f6a`)
- `android/rustls-platform-verifier/src/main/AndroidManifest.xml`
  (SHA-256 `a5c52c41bc88c56b64219e557c289b960dd6cf5e69ac8bc0a21abaefe95b6124`)

The published AAR (SHA-256
`aa021794230fbc2f0be355999e2cf67398dd563de066a2e17001ffbd0b69101b`, 10,295
bytes) was inspected in the temp directory: its entries are `AndroidManifest.xml`,
`classes.jar` (three classes: `CertificateVerifier`, `StatusCode`,
`VerificationResult`), `res/xml/network_security_config.xml`, `R.txt`, and
`META-INF/com/android/build/gradle/aar-metadata.properties`. Its
`network_security_config.xml` is byte-identical to the checked-in upstream file
at the pinned commit. Upstream `android/gradle/libraries.versions.toml` pins
Kotlin `2.2.10`, AGP `8.3.2`, compileSdk 33, minSdk 22, JVM target 1.8; the
release AAR was minified with R8 (which inlined/removed `BuildConfig.TEST`
and the test-only methods).

### Exact source-build steps used by `verifier/build_verifier_aar.py`

`build.py` only consumes two members of the AAR: `res/xml/network_security_config.xml`
and `classes.jar` (dexed with `d8`). The script rebuilds those from source
without Gradle/AGP/R8:

1. Obtain upstream checkout at commit
   `252e25161a91af476cbea620e29d277592d27ec7` (e.g.
   `bash packaging/fdroid/recipes/bootstrap_sources.sh`, or `git clone` +
   checkout that SHA); the script verifies the three file SHA-256 pins and, if
   `.git` exists, `git rev-parse HEAD`.
2. Use Kotlin compiler `2.2.10` (upstream pin), digest
   `302d1d8e671e5c3207e6ed62ff11fb555462a628e22a1158254dcaaf7e7394bc` from
   `https://github.com/JetBrains/kotlin/releases/download/v2.2.10/kotlin-compiler-2.2.10.zip`
   (about 78 MB; `bootstrap_sources.sh --with-kotlin` downloads and checks it).
3. Generate `org/rustls/platformverifier/BuildConfig.java` with
   `TEST = false` (the release flavor) and compile it with `javac --release 8`.
4. Compile `CertificateVerifier.kt` with:
   `kotlinc -jvm-target 1.8 -no-stdlib -no-reflect -classpath <android-34/android.jar>:<kotlin-stdlib.jar>:<classes> -d <classes> CertificateVerifier.kt`
5. Deterministically zip the `.class` files into `classes.jar`, then assemble
   the AAR with `AndroidManifest.xml` (package `org.rustls.platformverifier`,
   minSdk 22 — matching the published AAR), `classes.jar`, the upstream
   `res/xml/network_security_config.xml`, `R.txt`, and the AAR metadata.

Exact command after staging the checkout and toolchain:

```sh
python3 packaging/fdroid/recipes/verifier/build_verifier_aar.py \
  --upstream-dir target/fdroid/src/rustls-platform-verifier \
  --kotlinc target/fdroid/tools/kotlin-2.2.10/bin/kotlinc \
  --android-jar "$ANDROID_HOME/platforms/android-34/android.jar" \
  --output target/fdroid/artifacts/rustls-platform-verifier-0.2.0.aar
```

Honest caveats:

- This was **not run** here. Only `make_classes_jar`, `create_aar_bytes`,
  `kotlinc_command` and the source-hash checks are exercised by unit tests.
- The rebuilt AAR will not hash to `aa0217...` (different zip bytes and no R8).
  That is why `build_offline.py` reads digests from the staged `SHA256SUMS`
  instead of `build.py`'s hardcoded AAR digest. The rebuilt AAR is not claimed
  to be reproducible byte-for-byte with the upstream AAR.
- Debug/unminified compilation keeps `BuildConfig` and test-only method bodies
  (all gated on `TEST=false`). Upstream R8 removed them. If a reviewer requires
  the minified shape, add an R8/ProGuard step or match upstream's Gradle build;
  that is not done here.
- Verify after the first real build with `javap`/`dexdump` that
  `org.rustls.platformverifier.CertificateVerifier.verifyCertificateChain`
  still has the static signature the JNI code in
  `rustls-platform-verifier-0.7.1/src/verification/android.rs` calls. The
  Kotlin source marks it `@JvmStatic`; compile output should keep the static
  bridge. Not exercised yet.

## 2. Source-building libmpv/FFmpeg for Android

### Current prebuilts in `build.py`

- ARM64: `libmpv-0.41.0-android-arm64-lgpl-20260906162952.tar.gz`
  (SHA-256 `6a3bbe267fce5893babaf39a03346cabd4e3bc2a57c5c1a402f879bf774b6993`)
  from `jason-yau/mpv-prebuilt` release `20260906162952`; `build.py` copies
  `*/lib/libmpv.so` and `*/licenses/*` from this tar.
- ARMv7 (universal builds): `default-armeabi-v7a.jar` (SHA-256
  `a9926cb4f8f42032769d411390b812f08a10a8048c67518e1e325803468da047`) from
  `media-kit/libmpv-android-video-build` v1.1.11; `build.py` expects
  `lib/armeabi-v7a/libmpv.so` in the jar.

### Reproducible acceptable route chosen

`jason-yau/mpv-prebuilt` tag `20260906162952` is the MIT-licensed build harness
that produced the existing ARM64 archive. Its source pins are recorded in its
`config/versions.env` and every tarball is SHA-256 checked by its
`scripts/download.sh`. It is pinned by full commit
`2da537b8e25b875bed911cb9058785d9a77f13e9`; `sources.toml` also pins the
SHA-256 of its `config/versions.env` and six build scripts. Using that pinned
harness rebuilds **FFmpeg 9.0.1, mpv 0.41.0, dav1d 1.5.4, libplacebo 7.360.1,
libass 0.17.5, FreeType 2.14.3, HarfBuzz 14.4.0, FriBidi 1.0.16, mbedTLS 3.6.7,
libxml2 2.15.3, zlib 1.3.2, libpng 1.6.58, uchardet 0.0.8, libiconv 1.18,
Vulkan headers/loader 1.4.321, lcms2 2.17, libdovi 3.3.2, shaderc 2025.4
(glslang/SPIRV-Headers/SPIRV-Tools), glad, fast_float, xxhash and libdisplay-info
0.3.0** from source with `-Dgpl=false` / FFmpeg `--disable-gpl
--disable-nonfree` (LGPL-2.1-or-later). All 28 source pins are mirrored in
`sources.toml` with SHA-256 for review; the harness's own `download.sh` checks
the same values before extraction.

Harness Android configuration (from its pinned scripts, not rewritten here):
NDK clang via `ANDROID_NDK_HOME`, `--target-os=android --enable-cross-compile`,
FFmpeg `--enable-jni --enable-mediacodec --enable-hwaccels --enable-vulkan
--enable-neon` for arm64/armv7, `--disable-gpl --disable-nonfree
--enable-version3` (LGPL), static linking of dependencies, and linker flag
`-Wl,-z,max-page-size=16384`. mpv is built `-Dgpl=false -Dlibmpv=true
-Dcplayer=false -Degl=disabled -Degl-android=enabled -Dopensles=enabled
-Dandroid-media-ndk=enabled -Dshaderc=disabled -Dspirv-cross=disabled` (the
harness's Android branch). The script validates the built ELF is AArch64/ARM
and every `PT_LOAD` is aligned to at least 16 KiB, and that `licenses/` entries
exist for `build.py` to copy.

Exact commands (Linux build host):

```sh
# 1. Network fetch of pinned source trees (once).
bash packaging/fdroid/recipes/bootstrap_sources.sh
# 2. Optional in F-Droid prebuild: fetch + SHA-256 verify every tarball.
bash packaging/fdroid/recipes/libmpv/build_libmpv_android.sh \
  --ndk "$ANDROID_NDK_HOME" --fetch-only
# 3. Compile LGPL libmpv from the verified archives.
bash packaging/fdroid/recipes/libmpv/build_libmpv_android.sh \
  --ndk "$ANDROID_NDK_HOME" --arch arm64 --skip-download
```

Outputs in `target/fdroid/artifacts/`:

- `libmpv-0.41.0-android-arm64-lgpl-20260906162952.tar.gz` — same name and
  layout that `build.py` expects (`<top>/lib/libmpv.so`, `licenses/*`).
- If `--arch armv7` (or `both`) is used, the harness also writes the ARMv7 tar
  and the script repacks its `libmpv.so` into `default-armeabi-v7a.jar` with
  `lib/armeabi-v7a/libmpv.so`, matching `build.py`'s universal path.

Host requirements (from the harness's pinned Android CI workflow): Linux,
Android NDK (`ANDROID_NDK_HOME`; build.py pins NDK `27.0.12077973` for the APK,
while the harness CI used r29 — pass the same NDK you want to test),
`build-essential`, `cmake`, `pkg-config`, `python3`, `python3-jinja2`,
`ninja-build`, `autoconf`, `automake`, `libtool`, `nasm`, `cargo-c` (for
libdovi), Rust with Android targets for the build machine, and a C/C++
host compiler. `build.py` also requires JDK 17, Android SDK platform 34,
build-tools 36.1.0 with `aapt2`/`d8`/`zipalign`/`apksigner`, Python 3.11+ with
Pillow, and Rust 1.99.1 with `aarch64-linux-android`.

Honest caveats:

- **Not run here** (Windows host, no NDK/meson/toolchains; downloading a
  toolchain was out of scope). The script has only passed `bash -n`.
- The harness was pointed at NDK `r27`/SDK API 28 instead of its CI's NDK r29 /
  API 21 in our invocation; the Android cross-build with those exact versions is
  unvalidated.
- `build.py`'s ARMv7 branch writes a hardcoded upstream `source.txt` pointing to
  the old `media-kit` prebuilt. A rebuilt ARMv7 jar should have that attribution
  updated by the owner of `build.py`; the proposed F-Droid build ships only
  `arm64-v8a` to avoid this until then.
- `build.py`'s own pinned SHA-256 constants for the prebuilt archives do not
  match source-rebuilt archives; `build_offline.py` handles that for the
  offline build. The normal networked `build.py` path remains unchanged.
- LGPL compliance: the rebuilt archive carries license files from the harness;
  the F-Droid recipe should also make the exact source (pinned tarballs plus
  recipe scripts) available alongside distribution. The repository's existing
  `NOTICE`/license packaging already ships license texts in the APK.

## 3. Offline APK build wrapper and Cargo sources

`build_offline.py` imports `packaging/android-tv/build.py`, replaces only its
module-level `fetch()` with a network-free function that requires every
requested artifact to be present in the staging directory and listed in
`SHA256SUMS`, then forwards CLI arguments to `build.py`. It also injects
`--offline`, `--artifact-dir <artifacts>` and `--signing unsigned` when absent,
and refuses `--signing debug`/`--signing release`. `build.py` itself now has
native `--offline` and `--artifact-dir` support for its pinned prebuilt
artifacts; the wrapper exists because source-rebuilt verifier/libmpv artifacts
intentionally have different SHA-256 digests from those constants.

Cargo crates are staged with `vendor_cargo.sh`, which runs
`cargo vendor --locked --versioned-dirs` and writes a source-replacement config
at `target/fdroid/cargo-home/config.toml`. The offline APK build runs with
`CARGO_HOME="$PWD/target/fdroid/cargo-home"` so Cargo's `--offline --locked`
resolves only vendored crates.

```sh
bash packaging/fdroid/recipes/vendor_cargo.sh
python3 packaging/fdroid/recipes/build_offline.py \
  --artifacts target/fdroid/artifacts \
  --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME" \
  --profile release --signing unsigned --abi arm64-v8a
```

Staged artifacts required for `arm64-v8a` (the same names `build.py` requests):

- `rustls-platform-verifier-0.2.0.aar` (from `verifier/build_verifier_aar.py`)
- `kotlin-stdlib-2.2.20.jar` (from `fetch_kotlin_stdlib.sh`, Maven Central,
  SHA-256 `8836ccff...`, same as build.py)
- `libmpv-0.41.0-android-arm64-lgpl-20260906162952.tar.gz` (from
  `libmpv/build_libmpv_android.sh`)

Generate `SHA256SUMS` after the three build steps:

```sh
(cd target/fdroid/artifacts && sha256sum \
  rustls-platform-verifier-0.2.0.aar \
  kotlin-stdlib-2.2.20.jar \
  libmpv-0.41.0-android-arm64-lgpl-20260906162952.tar.gz > SHA256SUMS)
python3 packaging/fdroid/recipes/build_offline.py --artifacts target/fdroid/artifacts --check-staged
```

`HTTP(S)_PROXY` is irrelevant: the wrapper never calls `urllib`. It has not
been run through an actual APK build here.

## 4. Draft F-Droid metadata and remaining blockers

`packaging/fdroid/org.jetfin.tv.yml` and `proposed-build-metadata.yml` are
parsed-equal disabled drafts for fdroiddata `metadata/org.jetfin.tv.yml`, with
the source prebuild/build commands above and `--signing unsigned` output
`target/android-tv/Jetfin-TV-1.0.14-arm64-v8a-unsigned.apk`. They are
**not linted or built** with fdroidserver. Remaining items before enabling or
submitting:

- `Builds.commit` is still the explicit placeholder: it must be the full
  40-char SHA of the commit that adds these recipe files (the `v1.0.14` tag
  commit is `f0bf1f7ff3880285098dc444de90621255838079` but predates them).
- No Linux/buildserver proof exists for source-building libmpv/FFmpeg/
  libplacebo/dav1d, compiling the verifier AAR with real `kotlinc`/`android.jar`,
  vendoring Cargo crates, or producing/signing the unsigned APK. The current
  host is Windows with no NDK/Android SDK/Kotlin compiler.
- Confirm the F-Droid buildserver allows the network steps in `prebuild:` or
  replace them with F-Droid `srclibs`/pre-staged verified caches. Confirm the
  base image has Rust 1.99.1 with `aarch64-linux-android`, JDK 17, SDK 34,
  build-tools 36.1.0, meson/ninja/cmake/jinja2/autoconf/libtool/nasm/
  pkg-config/python3-pil and `cargo-c` for libdovi. The draft `sudo:` apt list
  covers the Debian tools but not `cargo-c` or Rust Android targets.
- Version tracking: `versionName` lives in `Cargo.toml`; `versionCode` is
  computed by `build.py` (`major*1_000_000 + minor*1_000 + patch`), not stored
  in `AndroidManifest.xml`. `UpdateCheckMode: Static` is used in the drafts;
  automatic updates need validated `UpdateCheckData`/`VercodeOperation` or
  manual build blocks per release.
- F-Droid signs with its own key; switching from the owner-signed GitHub APK
  loses Android app data unless reproducible builds are established. Decide
  before telling users to switch. The implemented `--signing unsigned` path is
  unit-tested only; no full APK build ran here.
- ARMv7/universal source builds are not in the draft metadata. The libmpv
  script can repack an ARMv7 jar, but `build.py`'s ARMv7 `source.txt` still
  names the old `media-kit` prebuilt release and should be corrected before
  shipping an ARMv7 F-Droid recipe.
- Real Android TV/Fire TV hardware validation and real 16:9 TV screenshots are
  still missing (see `packaging/android-tv/DISTRIBUTION.md`).
- F-Droid's published Inclusion Policy was checked earlier and had no
  AI-tooling clause; a GitLab proposal exists. Recheck before submitting.
  IzzyOnDroid has a separate AI-code eligibility policy.

## Files

| Path | Purpose |
| --- | --- |
| `sources.toml` | Pins, checksums, release metadata and provenance |
| `bootstrap_sources.sh` | Fetch pinned rustls verifier + mpv-prebuild harness (+ optional Kotlin 2.2.10 compiler) |
| `fetch_kotlin_stdlib.sh` | Fetch/verify Maven Central `kotlin-stdlib-2.2.20.jar` for offline staging |
| `vendor_cargo.sh` | Vendor `Cargo.lock` crates and write offline Cargo source-replacement config |
| `verifier/build_verifier_aar.py` | Compile verifier AAR from pinned upstream Kotlin/resource source |
| `libmpv/build_libmpv_android.sh` | Run pinned harness to source-build LGPL libmpv/FFmpeg for Android and stage expected artifacts |
| `build_offline.py` | Run `packaging/android-tv/build.py` against SHA-256-verified staged artifacts with forced offline/unsigned flags |
| `../org.jetfin.tv.yml` | Canonical draft F-Droid metadata (disabled, unsigned, source recipe) |
| `proposed-build-metadata.yml` | Parsed-equal draft metadata mirror (not submitted, not linted) |
| `validate_recipes.py` | Static validation of these recipes and metadata; independent of Snap/Nix |
| `tests/test_recipes.py` | Unit tests for pure helper functions and repo cross-checks |

Note: `.gitignore` has `**/*.md` with only a few explicit exceptions, so
`packaging/fdroid/README.md` and `packaging/fdroid/recipes/README.md` are
ignored by Git until the owner adds `.gitignore` exceptions. `.gitignore` was
not edited because it is outside this task's owned paths.

## Static validation run

Run from the repository root:

```sh
python3 packaging/fdroid/recipes/validate_recipes.py
python3 -m unittest discover -s packaging/fdroid/recipes/tests -p "test_*.py" -v
python3 -m unittest discover -s packaging/android-tv -p "test_*.py" -v
```

Actual results on the preparation host (Windows, Python 3.12.10, PyYAML 6.0.3),
2026-12-26 (re-run after the unsigned/recipe integration changes):

- `python packaging/fdroid/recipes/validate_recipes.py`: passed with no
  failures; the only notes are the explicit commit placeholder and that
  fdroidserver lint/build was not run. Shell syntax (`bash -n`) passed for
  `bootstrap_sources.sh`, `fetch_kotlin_stdlib.sh`, `vendor_cargo.sh` and
  `libmpv/build_libmpv_android.sh`.
- `python -m unittest discover -s packaging/fdroid/recipes/tests -p "test_*.py" -v`:
  passed. Covers source pins/cross-references, deterministic AAR helpers,
  `build_offline.py` SHA256SUMS/argument injection, metadata disabled/unsigned
  checks and validator Snap/Nix independence.
- `python -m unittest discover -s packaging/android-tv -p "test_*.py" -v`:
  passed, including `--signing unsigned`, output filename suffix and offline
  fetch tests.
- `cargo vendor --locked --versioned-dirs --offline <temporary-ignored-dir>`
  staged all `Cargo.lock` crates and `cargo metadata --offline --locked` passed
  with a temporary vendored-source `CARGO_HOME` (temporary dirs removed).

**Not run (and not claimed):** `build_verifier_aar.py` against real kotlinc or
`android.jar`; `bootstrap_sources.sh` with network; `vendor_cargo.sh` shell
script end-to-end; `build_libmpv_android.sh` against an Android NDK;
`build_offline.py` with `build.py`; any unsigned APK build; `fdroid lint`/
`fdroid build`; and the repository's full Rust `scripts/check.ps1` gate (no
Rust files were changed by this task).
