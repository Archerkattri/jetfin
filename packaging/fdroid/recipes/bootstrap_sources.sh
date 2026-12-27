#!/usr/bin/env bash
# Fetch the pinned upstream source checkouts (and optionally the Kotlin CLI)
# needed to build the F-Droid dependencies from source.
#
# Run during network-enabled preparation. Existing checkouts must match
# the pinned commits in sources.toml.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
SOURCES_TOML="$SCRIPT_DIR/sources.toml"

SRC_DIR="${JETFIN_FDROID_SRC:-$ROOT/target/fdroid/src}"
TOOLS_DIR="${JETFIN_FDROID_TOOLS:-$ROOT/target/fdroid/tools}"
WITH_KOTLIN=0

VERIFIER_REPO="https://github.com/rustls/rustls-platform-verifier.git"
VERIFIER_COMMIT="252e25161a91af476cbea620e29d277592d27ec7"
HARNESS_REPO="https://github.com/jason-yau/mpv-prebuilt.git"
HARNESS_COMMIT="2da537b8e25b875bed911cb9058785d9a77f13e9"

KOTLIN_VERSION="2.2.10"
KOTLIN_URL="https://github.com/JetBrains/kotlin/releases/download/v2.2.10/kotlin-compiler-2.2.10.zip"
KOTLIN_SHA256="302d1d8e671e5c3207e6ed62ff11fb555462a628e22a1158254dcaaf7e7394bc"

usage() {
  cat <<'EOF'
Usage: bootstrap_sources.sh [options]

  --with-kotlin       Also download and verify Kotlin compiler 2.2.10 into tools-dir
  --src-dir PATH      Source checkout parent (default: target/fdroid/src)
  --tools-dir PATH    Tool directory (default: target/fdroid/tools)
  -h, --help          Show this help

After this succeeds, run:
  python3 packaging/fdroid/recipes/verifier/build_verifier_aar.py \
    --upstream-dir target/fdroid/src/rustls-platform-verifier \
    --kotlinc target/fdroid/tools/kotlin-2.2.10/bin/kotlinc \
    --android-jar "$ANDROID_HOME/platforms/android-34/android.jar"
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
    --with-kotlin)
      WITH_KOTLIN=1
      shift
      ;;
    --src-dir)
      require_value "$@"
      SRC_DIR="$2"
      shift 2
      ;;
    --tools-dir)
      require_value "$@"
      TOOLS_DIR="$2"
      shift 2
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

command -v git >/dev/null 2>&1 || die "git is required"
command -v curl >/dev/null 2>&1 || die "curl is required"
command -v python3 >/dev/null 2>&1 || die "python3 is required"
[[ -f "$SOURCES_TOML" ]] || die "missing $SOURCES_TOML"

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

fetch_commit() { # url commit dest
  local url="$1" commit="$2" dest="$3" actual
  if [[ -d "$dest" ]]; then
    actual="$(git -C "$dest" rev-parse HEAD 2>/dev/null || true)"
    [[ "$actual" == "$commit" ]] \
      || die "existing $dest is at '${actual:-unknown}', expected $commit; remove it to refetch"
    return
  fi
  mkdir -p "$(dirname "$dest")"
  git init -q "$dest"
  # Source hashes cover upstream bytes, including LF endings on Windows.
  git -C "$dest" config core.autocrlf false
  git -C "$dest" remote add origin "$url"
  if ! git -C "$dest" fetch -q --depth 1 origin "$commit" 2>/dev/null; then
    git -C "$dest" fetch -q origin
  fi
  git -C "$dest" checkout -q --detach "$commit"
  actual="$(git -C "$dest" rev-parse HEAD)"
  [[ "$actual" == "$commit" ]] || die "$url resolved to $actual, expected $commit"
  echo "Fetched $url at $commit into $dest"
}

fetch_commit "$VERIFIER_REPO" "$VERIFIER_COMMIT" "$SRC_DIR/rustls-platform-verifier"
fetch_commit "$HARNESS_REPO" "$HARNESS_COMMIT" "$SRC_DIR/mpv-prebuild"

if [[ "$WITH_KOTLIN" -eq 1 ]]; then
  command -v unzip >/dev/null 2>&1 || die "unzip is required for --with-kotlin"
  compiler_dir="$TOOLS_DIR/kotlin-$KOTLIN_VERSION"
  if [[ -x "$compiler_dir/bin/kotlinc" ]]; then
    echo "Kotlin compiler already extracted at $compiler_dir"
  else
    mkdir -p "$TOOLS_DIR"
    archive="$TOOLS_DIR/kotlin-compiler-$KOTLIN_VERSION.zip"
    if [[ ! -f "$archive" || "$(sha256_of "$archive")" != "$KOTLIN_SHA256" ]]; then
      echo "Downloading Kotlin compiler $KOTLIN_VERSION (about 78 MB)"
      curl --fail --location --proto '=https' --tlsv1.2 --retry 3 \
        -o "$archive.part" "$KOTLIN_URL"
      actual="$(sha256_of "$archive.part")"
      if [[ "$actual" != "$KOTLIN_SHA256" ]]; then
        rm -f "$archive.part"
        die "Kotlin compiler SHA-256 mismatch: expected $KOTLIN_SHA256, got $actual"
      fi
      mv "$archive.part" "$archive"
    fi
    extract_dir="$(mktemp -d "${TMPDIR:-/tmp}/jetfin-kotlin.XXXXXX")"
    unzip -q "$archive" -d "$extract_dir"
    # JetBrains compiler archives have used both kotlinc/ and kotlin-<version>/
    # top-level layouts; locate the launcher instead of assuming one.
    found=""
    for candidate in \
      "$extract_dir/kotlinc" \
      "$extract_dir/kotlin-$KOTLIN_VERSION" \
      "$extract_dir/kotlin-compiler-$KOTLIN_VERSION"
    do
      if [[ -x "$candidate/bin/kotlinc" ]]; then
        found="$candidate"
        break
      fi
    done
    if [[ -z "$found" ]]; then
      launcher="$(find "$extract_dir" -maxdepth 4 -type f -path '*/bin/kotlinc' -print -quit 2>/dev/null || true)"
      if [[ -n "$launcher" ]]; then
        found="$(dirname "$(dirname "$launcher")")"
      fi
    fi
    if [[ -z "$found" || ! -x "$found/bin/kotlinc" ]]; then
      rm -rf "$extract_dir"
      die "unexpected Kotlin zip layout (no bin/kotlinc found)"
    fi
    if [[ ! -f "$found/lib/kotlin-stdlib.jar" ]]; then
      rm -rf "$extract_dir"
      die "Kotlin distribution is missing lib/kotlin-stdlib.jar"
    fi
    rm -rf "$compiler_dir"
    mv "$found" "$compiler_dir"
    rm -rf "$extract_dir"
    echo "Kotlin compiler ready: $compiler_dir/bin/kotlinc"
  fi
fi

echo "Pinned sources ready under $SRC_DIR"
