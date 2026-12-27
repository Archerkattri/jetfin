#!/usr/bin/env bash
# Build LGPL libmpv.so for Android from pinned source tarballs.
#
# This drives the pinned MIT-licensed jason-yau/mpv-prebuild harness (tag
# 20260906162952, commit 2da537b8e25b875bed911cb9058785d9a77f13e9). That is the
# exact harness and source pin set that produced the prebuilt Android archive
# packaging/android-tv/build.py uses today. All third-party tarballs are fetched
# and SHA-256 checked by the harness's download.sh from config/versions.env;
# sources.toml mirrors those pins and also pins the harness scripts themselves.
#
# Run on Linux with an Android NDK, meson,
# ninja, cmake, make, pkg-config, git, curl, tar, python3 + jinja2, autoconf,
# automake, libtool, cargo-c (for libdovi), and a Rust Android target.
#
# Usage:
#   bash packaging/fdroid/recipes/bootstrap_sources.sh
#   bash packaging/fdroid/recipes/libmpv/build_libmpv_android.sh \
#     --ndk "$ANDROID_NDK_HOME" --arch both
#
# Outputs in target/fdroid/artifacts (or --artifacts-dir):
#   libmpv-0.41.0-android-arm64-lgpl-20260906162952.tar.gz
#       Same name and layout build.py expects: <top>/lib/libmpv.so + licenses/.
#   default-armeabi-v7a.jar
#       Repacked from the harness ARMv7 archive into the jar layout build.py
#       expects: lib/armeabi-v7a/libmpv.so. Optional; F-Droid main can ship only
#       the arm64-v8a build. build.py still labels this file's source URL as the
#       old media-kit prebuilt; a follow-up owner change should correct that.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RECIPES_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
ROOT="$(cd "$RECIPES_DIR/../../.." && pwd)"
SOURCES_TOML="$RECIPES_DIR/sources.toml"

HARNESS_COMMIT="2da537b8e25b875bed911cb9058785d9a77f13e9"
LABEL="20260906162952"
MPV_VERSION="0.41.0"

ARTIFACTS_DIR="${JETFIN_FDROID_ARTIFACTS:-$ROOT/target/fdroid/artifacts}"
HARNESS_DIR="${JETFIN_FDROID_MPV_HARNESS:-$ROOT/target/fdroid/src/mpv-prebuild}"
WORK_DIR="${JETFIN_FDROID_MPV_WORK:-$ROOT/target/fdroid/mpv-work}"
NDK="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}"
JOBS="${JOBS:-}"
SKIP_DOWNLOAD=0
FETCH_ONLY=0
ARCHS=(arm64 armv7)

usage() {
  cat <<'EOF'
Usage: build_libmpv_android.sh [options]

  --arch arm64|armv7|both   Which Android ABI to build (default: both)
  --ndk PATH                Android NDK root (or set ANDROID_NDK_HOME/ANDROID_NDK_ROOT)
  --harness-dir PATH        Pinned mpv-prebuild checkout
  --work-dir PATH           Harness work/source/cache directory
  --artifacts-dir PATH      Where to put output archives and jar
  --skip-download           Reuse already downloaded, SHA-256-verified archives
  --fetch-only              Fetch/verify sources and exit without compiling
  -h, --help                Show this help
EOF
}

die() {
  echo "error: $*" >&2
  exit 1
}

require_value() {
  [[ $# -ge 2 && -n "$2" ]] || die "option $1 requires a value"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch)
      require_value "$@"
      case "$2" in
        arm64) ARCHS=(arm64) ;;
        armv7) ARCHS=(armv7) ;;
        both) ARCHS=(arm64 armv7) ;;
        *) die "--arch must be arm64, armv7 or both" ;;
      esac
      shift 2
      ;;
    --ndk)
      require_value "$@"
      NDK="$2"
      shift 2
      ;;
    --harness-dir)
      require_value "$@"
      HARNESS_DIR="$2"
      shift 2
      ;;
    --work-dir)
      require_value "$@"
      WORK_DIR="$2"
      shift 2
      ;;
    --artifacts-dir)
      require_value "$@"
      ARTIFACTS_DIR="$2"
      shift 2
      ;;
    --skip-download)
      SKIP_DOWNLOAD=1
      shift
      ;;
    --fetch-only)
      FETCH_ONLY=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown argument: $1 (try --help)"
      ;;
  esac
done

[[ "$(uname -s)" == "Linux" ]] || die "must run on Linux with an Android NDK; current host is $(uname -s)"
command -v python3 >/dev/null 2>&1 || die "python3 is required"
command -v git >/dev/null 2>&1 || die "git is required"
[[ -d "$HARNESS_DIR" ]] || die "missing harness checkout $HARNESS_DIR; run packaging/fdroid/recipes/bootstrap_sources.sh"
[[ -f "$SOURCES_TOML" ]] || die "missing $SOURCES_TOML"
[[ -d "$NDK" ]] || die "Android NDK not found: set --ndk, ANDROID_NDK_HOME or ANDROID_NDK_ROOT"

head_commit="$(git -C "$HARNESS_DIR" rev-parse HEAD 2>/dev/null || true)"
[[ "$head_commit" == "$HARNESS_COMMIT" ]] \
  || die "harness $HARNESS_DIR is at '${head_commit:-unknown}', expected $HARNESS_COMMIT"

python3 - "$SOURCES_TOML" "$HARNESS_DIR" <<'PY'
import hashlib
import pathlib
import sys
import tomllib

sources = tomllib.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
root = pathlib.Path(sys.argv[2])
entries = sources["libmpv_android"]["harness_files"]
for entry in entries:
    target = root / entry["path"]
    if not target.is_file():
        raise SystemExit(f"missing harness file: {target}")
    actual = hashlib.sha256(target.read_bytes()).hexdigest()
    if actual != entry["sha256"]:
        raise SystemExit(
            f"SHA-256 mismatch for {entry['path']}: expected {entry['sha256']}, got {actual}"
        )
print(f"Verified {len(entries)} pinned harness files in {root}")
PY

export ANDROID_NDK_HOME="$NDK"
export ANDROID_API=28
export WORK_DIR
export SRC_DIR="$WORK_DIR/src"
export DL_DIR="$WORK_DIR/download"
export DIST_DIR="$ARTIFACTS_DIR"
mkdir -p "$WORK_DIR" "$SRC_DIR" "$DL_DIR" "$ARTIFACTS_DIR"
if [[ -n "$JOBS" ]]; then
  export JOBS
fi

if [[ "$SKIP_DOWNLOAD" -eq 0 ]]; then
  echo "==> fetching and SHA-256-verifying pinned source tarballs"
  (cd "$HARNESS_DIR" && \
    env WORK_DIR="$WORK_DIR" SRC_DIR="$SRC_DIR" DL_DIR="$DL_DIR" DIST_DIR="$DIST_DIR" \
    bash scripts/download.sh)
else
  echo "==> reusing pre-downloaded sources in $DL_DIR / $SRC_DIR"
fi

# libdovi has its own lockfile. Isolate it from Jetfin's enclosing workspace
# and populate the Cargo cache before the offline native build.
dovi="$SRC_DIR/libdovi/dolby_vision/Cargo.toml"
[[ -f "$dovi" && -f "${dovi%/*}/Cargo.lock" ]] || die "missing libdovi manifest or lockfile"
if ! grep -Fxq '[workspace]' "$dovi"; then
  printf '\n[workspace]\n' >> "$dovi"
fi
if [[ "$SKIP_DOWNLOAD" -eq 0 ]]; then
  cargo fetch --manifest-path "$dovi" --locked
fi
export CARGO_NET_OFFLINE=true
cargo metadata --manifest-path "$dovi" --locked --offline --format-version 1 >/dev/null

if [[ "$FETCH_ONLY" -eq 1 ]]; then
  echo "Sources fetched and verified under $SRC_DIR; not compiling (--fetch-only)."
  exit 0
fi

command -v cargo-cinstall >/dev/null || die "install cargo-c before building offline"
installed="$(rustup target list --installed)"
for arch in "${ARCHS[@]}"; do
  target=aarch64-linux-android
  if [[ "$arch" == armv7 ]]; then target=armv7-linux-androideabi; fi
  grep -Fxq "$target" <<< "$installed" || die "install Rust target $target before building offline"
  echo "==> building libmpv $MPV_VERSION for android-$arch (lgpl, label $LABEL)"
  (cd "$HARNESS_DIR" && \
    env WORK_DIR="$WORK_DIR" SRC_DIR="$SRC_DIR" DL_DIR="$DL_DIR" DIST_DIR="$DIST_DIR" \
      JOBS="${JOBS:-$(nproc)}" ANDROID_NDK_HOME="$NDK" \
    bash scripts/build.sh --os android --arch "$arch" --flavor lgpl \
      --version "$LABEL" --skip-download)
done

python3 - "$ARTIFACTS_DIR" "$MPV_VERSION" "$LABEL" "${ARCHS[*]}" <<'PY'
import hashlib
import pathlib
import struct
import sys
import tarfile
import zipfile

artifacts = pathlib.Path(sys.argv[1])
mpv_version = sys.argv[2]
label = sys.argv[3]
archs = sys.argv[4].split()

FIXED_TIME = (1980, 1, 1, 0, 0, 0)


def check_elf(data: bytes, *, bits: int, machine: int, label: str) -> None:
    if len(data) < 64 or data[:4] != b"\x7fELF":
        raise SystemExit(f"{label}: not an ELF file")
    elf_class = data[4]
    if elf_class != (2 if bits == 64 else 1):
        raise SystemExit(f"{label}: unexpected ELF class {elf_class}")
    if data[5] != 1:
        raise SystemExit(f"{label}: expected little-endian ELF")
    actual_machine = struct.unpack_from("<H", data, 18)[0]
    if actual_machine != machine:
        raise SystemExit(f"{label}: ELF machine {actual_machine}, expected {machine}")
    if bits == 64:
        phoff = struct.unpack_from("<Q", data, 32)[0]
        phentsize = struct.unpack_from("<H", data, 54)[0]
        phnum = struct.unpack_from("<H", data, 56)[0]
        align_offset = 48
    else:
        phoff = struct.unpack_from("<I", data, 28)[0]
        phentsize = struct.unpack_from("<H", data, 42)[0]
        phnum = struct.unpack_from("<H", data, 44)[0]
        align_offset = 28
    if phnum == 0 or phoff == 0:
        raise SystemExit(f"{label}: no ELF program headers")
    load_seen = 0
    for index in range(phnum):
        base = phoff + index * phentsize
        if base + phentsize > len(data):
            raise SystemExit(f"{label}: truncated ELF program headers")
        p_type = struct.unpack_from("<I", data, base)[0]
        if p_type != 1:  # PT_LOAD
            continue
        load_seen += 1
        p_align = struct.unpack_from("<Q" if bits == 64 else "<I", data, base + align_offset)[0]
        if p_align < 0x4000:
            raise SystemExit(
                f"{label}: PT_LOAD alignment 0x{p_align:x} is below 16 KiB (0x4000)"
            )
    if load_seen == 0:
        raise SystemExit(f"{label}: no PT_LOAD segments")


def read_tar_member(tar_path: pathlib.Path, suffix: tuple[str, ...]) -> tuple[bytes, list[str]]:
    with tarfile.open(tar_path) as archive:
        names = archive.getnames()
        matches = [m for m in archive.getmembers() if m.isfile() and pathlib.PurePosixPath(m.name).parts[-2:] == suffix]
        if len(matches) != 1:
            raise SystemExit(f"{tar_path.name}: expected exactly one {'/'.join(suffix)} member, found {len(matches)}")
        data = archive.extractfile(matches[0]).read()
    if not data:
        raise SystemExit(f"{tar_path.name}: {'/'.join(suffix)} is empty")
    return data, names


if "arm64" in archs:
    arm64_tar = artifacts / f"libmpv-{mpv_version}-android-arm64-lgpl-{label}.tar.gz"
    if not arm64_tar.is_file():
        raise SystemExit(f"missing expected harness output: {arm64_tar}")
    libmpv, names = read_tar_member(arm64_tar, ("lib", "libmpv.so"))
    check_elf(libmpv, bits=64, machine=183, label=arm64_tar.name)
    if not any(pathlib.PurePosixPath(n).parts[-2:-1] == ("licenses",) for n in names):
        raise SystemExit(f"{arm64_tar.name}: no licenses/ entries for APK assets")
    print(f"Verified {arm64_tar.name}: AArch64 libmpv.so with 16 KiB PT_LOAD alignment and licenses/")

if "armv7" in archs:
    armv7_tar = artifacts / f"libmpv-{mpv_version}-android-armv7-lgpl-{label}.tar.gz"
    if not armv7_tar.is_file():
        raise SystemExit(f"missing expected harness output: {armv7_tar}")
    libmpv, _ = read_tar_member(armv7_tar, ("lib", "libmpv.so"))
    check_elf(libmpv, bits=32, machine=40, label=armv7_tar.name)
    jar_path = artifacts / "default-armeabi-v7a.jar"
    with zipfile.ZipFile(jar_path, "w", zipfile.ZIP_DEFLATED) as jar:
        info = zipfile.ZipInfo("lib/armeabi-v7a/libmpv.so", date_time=FIXED_TIME)
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = 0o644 << 16
        jar.writestr(info, libmpv)
    digest = hashlib.sha256(jar_path.read_bytes()).hexdigest()
    print(f"Verified {armv7_tar.name}: ARM libmpv.so; wrote {jar_path.name} (sha256 {digest})")
PY

echo
echo "Artifacts are in: $ARTIFACTS_DIR"
echo "Next, record staged hashes for build_offline.py:"
echo "  (cd \"$ARTIFACTS_DIR\" && sha256sum rustls-platform-verifier-0.2.0.aar \\"
echo "     kotlin-stdlib-2.2.20.jar libmpv-${MPV_VERSION}-android-arm64-lgpl-${LABEL}.tar.gz \\"
echo "     default-armeabi-v7a.jar > SHA256SUMS)"
